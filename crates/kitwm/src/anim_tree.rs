//! Animation tree: Hyprland leaf configs, curves, and goal/current variables.
//!
//! This mirrors Hyprland's animation system in the reference clone:
//! `src/config/shared/animation/AnimationTree.cpp` (leaf tree and parents),
//! `src/desktop/view/animationControllers/WindowAnimationController.cpp`
//! (popin/slide/gnomed style application), and
//! `src/desktop/view/types/GeometricMovableAnimated.cpp` (the
//! goal/current model: `move`/`resize` set the goal, rendering reads the
//! current value, variables chase their goal and retarget mid-flight).
//!
//! Seeded defaults come from the user's own Hyprland config,
//! `~/.config/hypr/custom/general.lua` lines 121-149 (curves at 121-125,
//! leaves at 127-149). Hyprland's speed conversion is `ms = speed * 100`.
//!
//! Time is injected: every evaluation takes an `Instant` from the caller,
//! so a whole presented frame samples one consistent progress value and
//! tests never sleep. Nothing here calls `Instant::now()`.
//!
//! Completion is pull-based, like the frozen frame progress in
//! `workspace.rs`: `AnimatedVar::tick` returns `true` exactly once, on the
//! tick that settles the variable, and `AnimationManager::tick_all`
//! collects those completions per frame. No closures are stored, so
//! variables stay `Clone` and `Send` like the old `MoveAnim`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Two-dimensional float vector (Hyprland's `Vector2D` role).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    /// Horizontal component.
    pub x: f32,
    /// Vertical component.
    pub y: f32,
}

impl Vec2 {
    /// The zero vector.
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    /// Builds a vector.
    #[must_use]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Component-wise linear interpolation.
    #[must_use]
    pub fn lerp(a: Self, b: Self, t: f32) -> Self {
        Self::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
    }
}

impl From<[f32; 2]> for Vec2 {
    fn from(value: [f32; 2]) -> Self {
        Self::new(value[0], value[1])
    }
}

impl std::ops::Add for Vec2 {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl std::ops::Sub for Vec2 {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

/// MD3 Expressive curve from the user's config: slight overshoot on entry
/// (`y2 = 1.12`, so eased progress exceeds 1 mid-flight).
pub const MD3_EXPRESSIVE: [f32; 4] = [0.05, 0.9, 0.1, 1.12];
/// MD3 decelerate curve from the user's config.
pub const MD3_DECEL: [f32; 4] = [0.05, 0.7, 0.1, 1.0];
/// MD3 accelerate curve from the user's config.
pub const MD3_ACCEL: [f32; 4] = [0.3, 0.0, 0.8, 0.15];
/// Fast-decel curve from the user's config (identical points to MD3 decel).
pub const FAST_DECEL: [f32; 4] = [0.05, 0.7, 0.1, 1.0];
/// Hyprland's built-in `default` bezier.
pub const CURVE_DEFAULT: [f32; 4] = [0.25, 0.1, 0.25, 1.0];
/// Identity curve.
#[allow(dead_code)] // Reserved for config curves exposed by the animation API.
pub const CURVE_LINEAR: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

/// Springs follow the damped harmonic oscillator
/// `mass * x'' + damping * x' + stiffness * (x - goal) = 0`, the same
/// equation hyprutils integrates for its `SSpringCurve` values
/// (Hyprland only names the three fields; see the `hl.curve` spring
/// parser in `LuaBindingsConfigRules.cpp`, which enforces each >= 0.5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringParams {
    /// Spring constant `k`.
    pub stiffness: f32,
    /// Damping coefficient `c`.
    pub damping: f32,
    /// Mass `m`.
    pub mass: f32,
}

impl SpringParams {
    /// The user's `spring_reflow`: mass 1, stiffness 190, dampening 21.
    ///
    /// Derivation: natural frequency `omega0 = sqrt(k/m) = sqrt(190)`
    /// is about 13.78 rad/s, damping ratio
    /// `zeta = c / (2 * sqrt(k*m)) = 21 / 27.57` is about 0.76, so the
    /// spring is underdamped with decay envelope `exp(-10.5 t)`
    /// (95 ms time constant) and roughly 2.5% overshoot
    /// (`exp(-pi*zeta/sqrt(1-zeta^2))` is about 0.025). A window closing
    /// with `popin 50%` therefore shrinks to half size, overshoots the
    /// half-size target by about 2.5% of the travel, and settles in
    /// roughly half a second. The leaf's speed (100, nominally 10 s)
    /// does not drive a spring; the physics does.
    pub const SPRING_REFLOW: Self = Self {
        stiffness: 190.0,
        damping: 21.0,
        mass: 1.0,
    };

    /// Natural frequency `sqrt(stiffness / mass)` in rad/s.
    #[must_use]
    pub fn omega0(&self) -> f32 {
        (self.stiffness / self.mass).sqrt()
    }

    /// Damping ratio `damping / (2 * sqrt(stiffness * mass))`.
    /// Below 1 is underdamped (overshoots), 1 is critical, above 1 is
    /// overdamped (creeps to the goal without overshoot).
    #[must_use]
    pub fn zeta(&self) -> f32 {
        self.damping / (2.0 * (self.stiffness * self.mass).sqrt())
    }
}

/// Internal f64 spring constants derived from sanitized parameters.
struct SpringMath {
    omega: f64,
    /// Damping ratio.
    zeta: f64,
    /// Decay rate `zeta * omega` (equals `damping / (2 * mass)`).
    alpha: f64,
}

impl SpringMath {
    fn new(params: SpringParams) -> Self {
        let mass = sanitized_positive(f64::from(params.mass), 1.0);
        let stiffness = sanitized_positive(f64::from(params.stiffness), 1.0);
        let damping = if params.damping.is_finite() {
            f64::from(params.damping).max(0.0)
        } else {
            0.0
        };
        let omega = (stiffness / mass).sqrt();
        let zeta = damping / (2.0 * (stiffness * mass).sqrt());
        Self {
            omega,
            zeta,
            alpha: zeta * omega,
        }
    }
}

fn sanitized_positive(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

/// Closed-form displacement `d(t) = x(t) - goal` and velocity for one
/// scalar spring component starting at displacement `d0` with velocity
/// `v0`. Handles underdamped, critically damped, and overdamped cases.
fn spring_segment_scalar(math: &SpringMath, d0: f64, v0: f64, t: f64) -> (f64, f64) {
    if !(t > 0.0) || !t.is_finite() {
        return if t.is_finite() { (d0, v0) } else { (0.0, 0.0) };
    }
    let (d, v) = if math.zeta < 1.0 - 1e-6 {
        let wd = math.omega * (1.0 - math.zeta * math.zeta).sqrt();
        let decay = (-math.alpha * t).exp();
        let coeff = (v0 + math.alpha * d0) / wd;
        let cos = (wd * t).cos();
        let sin = (wd * t).sin();
        (
            decay * (d0 * cos + coeff * sin),
            decay * (v0 * cos - (d0 * wd + math.alpha * coeff) * sin),
        )
    } else if math.zeta > 1.0 + 1e-6 {
        let beta = math.omega * (math.zeta * math.zeta - 1.0).sqrt();
        let r1 = -math.alpha + beta;
        let r2 = -math.alpha - beta;
        let a = (v0 - r2 * d0) / (r1 - r2);
        let b = d0 - a;
        let e1 = (r1 * t).exp();
        let e2 = (r2 * t).exp();
        (a * e1 + b * e2, a * r1 * e1 + b * r2 * e2)
    } else {
        let decay = (-math.omega * t).exp();
        let slope = v0 + math.omega * d0;
        (
            decay * (d0 + slope * t),
            decay * (v0 - math.omega * slope * t),
        )
    };
    if d.abs() <= 1e-3 && v.abs() <= 1e-2 {
        (0.0, 0.0)
    } else {
        (d, v)
    }
}

/// Unit spring step response: value and velocity (per second) of a spring
/// starting at 0 at rest and targeting 1. Snaps to exactly `(1, 0)` once
/// both displacement from the goal and velocity are tiny, so callers can
/// treat `value == 1.0` as settled.
#[must_use]
pub fn spring_unit(params: SpringParams, t_secs: f32) -> (f32, f32) {
    if t_secs.is_nan() || t_secs <= 0.0 {
        return (0.0, 0.0);
    }
    if !t_secs.is_finite() {
        return (1.0, 0.0);
    }
    let math = SpringMath::new(params);
    let (d, v) = spring_segment_scalar(&math, -1.0, 0.0, f64::from(t_secs));
    (1.0 + d as f32, v as f32)
}

/// Unit spring step response value at `t_secs` (0 at rest, 1 settled,
/// overshoot above 1 when underdamped).
#[must_use]
pub fn spring_step(params: SpringParams, t_secs: f32) -> f32 {
    spring_unit(params, t_secs).0
}

/// Cubic bezier component with fixed endpoints 0 and 1.
fn cubic(t: f64, c1: f64, c2: f64) -> f64 {
    let mt = 1.0 - t;
    3.0 * mt * mt * t * c1 + 3.0 * mt * t * t * c2 + t * t * t
}

fn cubic_derivative(t: f64, c1: f64, c2: f64) -> f64 {
    let mt = 1.0 - t;
    3.0 * mt * mt * c1 + 6.0 * mt * t * (c2 - c1) + 3.0 * t * t * (1.0 - c2)
}

/// Evaluates a CSS cubic-bezier `y(x)` with endpoints `(0, 0)` and
/// `(1, 1)`, solving `x(t) = x` by Newton iteration guarded by a
/// bisection bracket. Control `y` values outside `[0, 1]` are honoured,
/// so overshoot curves (the user's `md3_expressive`, `y2 = 1.12`) rise
/// above 1 mid-flight and return to exactly 1 at `x = 1`; callers that
/// cannot represent overshoot (alpha, sizes) clamp the result. The
/// bracket assumes `x(t)` is monotonic, which holds for CSS-valid
/// control points with `x1, x2` in `[0, 1]`. Non-finite curve input
/// falls back to linear, matching `workspace::bezier`. Input `x` is
/// clamped to `[0, 1]`.
#[must_use]
pub fn bezier_y(curve: [f32; 4], x: f32) -> f32 {
    let [x1, y1, x2, y2] = curve.map(f64::from);
    if !(x1.is_finite() && y1.is_finite() && x2.is_finite() && y2.is_finite()) {
        return if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.0 };
    }
    if !(x > 0.0) {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let target = f64::from(x);
    let mut low = 0.0;
    let mut high = 1.0;
    let mut t = target;
    for _ in 0..32 {
        let err = cubic(t, x1, x2) - target;
        if err.abs() < 1e-7 {
            break;
        }
        if err < 0.0 {
            low = t;
        } else {
            high = t;
        }
        let derivative = cubic_derivative(t, x1, x2);
        let candidate = if derivative.abs() > 1e-9 {
            t - err / derivative
        } else {
            (low + high) * 0.5
        };
        t = if candidate > low && candidate < high {
            candidate
        } else {
            (low + high) * 0.5
        };
    }
    cubic(t, y1, y2) as f32
}

/// An animation curve: a cubic bezier, or a physical spring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CurveKind {
    /// CSS cubic-bezier control points `(x1, y1, x2, y2)`.
    Bezier([f32; 4]),
    /// Damped harmonic oscillator; duration is ignored, the spring
    /// settles on its own physics (see `SpringParams::SPRING_REFLOW`).
    Spring(SpringParams),
}

impl CurveKind {
    /// Eased progress for a segment `elapsed` into a nominal `duration`.
    /// Beziers map `elapsed / duration` through the curve (unclamped, so
    /// overshoot passes through). Springs evaluate the unit step at the
    /// elapsed seconds, ignoring `duration`.
    #[must_use]
    pub fn eval_progress(&self, elapsed: Duration, duration: Duration) -> f32 {
        match self {
            Self::Bezier(curve) => {
                if duration.is_zero() {
                    1.0
                } else {
                    bezier_y(*curve, elapsed.as_secs_f32() / duration.as_secs_f32())
                }
            }
            Self::Spring(params) => spring_step(*params, elapsed.as_secs_f32()),
        }
    }

    /// Whether this curve is a spring.
    #[must_use]
    pub const fn is_spring(&self) -> bool {
        matches!(self, Self::Spring(_))
    }

    /// How long this curve takes to finish from rest: the nominal
    /// duration for beziers; for springs, an analytic settle estimate
    /// from the decay envelope (`exp(-zeta*omega*t)` reaching 0.1% —
    /// the same tolerance `spring_segment_scalar` snaps at), capped
    /// at 10s. Used wherever a wall-clock duration gates completion
    /// (ghost expiry, frame-needed checks, transition expiry).
    #[must_use]
    pub fn settle_duration(&self, nominal: Duration) -> Duration {
        match self {
            Self::Bezier(_) => nominal,
            Self::Spring(params) => {
                let alpha = f64::from(params.zeta() * params.omega0());
                if !alpha.is_finite() || alpha <= 0.0 {
                    return Duration::from_secs(10);
                }
                let secs = (1000.0f64).ln() / alpha;
                if !secs.is_finite() || secs <= 0.0 {
                    Duration::ZERO
                } else {
                    Duration::from_secs_f64(secs.min(10.0))
                }
            }
        }
    }

    /// Whether a segment `elapsed` into a nominal `duration` has
    /// finished: beziers end at the duration; springs end when the
    /// closed-form step response has snapped to exactly `(1, 0)`.
    #[must_use]
    pub fn is_settled_at(&self, elapsed: Duration, duration: Duration) -> bool {
        match self {
            Self::Bezier(_) => elapsed >= duration,
            Self::Spring(params) => {
                let (value, velocity) = spring_unit(*params, elapsed.as_secs_f32());
                value == 1.0 && velocity == 0.0
            }
        }
    }
}

/// Looks up a named curve from the user's config plus Hyprland's
/// built-ins. Spring names may carry Hyprland's `spring:` prefix.
#[must_use]
#[allow(dead_code)] // Kept for named animation-curve configuration.
pub fn named_curve(name: &str) -> Option<CurveKind> {
    let spring_name = name.strip_prefix("spring:").unwrap_or(name);
    match spring_name {
        "md3_expressive" => Some(CurveKind::Bezier(MD3_EXPRESSIVE)),
        "md3_decel" => Some(CurveKind::Bezier(MD3_DECEL)),
        "md3_accel" => Some(CurveKind::Bezier(MD3_ACCEL)),
        "fast_decel" => Some(CurveKind::Bezier(FAST_DECEL)),
        "spring_reflow" if name.starts_with("spring:") || name == "spring_reflow" => {
            // A bare spring name resolves only when the caller asked for
            // a spring by that name; bezier lookup by the same string is
            // the caller's distinction to make.
            Some(CurveKind::Spring(SpringParams::SPRING_REFLOW))
        }
        "default" => Some(CurveKind::Bezier(CURVE_DEFAULT)),
        "linear" => Some(CurveKind::Bezier(CURVE_LINEAR)),
        _ => None,
    }
}

/// Converts a Hyprland animation speed to milliseconds (`speed * 100`).
/// Non-finite or negative speeds convert to 0.
#[must_use]
pub fn speed_to_ms(speed: f32) -> u64 {
    if speed.is_finite() && speed > 0.0 {
        (speed * 100.0).round() as u64
    } else {
        0
    }
}

/// Direction named by a `slide <edge>` window/layer style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlideDir {
    /// Nearest edge (Hyprland picks by proximity to the monitor box).
    Auto,
    /// Top edge.
    Top,
    /// Bottom edge.
    Bottom,
    /// Left edge.
    Left,
    /// Right edge.
    Right,
}

/// Parsed animation style string, e.g. `popin 85%`, `slidefade 20%`,
/// `popin 50% fade 50%`, `slide bottom`, `fade`, `gnomed`.
///
/// Parsing is sequential over whitespace tokens and never fails:
/// unknown tokens are ignored (Hyprland validates styles at config
/// load; this parser instead degrades to plain behaviour). A keyword
/// consumes a following `<number>%` token as its fraction; a bare
/// keyword gets Hyprland's defaults: `popin` alone means 0% (its
/// percentage extractor finds no `%` and returns 0, then the popin
/// size clamps to 5 px), while `fade` and `slidefade` alone mean 100%.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnimStyle {
    /// Pop-in minimum size fraction (`popin 85%` -> 0.85).
    pub popin: Option<f32>,
    /// Fade travel fraction (`fade 50%` -> 0.5): alpha moves only this
    /// far across the animation (see `fade_in_alpha`/`fade_out_alpha`).
    pub fade: Option<f32>,
    /// Workspace slide travel fraction (`slidefade 20%` -> 0.2 of the
    /// output extent plus gaps).
    pub slidefade: Option<f32>,
    /// Whether the slidefade travels vertically (`slidefadevert`).
    pub slidefade_vertical: bool,
    /// Edge named by a window/layer `slide` style, if any.
    pub slide: Option<SlideDir>,
    /// Gnome-style squash-to-centre-bottom style (`gnomed`/`gnome`).
    pub gnomed: bool,
}

impl AnimStyle {
    /// Parses a style string. Matching is case-insensitive.
    #[must_use]
    pub fn parse(style: &str) -> Self {
        let tokens: Vec<String> = style
            .split_whitespace()
            .map(|token| token.to_ascii_lowercase())
            .collect();
        let mut parsed = Self::default();
        let mut index = 0;
        while index < tokens.len() {
            let token = tokens[index].as_str();
            // Percent token following a keyword, consumed on match.
            let percent = |index: usize| -> Option<f32> {
                tokens.get(index).and_then(|next| {
                    next.strip_suffix('%')
                        .and_then(|number| number.parse::<f32>().ok())
                        .map(|value| (value / 100.0).clamp(0.0, 1.0))
                })
            };
            match token {
                "popin" => {
                    parsed.popin = Some(percent(index + 1).unwrap_or(0.0));
                    if percent(index + 1).is_some() {
                        index += 1;
                    }
                }
                "fade" => {
                    parsed.fade = Some(percent(index + 1).unwrap_or(1.0));
                    if percent(index + 1).is_some() {
                        index += 1;
                    }
                }
                "slidefade" | "slidefadevert" => {
                    parsed.slidefade = Some(percent(index + 1).unwrap_or(1.0));
                    parsed.slidefade_vertical |= token == "slidefadevert";
                    if percent(index + 1).is_some() {
                        index += 1;
                    }
                }
                "slide" | "slidevert" => {
                    parsed.slidefade_vertical |= token == "slidevert";
                    let dir = tokens.get(index + 1).map_or(SlideDir::Auto, |next| {
                        match next.as_str() {
                            "top" => SlideDir::Top,
                            "bottom" => SlideDir::Bottom,
                            "left" => SlideDir::Left,
                            "right" => SlideDir::Right,
                            _ => SlideDir::Auto,
                        }
                    });
                    let consumed = tokens
                        .get(index + 1)
                        .is_some_and(|next| {
                            matches!(next.as_str(), "top" | "bottom" | "left" | "right")
                        });
                    parsed.slide = Some(dir);
                    if consumed {
                        index += 1;
                    }
                }
                "gnomed" | "gnome" => parsed.gnomed = true,
                _ => {}
            }
            index += 1;
        }
        parsed
    }

    /// Whether no style behaviour is requested.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        self.popin.is_none()
            && self.fade.is_none()
            && self.slidefade.is_none()
            && self.slide.is_none()
            && !self.gnomed
    }

    /// Pop-in minimum size fraction, or 1.0 without a popin style.
    #[must_use]
    pub fn popin_fraction(&self) -> f32 {
        self.popin.unwrap_or(1.0)
    }

    /// Pop-in scale at eased progress `p`: `min + (1 - min) * p`.
    /// At `p = 0` this is the popin percentage (`popin 85%` -> 0.85);
    /// overshoot progress above 1 scales past full size, which callers
    /// clamp to a minimum of a few pixels.
    #[must_use]
    pub fn popin_scale(&self, eased: f32) -> f32 {
        popin_scale(self, eased)
    }

    /// Alpha while fading in: starts at `1 - fade` and reaches 1.
    /// Without a `fade` token this is just the eased progress.
    #[must_use]
    pub fn fade_in_alpha(&self, eased: f32) -> f32 {
        fade_in_alpha(self, eased)
    }

    /// Alpha while fading out: starts at 1 and ends at `1 - fade`
    /// (0 without a `fade` token). The window is gone at completion
    /// regardless, so a partial fade simply pops out mid-opacity.
    #[must_use]
    pub fn fade_out_alpha(&self, eased: f32) -> f32 {
        fade_out_alpha(self, eased)
    }

    /// Incoming-workspace slide offset along the travel axis:
    /// `-fraction * extent * (1 - p) * direction`, matching
    /// `workspace.rs` (`new_offset`). `direction` is +1 when moving to
    /// a higher workspace index (outgoing travels left/up).
    #[must_use]
    pub fn slidefade_offset(&self, extent: f32, eased: f32, direction: f32) -> f32 {
        slidefade_offset(self, extent, eased, direction)
    }
}

/// Pop-in scale at eased progress `p` (see `AnimStyle::popin_scale`).
#[must_use]
pub fn popin_scale(style: &AnimStyle, eased: f32) -> f32 {
    let min = style.popin_fraction();
    min + (1.0 - min) * eased
}

/// Fade-in alpha at eased progress `p` (see `AnimStyle::fade_in_alpha`).
#[must_use]
pub fn fade_in_alpha(style: &AnimStyle, eased: f32) -> f32 {
    let fade = style.fade.unwrap_or(1.0);
    (1.0 - fade * (1.0 - eased)).clamp(0.0, 1.0)
}

/// Fade-out alpha at eased progress `p` (see `AnimStyle::fade_out_alpha`).
#[must_use]
pub fn fade_out_alpha(style: &AnimStyle, eased: f32) -> f32 {
    let fade = style.fade.unwrap_or(1.0);
    (1.0 - fade * eased).clamp(0.0, 1.0)
}

/// Incoming-workspace slide offset (see `AnimStyle::slidefade_offset`).
#[must_use]
pub fn slidefade_offset(style: &AnimStyle, extent: f32, eased: f32, direction: f32) -> f32 {
    let fraction = style.slidefade.unwrap_or(1.0);
    -fraction * extent * (1.0 - eased) * direction
}

/// Pop-in rectangle at eased progress `p`, mirroring Hyprland's
/// `applyPopin` for windows: the end size is the goal size scaled by
/// the popin fraction, clamped between 5 px and the goal size, and the
/// end position centres that end box inside the goal box. Opening
/// travels end -> goal; closing travels goal -> end. Overshoot
/// progress above 1 travels correspondingly past the goal.
#[must_use]
pub fn popin_rect(
    goal_pos: Vec2,
    goal_size: Vec2,
    style: &AnimStyle,
    eased: f32,
    closing: bool,
) -> (Vec2, Vec2) {
    let end_size = Vec2::new(
        (goal_size.x * style.popin_fraction()).clamp(5.0, goal_size.x.max(5.0)),
        (goal_size.y * style.popin_fraction()).clamp(5.0, goal_size.y.max(5.0)),
    );
    let end_pos = Vec2::new(
        goal_pos.x + (goal_size.x - end_size.x) * 0.5,
        goal_pos.y + (goal_size.y - end_size.y) * 0.5,
    );
    if closing {
        (
            Vec2::lerp(goal_pos, end_pos, eased),
            Vec2::lerp(goal_size, end_size, eased),
        )
    } else {
        (
            Vec2::lerp(end_pos, goal_pos, eased),
            Vec2::lerp(end_size, goal_size, eased),
        )
    }
}

/// One node of Hyprland's animation tree. Names are Hyprland's exact
/// leaf spellings; `parent` follows `AnimationTree.cpp`, and a leaf
/// without its own config inherits its nearest configured ancestor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Leaf {
    /// Root leaf.
    Global,
    /// Internal colour-transform fade leaf.
    InternalFadeCtm,
    /// Window group.
    Windows,
    /// Window open.
    WindowsIn,
    /// Window close.
    WindowsOut,
    /// Layout-driven window move/resize.
    WindowsMove,
    /// Layer-surface group.
    Layers,
    /// Layer open.
    LayersIn,
    /// Layer close.
    LayersOut,
    /// Fade group.
    Fade,
    /// Fade-in.
    FadeIn,
    /// Fade-out.
    FadeOut,
    /// Workspace-switch fade.
    FadeSwitch,
    /// Shadow fade.
    FadeShadow,
    /// Glow fade.
    FadeGlow,
    /// Dim fade.
    FadeDim,
    /// Layer fade group.
    FadeLayers,
    /// Layer fade-in.
    FadeLayersIn,
    /// Layer fade-out.
    FadeLayersOut,
    /// Popup fade group.
    FadePopups,
    /// Popup fade-in.
    FadePopupsIn,
    /// Popup fade-out.
    FadePopupsOut,
    /// Display-power fade.
    FadeDpms,
    /// Border colour animation.
    Border,
    /// Border angle animation.
    BorderAngle,
    /// Shadow angle animation.
    ShadowAngle,
    /// Glow angle animation.
    GlowAngle,
    /// Workspace group.
    Workspaces,
    /// Workspace in.
    WorkspacesIn,
    /// Workspace out.
    WorkspacesOut,
    /// Special-workspace group.
    SpecialWorkspace,
    /// Special-workspace in.
    SpecialWorkspaceIn,
    /// Special-workspace out.
    SpecialWorkspaceOut,
    /// Zoom factor (cursor zoom).
    ZoomFactor,
    /// Monitor-added leaf.
    MonitorAdded,
}

impl Leaf {
    /// Every leaf in tree order.
    pub const ALL: [Self; 35] = [
        Self::Global,
        Self::InternalFadeCtm,
        Self::Windows,
        Self::WindowsIn,
        Self::WindowsOut,
        Self::WindowsMove,
        Self::Layers,
        Self::LayersIn,
        Self::LayersOut,
        Self::Fade,
        Self::FadeIn,
        Self::FadeOut,
        Self::FadeSwitch,
        Self::FadeShadow,
        Self::FadeGlow,
        Self::FadeDim,
        Self::FadeLayers,
        Self::FadeLayersIn,
        Self::FadeLayersOut,
        Self::FadePopups,
        Self::FadePopupsIn,
        Self::FadePopupsOut,
        Self::FadeDpms,
        Self::Border,
        Self::BorderAngle,
        Self::ShadowAngle,
        Self::GlowAngle,
        Self::Workspaces,
        Self::WorkspacesIn,
        Self::WorkspacesOut,
        Self::SpecialWorkspace,
        Self::SpecialWorkspaceIn,
        Self::SpecialWorkspaceOut,
        Self::ZoomFactor,
        Self::MonitorAdded,
    ];

    /// Hyprland's exact leaf name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::InternalFadeCtm => "__internal_fadeCTM",
            Self::Windows => "windows",
            Self::WindowsIn => "windowsIn",
            Self::WindowsOut => "windowsOut",
            Self::WindowsMove => "windowsMove",
            Self::Layers => "layers",
            Self::LayersIn => "layersIn",
            Self::LayersOut => "layersOut",
            Self::Fade => "fade",
            Self::FadeIn => "fadeIn",
            Self::FadeOut => "fadeOut",
            Self::FadeSwitch => "fadeSwitch",
            Self::FadeShadow => "fadeShadow",
            Self::FadeGlow => "fadeGlow",
            Self::FadeDim => "fadeDim",
            Self::FadeLayers => "fadeLayers",
            Self::FadeLayersIn => "fadeLayersIn",
            Self::FadeLayersOut => "fadeLayersOut",
            Self::FadePopups => "fadePopups",
            Self::FadePopupsIn => "fadePopupsIn",
            Self::FadePopupsOut => "fadePopupsOut",
            Self::FadeDpms => "fadeDpms",
            Self::Border => "border",
            Self::BorderAngle => "borderangle",
            Self::ShadowAngle => "shadowangle",
            Self::GlowAngle => "glowangle",
            Self::Workspaces => "workspaces",
            Self::WorkspacesIn => "workspacesIn",
            Self::WorkspacesOut => "workspacesOut",
            Self::SpecialWorkspace => "specialWorkspace",
            Self::SpecialWorkspaceIn => "specialWorkspaceIn",
            Self::SpecialWorkspaceOut => "specialWorkspaceOut",
            Self::ZoomFactor => "zoomFactor",
            Self::MonitorAdded => "monitorAdded",
        }
    }

    /// Parent leaf in Hyprland's tree, or `None` at the roots.
    #[must_use]
    pub const fn parent(&self) -> Option<Self> {
        match self {
            Self::Global | Self::InternalFadeCtm => None,
            Self::Windows
            | Self::Layers
            | Self::Fade
            | Self::Border
            | Self::BorderAngle
            | Self::ShadowAngle
            | Self::GlowAngle
            | Self::Workspaces
            | Self::ZoomFactor
            | Self::MonitorAdded => Some(Self::Global),
            Self::LayersIn | Self::LayersOut => Some(Self::Layers),
            Self::WindowsIn | Self::WindowsOut | Self::WindowsMove => Some(Self::Windows),
            Self::FadeIn
            | Self::FadeOut
            | Self::FadeSwitch
            | Self::FadeShadow
            | Self::FadeGlow
            | Self::FadeDim
            | Self::FadeLayers
            | Self::FadePopups
            | Self::FadeDpms => Some(Self::Fade),
            Self::FadeLayersIn | Self::FadeLayersOut => Some(Self::FadeLayers),
            Self::FadePopupsIn | Self::FadePopupsOut => Some(Self::FadePopups),
            Self::WorkspacesIn | Self::WorkspacesOut | Self::SpecialWorkspace => {
                Some(Self::Workspaces)
            }
            Self::SpecialWorkspaceIn | Self::SpecialWorkspaceOut => {
                Some(Self::SpecialWorkspace)
            }
        }
    }

    /// Leaf by Hyprland name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|leaf| leaf.name() == name)
    }
}

/// Configuration for one animation leaf.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LeafConfig {
    /// Leaf this config belongs to.
    pub leaf: Leaf,
    /// Whether the leaf animates at all.
    pub enabled: bool,
    /// Hyprland speed; nominal duration is `speed * 100` ms. Ignored
    /// for spring curves (the physics settles the segment).
    pub speed: f32,
    /// Easing curve.
    pub curve: CurveKind,
    /// Parsed style string.
    pub style: AnimStyle,
}

impl LeafConfig {
    /// Config without a style.
    #[must_use]
    pub const fn new(leaf: Leaf, enabled: bool, speed: f32, curve: CurveKind) -> Self {
        Self {
            leaf,
            enabled,
            speed,
            curve,
            style: AnimStyle {
                popin: None,
                fade: None,
                slidefade: None,
                slidefade_vertical: false,
                slide: None,
                gnomed: false,
            },
        }
    }

    /// Config with a style string (parsed once here).
    #[must_use]
    pub fn with_style(
        leaf: Leaf,
        enabled: bool,
        speed: f32,
        curve: CurveKind,
        style: &str,
    ) -> Self {
        Self {
            style: AnimStyle::parse(style),
            ..Self::new(leaf, enabled, speed, curve)
        }
    }

    /// Nominal duration in milliseconds (`speed * 100`).
    #[must_use]
    pub fn duration_ms(&self) -> u64 {
        speed_to_ms(self.speed)
    }

    /// Nominal duration.
    #[must_use]
    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.duration_ms())
    }

    /// Whether animating on this leaf is instant: the leaf is disabled,
    /// or it is a bezier leaf with zero duration. Spring leaves are
    /// instant only when disabled.
    #[must_use]
    pub fn is_instant(&self) -> bool {
        !self.enabled || (matches!(self.curve, CurveKind::Bezier(_)) && self.duration_ms() == 0)
    }
}

/// A value type that can chase a goal under bezier and spring curves.
/// `spring_segment` integrates the same oscillator per component;
/// `is_settled` decides when a spring segment has arrived closely
/// enough to snap exactly onto its goal.
pub trait AnimValue: Copy + PartialEq + std::fmt::Debug {
    /// Linear interpolation; `t` may overshoot outside `[0, 1]`.
    fn lerp(from: Self, to: Self, t: f32) -> Self;
    /// The zero value (velocity and span computations).
    fn zero() -> Self;
    /// Per-component spring segment: starting at `from` with velocity
    /// `v0` (value units per second) at segment start, the value and
    /// velocity `t_secs` later, chasing `goal`.
    fn spring_segment(
        from: Self,
        goal: Self,
        v0: Self,
        t_secs: f32,
        params: SpringParams,
    ) -> (Self, Self);
    /// Whether `current` is close enough to `goal` (with this
    /// velocity) to snap onto the goal.
    fn is_settled(current: Self, goal: Self, velocity: Self) -> bool;
}

fn spring_scalar(from: f32, goal: f32, v0: f32, t_secs: f32, params: SpringParams) -> (f32, f32) {
    let math = SpringMath::new(params);
    let (d, v) = spring_segment_scalar(
        &math,
        f64::from(from - goal),
        f64::from(v0),
        f64::from(t_secs),
    );
    (goal + d as f32, v as f32)
}

impl AnimValue for f32 {
    fn lerp(from: Self, to: Self, t: f32) -> Self {
        from + (to - from) * t
    }

    fn zero() -> Self {
        0.0
    }

    fn spring_segment(
        from: Self,
        goal: Self,
        v0: Self,
        t_secs: f32,
        params: SpringParams,
    ) -> (Self, Self) {
        spring_scalar(from, goal, v0, t_secs, params)
    }

    fn is_settled(current: Self, goal: Self, velocity: Self) -> bool {
        (current - goal).abs() <= 1e-3 && velocity.abs() <= 1e-2
    }
}

impl AnimValue for Vec2 {
    fn lerp(from: Self, to: Self, t: f32) -> Self {
        Self::lerp(from, to, t)
    }

    fn zero() -> Self {
        Self::ZERO
    }

    fn spring_segment(
        from: Self,
        goal: Self,
        v0: Self,
        t_secs: f32,
        params: SpringParams,
    ) -> (Self, Self) {
        let (x, vx) = spring_scalar(from.x, goal.x, v0.x, t_secs, params);
        let (y, vy) = spring_scalar(from.y, goal.y, v0.y, t_secs, params);
        (Self::new(x, y), Self::new(vx, vy))
    }

    fn is_settled(current: Self, goal: Self, velocity: Self) -> bool {
        (current.x - goal.x).abs() <= 0.05
            && (current.y - goal.y).abs() <= 0.05
            && velocity.x.abs() <= 0.5
            && velocity.y.abs() <= 0.5
    }
}

/// One window's animated geometry: position, size, and alpha. A single
/// segment chases all three so alpha, pop-in scale, and move share one
/// clock (Hyprland uses separate variables per leaf; Kit's combined
/// variable is the phase-2 integration simplification).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowGeom {
    /// Top-left position.
    pub pos: Vec2,
    /// Size.
    pub size: Vec2,
    /// Opacity multiplier.
    pub alpha: f32,
}

impl WindowGeom {
    /// Builds a geometry value.
    #[must_use]
    pub const fn new(pos: Vec2, size: Vec2, alpha: f32) -> Self {
        Self { pos, size, alpha }
    }
}

impl AnimValue for WindowGeom {
    fn lerp(from: Self, to: Self, t: f32) -> Self {
        Self {
            pos: Vec2::lerp(from.pos, to.pos, t),
            size: Vec2::lerp(from.size, to.size, t),
            alpha: f32::lerp(from.alpha, to.alpha, t),
        }
    }

    fn zero() -> Self {
        Self::default()
    }

    fn spring_segment(
        from: Self,
        goal: Self,
        v0: Self,
        t_secs: f32,
        params: SpringParams,
    ) -> (Self, Self) {
        let (pos, vpos) = Vec2::spring_segment(from.pos, goal.pos, v0.pos, t_secs, params);
        let (size, vsize) = Vec2::spring_segment(from.size, goal.size, v0.size, t_secs, params);
        let (alpha, valpha) =
            f32::spring_segment(from.alpha, goal.alpha, v0.alpha, t_secs, params);
        (
            Self {
                pos,
                size,
                alpha,
            },
            Self {
                pos: vpos,
                size: vsize,
                alpha: valpha,
            },
        )
    }

    fn is_settled(current: Self, goal: Self, velocity: Self) -> bool {
        Vec2::is_settled(current.pos, goal.pos, velocity.pos)
            && Vec2::is_settled(current.size, goal.size, velocity.size)
            && f32::is_settled(current.alpha, goal.alpha, velocity.alpha)
    }
}

/// Safety cap for spring segments: an undamped or near-undamped spring
/// never satisfies the settle test, so segments force-settle after this
/// long. The user's `spring_reflow` settles in well under a second; the
/// cap only guards pathological parameters (and conveniently matches
/// the nominal 10 s duration of a `speed = 100` spring leaf).
pub const MAX_SPRING_SECS: f32 = 10.0;

/// A goal/current animation variable for one leaf (Hyprland's
/// `CGenericAnimatedVariable` semantics). `set_goal` retargets
/// mid-flight from the *current* value — including the current spring
/// velocity — so retargeting never jumps. `tick(now)` evaluates the
/// segment closed-form at `now`; repeated ticks at the same instant are
/// idempotent, letting one frame sample many readers consistently.
#[derive(Clone, Debug)]
pub struct AnimatedVar<T: AnimValue> {
    /// Value rendered this frame.
    current: T,
    /// Segment start value (the value when the goal was set).
    from: T,
    /// Target value.
    goal: T,
    /// Velocity at the last tick (springs only; zero for beziers).
    velocity: T,
    /// Velocity frozen at segment start (spring segments need it for
    /// the closed-form solution).
    segment_velocity: T,
    /// Leaf configuration driving this variable.
    config: LeafConfig,
    /// Segment start, when animating.
    started: Option<Instant>,
    /// Whether a segment is still chasing its goal.
    animating: bool,
}

impl<T: AnimValue> AnimatedVar<T> {
    /// A settled variable holding `value`.
    #[must_use]
    pub fn new(value: T, config: LeafConfig) -> Self {
        Self {
            current: value,
            from: value,
            goal: value,
            velocity: T::zero(),
            segment_velocity: T::zero(),
            config,
            started: None,
            animating: false,
        }
    }

    /// Snaps current and goal to `value`, cancelling any segment
    /// (Hyprland's `setValueAndWarp`).
    pub fn warp(&mut self, value: T) {
        self.current = value;
        self.from = value;
        self.goal = value;
        self.velocity = T::zero();
        self.segment_velocity = T::zero();
        self.started = None;
        self.animating = false;
    }

    /// Freezes the variable at its current value as the new goal.
    #[allow(dead_code)]
    pub fn cancel(&mut self) {
        let current = self.current;
        self.warp(current);
    }

    /// Retargets the goal. Any in-flight segment is first materialized
    /// at `now`, and the new segment starts from that current value
    /// (and, for springs, its current velocity), so the rendered value
    /// is continuous across the retarget. Instant leaves warp straight
    /// to the goal.
    pub fn set_goal(&mut self, goal: T, now: Instant) {
        if self.config.is_instant() {
            self.warp(goal);
            return;
        }
        if self.animating {
            self.tick(now);
        }
        self.from = self.current;
        self.segment_velocity = self.velocity;
        self.goal = goal;
        if self.from == self.goal && self.segment_velocity == T::zero() {
            self.warp(goal);
            return;
        }
        self.started = Some(now);
        self.animating = true;
    }

    /// Advances the variable to `now`. Returns `true` exactly once:
    /// on the tick that reaches the goal. Settled variables return
    /// `false` and do not move.
    pub fn tick(&mut self, now: Instant) -> bool {
        if !self.animating {
            return false;
        }
        let Some(started) = self.started else {
            self.animating = false;
            return false;
        };
        let elapsed = now
            .checked_duration_since(started)
            .unwrap_or(Duration::ZERO);
        match self.config.curve {
            CurveKind::Bezier(curve) => {
                let duration = self.config.duration();
                if duration.is_zero()
                    || elapsed >= duration
                {
                    return self.finish();
                }
                let p = elapsed.as_secs_f32() / duration.as_secs_f32();
                self.current = T::lerp(self.from, self.goal, bezier_y(curve, p));
                self.velocity = T::zero();
                false
            }
            CurveKind::Spring(params) => {
                let t_secs = elapsed.as_secs_f32();
                let (value, velocity) =
                    T::spring_segment(self.from, self.goal, self.segment_velocity, t_secs, params);
                self.current = value;
                self.velocity = velocity;
                if t_secs >= MAX_SPRING_SECS || T::is_settled(value, self.goal, velocity) {
                    self.finish()
                } else {
                    false
                }
            }
        }
    }

    fn finish(&mut self) -> bool {
        self.current = self.goal;
        self.from = self.goal;
        self.velocity = T::zero();
        self.segment_velocity = T::zero();
        self.started = None;
        self.animating = false;
        true
    }

    /// Whether a segment is still chasing its goal.
    #[must_use]
    pub fn is_animating(&self) -> bool {
        self.animating
    }

    /// Current (rendered) value.
    #[must_use]
    pub fn current(&self) -> T {
        self.current
    }

    /// Target value.
    #[must_use]
    pub fn goal(&self) -> T {
        self.goal
    }

    /// Segment start value.
    #[must_use]
    #[allow(dead_code)]
    pub fn from(&self) -> T {
        self.from
    }

    /// Velocity at the last tick (springs only).
    #[must_use]
    #[allow(dead_code)]
    pub fn velocity(&self) -> T {
        self.velocity
    }

    /// Leaf configuration driving this variable.
    #[must_use]
    pub const fn config(&self) -> &LeafConfig {
        &self.config
    }

    /// Nominal eased progress of the current segment at `now`
    /// (1.0 when settled). For spring segments this is the unit step
    /// response from rest; a retargeted spring's actual value also
    /// carries its inherited velocity.
    #[must_use]
    pub fn eased_progress(&self, now: Instant) -> f32 {
        if !self.animating {
            return 1.0;
        }
        match self.started {
            Some(started) => self
                .config
                .curve
                .eval_progress(
                    now.checked_duration_since(started)
                        .unwrap_or(Duration::ZERO),
                    self.config.duration(),
                ),
            None => 1.0,
        }
    }
}

/// A window geometry variable (position + size + alpha under one leaf).
#[derive(Clone, Debug)]
pub struct WindowAnimVar {
    /// The underlying combined variable.
    inner: AnimatedVar<WindowGeom>,
}

impl WindowAnimVar {
    /// A settled variable holding `geom`.
    #[must_use]
    pub fn new(geom: WindowGeom, config: LeafConfig) -> Self {
        Self {
            inner: AnimatedVar::new(geom, config),
        }
    }

    /// Snaps to `geom`, cancelling any segment.
    pub fn warp(&mut self, geom: WindowGeom) {
        self.inner.warp(geom);
    }

    /// Retargets to `geom` from the current value at `now`.
    pub fn set_goal(&mut self, geom: WindowGeom, now: Instant) {
        self.inner.set_goal(geom, now);
    }

    /// Advances to `now`; `true` exactly once, when the goal is reached.
    pub fn tick(&mut self, now: Instant) -> bool {
        self.inner.tick(now)
    }

    /// Whether a segment is still chasing its goal.
    #[must_use]
    pub fn is_animating(&self) -> bool {
        self.inner.is_animating()
    }

    /// Current rendered geometry.
    #[must_use]
    pub fn current(&self) -> WindowGeom {
        self.inner.current()
    }

    /// Target geometry.
    #[must_use]
    pub fn goal(&self) -> WindowGeom {
        self.inner.goal()
    }

    /// Leaf configuration driving this variable.
    #[must_use]
    pub const fn config(&self) -> &LeafConfig {
        self.inner.config()
    }

    /// Nominal eased progress of the current segment at `now`.
    #[must_use]
    pub fn eased_progress(&self, now: Instant) -> f32 {
        self.inner.eased_progress(now)
    }
}

/// Key of an active animation: a window id (Kit `ClientId` is `u64`)
/// plus the leaf driving it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AnimKey {
    /// Window/client id.
    pub window: u64,
    /// Animation leaf.
    pub leaf: Leaf,
}

impl AnimKey {
    /// Builds a key.
    #[must_use]
    pub const fn new(window: u64, leaf: Leaf) -> Self {
        Self { window, leaf }
    }
}

/// Owns per-leaf configurations and every in-flight window animation.
///
/// `tick_all(now)` is meant to be called once per presented frame: it
/// advances each active variable to `now`, removes the ones that
/// settled, and returns their keys as the completion signal (the
/// caller then applies end-state effects such as unmapping a closing
/// window). Disabled or zero-duration bezier leaves never enter the
/// active set as animating segments: `begin` warps them to the goal.
#[derive(Clone, Debug)]
pub struct AnimationManager {
    /// Explicitly configured leaves (ancestors consulted on lookup).
    configs: HashMap<Leaf, LeafConfig>,
    /// In-flight (or settled-but-not-yet-ticked) variables by key.
    active: HashMap<AnimKey, WindowAnimVar>,
}

impl AnimationManager {
    /// Manager seeded with the user's `general.lua` leaf values
    /// (see `seeded_defaults`).
    #[must_use]
    pub fn new() -> Self {
        let mut manager = Self {
            configs: HashMap::new(),
            active: HashMap::new(),
        };
        for config in Self::seeded_defaults() {
            manager.set_leaf_config(config);
        }
        manager
    }

    /// Leaf configs from `~/.config/hypr/custom/general.lua` lines
    /// 127-149, with curves from lines 121-125. Leaves the user did not
    /// set are absent and resolve through their parents.
    #[must_use]
    pub fn seeded_defaults() -> Vec<LeafConfig> {
        use CurveKind::{Bezier, Spring};
        vec![
            LeafConfig::new(Leaf::Global, true, 3.5, Bezier(MD3_EXPRESSIVE)),
            LeafConfig::new(Leaf::Border, true, 5.0, Bezier(MD3_DECEL)),
            LeafConfig::new(Leaf::Windows, true, 3.5, Bezier(MD3_EXPRESSIVE)),
            LeafConfig::with_style(Leaf::WindowsIn, true, 2.8, Bezier(MD3_EXPRESSIVE), "popin 85%"),
            LeafConfig::with_style(
                Leaf::WindowsOut,
                true,
                100.0,
                Spring(SpringParams::SPRING_REFLOW),
                "popin 50% fade 50%",
            ),
            LeafConfig::new(Leaf::WindowsMove, true, 2.0, Bezier(FAST_DECEL)),
            LeafConfig::new(Leaf::Fade, true, 2.0, Bezier(MD3_DECEL)),
            LeafConfig::new(Leaf::FadeIn, true, 2.0, Bezier(MD3_DECEL)),
            LeafConfig::new(Leaf::FadeOut, true, 1.5, Bezier(MD3_ACCEL)),
            LeafConfig::new(Leaf::Layers, true, 3.0, Bezier(MD3_EXPRESSIVE)),
            LeafConfig::with_style(Leaf::LayersIn, true, 2.8, Bezier(MD3_EXPRESSIVE), "popin 85%"),
            LeafConfig::with_style(Leaf::LayersOut, true, 1.8, Bezier(MD3_ACCEL), "popin 85%"),
            LeafConfig::new(Leaf::FadeLayersIn, true, 2.0, Bezier(MD3_DECEL)),
            LeafConfig::new(Leaf::FadeLayersOut, true, 1.5, Bezier(MD3_ACCEL)),
            LeafConfig::with_style(Leaf::Workspaces, true, 3.8, Bezier(MD3_EXPRESSIVE), "slidefade 20%"),
            LeafConfig::new(Leaf::ZoomFactor, false, 1.0, Bezier(CURVE_DEFAULT)),
            LeafConfig::new(Leaf::MonitorAdded, false, 6.9, Bezier(CURVE_DEFAULT)),
        ]
    }

    /// Sets (or replaces) the config stored for a leaf.
    pub fn set_leaf_config(&mut self, config: LeafConfig) {
        self.configs.insert(config.leaf, config);
    }

    /// The config explicitly stored for a leaf, if any.
    #[must_use]
    pub fn leaf_config(&self, leaf: Leaf) -> Option<&LeafConfig> {
        self.configs.get(&leaf)
    }

    /// Effective config for a leaf: its own config if set, otherwise
    /// the nearest configured ancestor's values (the returned config's
    /// `leaf` field is set to the requested leaf). Falls back to a
    /// Hyprland-style global default (speed 8, `default` curve) when
    /// nothing in the ancestry is configured.
    #[must_use]
    pub fn config_for(&self, leaf: Leaf) -> LeafConfig {
        let mut cursor = Some(leaf);
        while let Some(current) = cursor {
            if let Some(config) = self.configs.get(&current) {
                let mut resolved = *config;
                resolved.leaf = leaf;
                return resolved;
            }
            cursor = current.parent();
        }
        LeafConfig::new(leaf, true, 8.0, CurveKind::Bezier(CURVE_DEFAULT))
    }

    /// Starts (or restarts) the animation for `key`, warping to `from`
    /// and chasing `goal` from `now`. Instant leaves warp to `goal`
    /// immediately and never report animating.
    pub fn begin(
        &mut self,
        key: AnimKey,
        from: WindowGeom,
        goal: WindowGeom,
        now: Instant,
    ) -> &mut WindowAnimVar {
        let config = self.config_for(key.leaf);
        let entry = self
            .active
            .entry(key)
            .or_insert_with(|| WindowAnimVar::new(from, config));
        entry.warp(from);
        entry.set_goal(goal, now);
        entry
    }

    /// Opens a window: warps to the pop-in start geometry (or the goal
    /// geometry without a popin style) at alpha 0 and chases `goal`.
    pub fn begin_windows_in(
        &mut self,
        window: u64,
        goal: WindowGeom,
        now: Instant,
    ) -> &mut WindowAnimVar {
        let config = self.config_for(Leaf::WindowsIn);
        let (pos, size) = if config.style.popin.is_some() {
            popin_rect(goal.pos, goal.size, &config.style, 0.0, false)
        } else {
            (goal.pos, goal.size)
        };
        let from = WindowGeom {
            pos,
            size,
            alpha: 0.0,
        };
        self.begin(AnimKey::new(window, Leaf::WindowsIn), from, goal, now)
    }

    /// Closes a window: chases the pop-in-shrunk geometry around the
    /// layout goal (Hyprland's `animateOut` applies popin around the
    /// goal box) and fades alpha out per the leaf's fade style.
    pub fn begin_windows_out(
        &mut self,
        window: u64,
        current: WindowGeom,
        goal: WindowGeom,
        now: Instant,
    ) -> &mut WindowAnimVar {
        let config = self.config_for(Leaf::WindowsOut);
        let (pos, size) = if config.style.popin.is_some() {
            popin_rect(goal.pos, goal.size, &config.style, 1.0, true)
        } else {
            (goal.pos, goal.size)
        };
        let target = WindowGeom {
            pos,
            size,
            alpha: config.style.fade_out_alpha(1.0),
        };
        self.begin(AnimKey::new(window, Leaf::WindowsOut), current, target, now)
    }

    /// Retargets an existing animation to a new goal from its current
    /// value at `now`. Returns `false` when no animation is active for
    /// the key (use `begin` to start one).
    pub fn retarget(&mut self, key: AnimKey, goal: WindowGeom, now: Instant) -> bool {
        match self.active.get_mut(&key) {
            Some(entry) => {
                entry.set_goal(goal, now);
                true
            }
            None => false,
        }
    }

    /// The active variable for a key, if any.
    #[must_use]
    pub fn get(&self, key: AnimKey) -> Option<&WindowAnimVar> {
        self.active.get(&key)
    }

    /// The active variable for a key, mutably.
    pub fn get_mut(&mut self, key: AnimKey) -> Option<&mut WindowAnimVar> {
        self.active.get_mut(&key)
    }

    /// Whether an animation is active and still chasing its goal.
    #[must_use]
    pub fn is_animating(&self, key: AnimKey) -> bool {
        self.active
            .get(&key)
            .is_some_and(WindowAnimVar::is_animating)
    }

    /// Advances every active variable to `now`, removes the ones that
    /// settled on this tick, and returns their keys. Call once per
    /// presented frame.
    pub fn tick_all(&mut self, now: Instant) -> Vec<AnimKey> {
        let mut completed = Vec::new();
        for (key, entry) in &mut self.active {
            if entry.tick(now) {
                completed.push(*key);
            }
        }
        for key in &completed {
            self.active.remove(key);
        }
        completed
    }

    /// Cancels one animation without completing it. Returns `false`
    /// when the key was not active.
    pub fn cancel(&mut self, key: AnimKey) -> bool {
        self.active.remove(&key).is_some()
    }

    /// Cancels every leaf animation for a window (e.g. on unmap).
    /// Returns how many were removed.
    pub fn cancel_window(&mut self, window: u64) -> usize {
        let before = self.active.len();
        self.active.retain(|key, _| key.window != window);
        before - self.active.len()
    }

    /// Number of tracked variables (including settled ones not yet
    /// removed by a completing tick).
    #[must_use]
    pub fn len(&self) -> usize {
        self.active.len()
    }

    /// Whether nothing is tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }
}

impl Default for AnimationManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    fn config(leaf: Leaf, speed: f32, curve: CurveKind) -> LeafConfig {
        LeafConfig::new(leaf, true, speed, curve)
    }

    #[test]
    fn bezier_hits_both_endpoints_exactly() {
        for curve in [MD3_EXPRESSIVE, MD3_DECEL, MD3_ACCEL, CURVE_DEFAULT] {
            assert_eq!(bezier_y(curve, 0.0), 0.0);
            assert_eq!(bezier_y(curve, 1.0), 1.0);
            assert_eq!(bezier_y(curve, -0.5), 0.0);
            assert_eq!(bezier_y(curve, 1.5), 1.0);
        }
    }

    #[test]
    fn bezier_inverse_accuracy_against_parametric_points() {
        // For parametric points (x(t), y(t)) the evaluator must return
        // y(t): that is inverse accuracy for the x-curve solve.
        for curve in [MD3_EXPRESSIVE, MD3_DECEL, MD3_ACCEL] {
            let [x1, y1, x2, y2] = curve.map(f64::from);
            for step in 0..=40 {
                let t = f64::from(step) / 40.0;
                let x = cubic(t, x1, x2) as f32;
                let y = cubic(t, y1, y2) as f32;
                let solved = bezier_y(curve, x);
                assert!(
                    (solved - y).abs() < 1e-4,
                    "curve {curve:?} t={t}: bezier_y({x})={solved}, want {y}",
                );
            }
        }
    }

    #[test]
    fn bezier_overshoot_curve_exceeds_one_then_settles() {
        let mut max = f32::MIN;
        for step in 0..=200 {
            max = max.max(bezier_y(MD3_EXPRESSIVE, step as f32 / 200.0));
        }
        assert!(max > 1.01, "md3_expressive should overshoot, max={max}");
        assert_eq!(bezier_y(MD3_EXPRESSIVE, 1.0), 1.0);
    }

    #[test]
    fn bezier_monotonic_for_decel_curves() {
        for curve in [MD3_DECEL, FAST_DECEL, MD3_ACCEL, CURVE_DEFAULT] {
            let mut previous = f32::MIN;
            for step in 0..=100 {
                let value = bezier_y(curve, step as f32 / 100.0);
                assert!(value >= previous - 1e-6, "curve {curve:?} went backwards");
                previous = value;
            }
        }
    }

    #[test]
    fn bezier_nonfinite_curve_falls_back_to_linear() {
        assert_eq!(bezier_y([f32::NAN, 0.0, 0.0, 1.0], 0.25), 0.25);
        assert_eq!(bezier_y([0.0, f32::INFINITY, 0.0, 1.0], 0.75), 0.75);
        assert_eq!(bezier_y([0.0, 0.0, 1.0, 1.0], f32::NAN), 0.0);
    }

    #[test]
    fn spring_reflow_derivation() {
        let params = SpringParams::SPRING_REFLOW;
        assert!((params.omega0() - 13.78).abs() < 0.05);
        assert!((params.zeta() - 0.762).abs() < 0.01);
        assert!(params.zeta() < 1.0, "spring_reflow is underdamped");
    }

    #[test]
    fn spring_settles_to_exactly_one() {
        assert_eq!(spring_step(SpringParams::SPRING_REFLOW, 0.0), 0.0);
        assert_eq!(spring_step(SpringParams::SPRING_REFLOW, 3.0), 1.0);
        assert_eq!(spring_unit(SpringParams::SPRING_REFLOW, 3.0), (1.0, 0.0));
    }

    #[test]
    fn spring_underdamped_overshoots() {
        let mut max = f32::MIN;
        for step in 0..=400 {
            max = max.max(spring_step(SpringParams::SPRING_REFLOW, step as f32 * 0.0025));
        }
        assert!(max > 1.01, "expected ~2.5% overshoot, max={max}");
    }

    #[test]
    fn spring_overdamped_never_overshoots_or_goes_backwards() {
        let params = SpringParams {
            stiffness: 100.0,
            damping: 40.0,
            mass: 1.0,
        };
        assert!(params.zeta() > 1.0);
        let mut previous = 0.0;
        for step in 0..=400 {
            let value = spring_step(params, step as f32 * 0.01);
            assert!(value <= 1.0 + 1e-6, "overdamped overshot: {value}");
            assert!(value >= previous - 1e-6, "overdamped went backwards");
            previous = value;
        }
        assert_eq!(spring_step(params, 5.0), 1.0);
    }

    #[test]
    fn spring_critical_damping_settles_without_nan() {
        let params = SpringParams {
            stiffness: 100.0,
            damping: 20.0,
            mass: 1.0,
        };
        assert!((params.zeta() - 1.0).abs() < 1e-6);
        for step in 0..=200 {
            let t = step as f32 * 0.01;
            let value = spring_step(params, t);
            assert!(value.is_finite(), "t={t} value={value}");
            assert!(value <= 1.0 + 1e-6, "critical overshot at t={t}: {value}");
        }
        assert_eq!(spring_step(params, 3.0), 1.0);
    }

    #[test]
    fn spring_zero_huge_and_infinite_t_do_not_nan() {
        let params = SpringParams::SPRING_REFLOW;
        assert_eq!(spring_step(params, 0.0), 0.0);
        assert_eq!(spring_step(params, -1.0), 0.0);
        let huge = spring_step(params, 1.0e9);
        assert!(huge.is_finite());
        assert_eq!(huge, 1.0);
        assert_eq!(spring_step(params, f32::INFINITY), 1.0);
        assert_eq!(spring_step(params, f32::NAN), 0.0);
    }

    #[test]
    fn spring_hostile_params_do_not_nan() {
        let params = SpringParams {
            stiffness: f32::NAN,
            damping: -5.0,
            mass: 0.0,
        };
        for t in [0.0, 0.1, 1.0, 100.0] {
            assert!(spring_step(params, t).is_finite(), "t={t}");
        }
    }

    #[test]
    fn animated_var_bezier_retarget_is_continuous() {
        let base = Instant::now();
        let mut var = AnimatedVar::new(0.0f32, config(Leaf::WindowsMove, 2.0, CurveKind::Bezier(FAST_DECEL)));
        var.set_goal(100.0, base);
        let mid = at(base, 80);
        assert!(!var.tick(mid));
        let before = var.current();
        assert!(before > 1.0 && before < 99.0, "mid-flight value {before}");
        var.set_goal(200.0, mid);
        // Same instant after retarget: no position jump.
        assert!(!var.tick(mid));
        assert!(
            (var.current() - before).abs() < 1e-3,
            "retarget jumped: {} -> {}",
            before,
            var.current()
        );
        assert!(!var.tick(at(mid, 100)));
        let later = var.current();
        assert!(later > before, "should keep travelling toward new goal");
        assert!(var.tick(at(mid, 250)), "second segment completes");
        assert_eq!(var.current(), 200.0);
        assert!(!var.is_animating());
    }

    #[test]
    fn animated_var_spring_retarget_keeps_value_and_velocity() {
        let base = Instant::now();
        let mut var = AnimatedVar::new(
            0.0f32,
            config(
                Leaf::WindowsOut,
                100.0,
                CurveKind::Spring(SpringParams::SPRING_REFLOW),
            ),
        );
        var.set_goal(100.0, base);
        let mid = at(base, 120);
        assert!(!var.tick(mid));
        let (before, velocity_before) = (var.current(), var.velocity());
        assert!(velocity_before.abs() > 1.0, "spring should be moving");
        var.set_goal(0.0, mid);
        assert!(!var.tick(mid));
        assert!((var.current() - before).abs() < 1e-3, "spring retarget jumped");
        assert!(
            (var.velocity() - velocity_before).abs() < 1e-2,
            "spring retarget dropped velocity: {velocity_before} -> {}",
            var.velocity()
        );
        assert!(var.tick(at(mid, 3000)), "spring settles on new goal");
        assert_eq!(var.current(), 0.0);
    }

    #[test]
    fn animated_var_completion_fires_exactly_once() {
        let base = Instant::now();
        let mut var = AnimatedVar::new(
            Vec2::ZERO,
            config(Leaf::WindowsMove, 2.0, CurveKind::Bezier(FAST_DECEL)),
        );
        var.set_goal(Vec2::new(50.0, 80.0), base);
        assert!(var.is_animating());
        assert!(!var.tick(at(base, 199)));
        assert!(var.tick(at(base, 200)), "completes at duration");
        assert!(!var.tick(at(base, 500)), "completion is an edge, not a level");
        assert_eq!(var.current(), Vec2::new(50.0, 80.0));
    }

    #[test]
    fn animated_var_disabled_and_zero_duration_are_instant() {
        let base = Instant::now();
        let mut disabled = AnimatedVar::new(
            0.0f32,
            LeafConfig::new(Leaf::WindowsMove, false, 2.0, CurveKind::Bezier(FAST_DECEL)),
        );
        disabled.set_goal(10.0, base);
        assert!(!disabled.is_animating());
        assert_eq!(disabled.current(), 10.0);
        assert!(!disabled.tick(base));

        let mut zero = AnimatedVar::new(
            0.0f32,
            config(Leaf::WindowsMove, 0.0, CurveKind::Bezier(FAST_DECEL)),
        );
        zero.set_goal(10.0, base);
        assert!(!zero.is_animating());
        assert_eq!(zero.current(), 10.0);

        let mut spring_off = AnimatedVar::new(
            0.0f32,
            LeafConfig::new(
                Leaf::WindowsOut,
                false,
                100.0,
                CurveKind::Spring(SpringParams::SPRING_REFLOW),
            ),
        );
        spring_off.set_goal(10.0, base);
        assert_eq!(spring_off.current(), 10.0);
    }

    #[test]
    fn animated_var_warp_cancels_segment() {
        let base = Instant::now();
        let mut var = AnimatedVar::new(0.0f32, config(Leaf::WindowsMove, 2.0, CurveKind::Bezier(FAST_DECEL)));
        var.set_goal(100.0, base);
        assert!(!var.tick(at(base, 50)));
        var.warp(42.0);
        assert!(!var.is_animating());
        assert_eq!(var.current(), 42.0);
        assert_eq!(var.goal(), 42.0);
        assert!(!var.tick(at(base, 500)));
    }

    #[test]
    fn popin_scale_starts_at_style_percentage() {
        let style = AnimStyle::parse("popin 85%");
        assert_eq!(style.popin, Some(0.85));
        assert!((style.popin_scale(0.0) - 0.85).abs() < 1e-6);
        assert_eq!(style.popin_scale(1.0), 1.0);
        assert!(style.popin_scale(1.05) > 1.0, "overshoot scales past full size");
        assert_eq!(AnimStyle::default().popin_scale(0.0), 1.0);
        assert_eq!(AnimStyle::parse("popin").popin, Some(0.0));
    }

    #[test]
    fn popin_rect_shrinks_centred_around_goal() {
        let style = AnimStyle::parse("popin 85%");
        let goal_pos = Vec2::new(100.0, 100.0);
        let goal_size = Vec2::new(200.0, 100.0);
        let (pos, size) = popin_rect(goal_pos, goal_size, &style, 0.0, false);
        assert_eq!(size, Vec2::new(170.0, 85.0));
        assert_eq!(pos, Vec2::new(115.0, 107.5));
        let (close_pos, close_size) = popin_rect(goal_pos, goal_size, &style, 1.0, true);
        assert_eq!((close_pos, close_size), (pos, size));
        let (end_pos, end_size) = popin_rect(goal_pos, goal_size, &style, 1.0, false);
        assert_eq!((end_pos, end_size), (goal_pos, goal_size));
    }

    #[test]
    fn slidefade_parse_and_offset_sign_and_scale() {
        let style = AnimStyle::parse("slidefade 20%");
        assert_eq!(style.slidefade, Some(0.2));
        // Incoming workspace, moving to a higher index (direction +1):
        // starts one fifth of the extent to the incoming side.
        assert!((style.slidefade_offset(1000.0, 0.0, 1.0) + 200.0).abs() < 1e-4);
        assert!((style.slidefade_offset(1000.0, 1.0, 1.0)).abs() < 1e-4);
        assert!((style.slidefade_offset(1000.0, 0.5, 1.0) + 100.0).abs() < 1e-4);
        // Opposite travel direction flips the sign.
        assert!((style.slidefade_offset(1000.0, 0.0, -1.0) - 200.0).abs() < 1e-4);
        assert!((slidefade_offset(&style, 1000.0, 0.0, 1.0) + 200.0).abs() < 1e-4);
    }

    #[test]
    fn style_parses_multi_token_windows_out() {
        let style = AnimStyle::parse("popin 50% fade 50%");
        assert_eq!(style.popin, Some(0.5));
        assert_eq!(style.fade, Some(0.5));
        assert_eq!(style.fade_out_alpha(0.0), 1.0);
        assert_eq!(style.fade_out_alpha(1.0), 0.5);
        assert_eq!(style.fade_in_alpha(0.0), 0.5);
        assert_eq!(style.fade_in_alpha(1.0), 1.0);
    }

    #[test]
    fn style_parses_slide_and_gnomed() {
        let slide = AnimStyle::parse("slide bottom");
        assert_eq!(slide.slide, Some(SlideDir::Bottom));
        let fought = AnimStyle::parse("GNOMED");
        assert!(fought.gnomed);
        let vert = AnimStyle::parse("slidefadevert 20%");
        assert_eq!(vert.slidefade, Some(0.2));
        assert!(vert.slidefade_vertical);
        assert!(AnimStyle::parse("").is_none());
        assert!(AnimStyle::parse("bogus token").is_none());
    }

    #[test]
    fn duration_conversion_is_speed_times_100() {
        assert_eq!(speed_to_ms(2.8), 280);
        assert_eq!(speed_to_ms(3.8), 380);
        assert_eq!(speed_to_ms(1.5), 150);
        assert_eq!(speed_to_ms(0.0), 0);
        assert_eq!(speed_to_ms(-2.0), 0);
        assert_eq!(speed_to_ms(f32::NAN), 0);
        let manager = AnimationManager::new();
        assert_eq!(manager.config_for(Leaf::WindowsIn).duration_ms(), 280);
        assert_eq!(manager.config_for(Leaf::Workspaces).duration_ms(), 380);
        assert_eq!(manager.config_for(Leaf::FadeOut).duration_ms(), 150);
    }

    #[test]
    fn seeded_defaults_match_user_general_lua() {
        let manager = AnimationManager::new();

        let windows_in = manager.config_for(Leaf::WindowsIn);
        assert!(windows_in.enabled);
        assert_eq!(windows_in.curve, CurveKind::Bezier(MD3_EXPRESSIVE));
        assert_eq!(windows_in.style.popin, Some(0.85));

        let windows_out = manager.config_for(Leaf::WindowsOut);
        assert_eq!(
            windows_out.curve,
            CurveKind::Spring(SpringParams::SPRING_REFLOW)
        );
        assert_eq!(windows_out.style.popin, Some(0.5));
        assert_eq!(windows_out.style.fade, Some(0.5));

        assert_eq!(
            manager.config_for(Leaf::WindowsMove).curve,
            CurveKind::Bezier(FAST_DECEL)
        );
        assert_eq!(manager.config_for(Leaf::WindowsMove).duration_ms(), 200);
        assert_eq!(
            manager.config_for(Leaf::FadeIn).curve,
            CurveKind::Bezier(MD3_DECEL)
        );
        assert_eq!(
            manager.config_for(Leaf::FadeOut).curve,
            CurveKind::Bezier(MD3_ACCEL)
        );
        assert_eq!(manager.config_for(Leaf::LayersIn).style.popin, Some(0.85));
        assert_eq!(manager.config_for(Leaf::LayersOut).duration_ms(), 180);
        assert_eq!(
            manager.config_for(Leaf::Workspaces).style.slidefade,
            Some(0.2)
        );
        assert!(manager.config_for(Leaf::ZoomFactor).is_instant());
        assert!(manager.config_for(Leaf::MonitorAdded).is_instant());
    }

    #[test]
    fn leaf_names_round_trip_and_parents_match_hyprland_tree() {
        for leaf in Leaf::ALL {
            assert_eq!(Leaf::from_name(leaf.name()), Some(leaf), "{}", leaf.name());
        }
        assert_eq!(Leaf::from_name("windowsIn"), Some(Leaf::WindowsIn));
        assert_eq!(Leaf::from_name("no-such-leaf"), None);
        assert_eq!(Leaf::WindowsIn.parent(), Some(Leaf::Windows));
        assert_eq!(Leaf::FadeLayersIn.parent(), Some(Leaf::FadeLayers));
        assert_eq!(Leaf::SpecialWorkspaceOut.parent(), Some(Leaf::SpecialWorkspace));
        assert_eq!(Leaf::Global.parent(), None);
    }

    #[test]
    fn manager_resolves_configs_through_parents() {
        let manager = AnimationManager::new();
        // fadeSwitch is not in the user's config: inherits fade (2.0 decel).
        let switch = manager.config_for(Leaf::FadeSwitch);
        assert_eq!(switch.duration_ms(), 200);
        assert_eq!(switch.curve, CurveKind::Bezier(MD3_DECEL));
        assert_eq!(switch.leaf, Leaf::FadeSwitch);
        // fadeLayers itself is unset: inherits fade.
        assert_eq!(manager.config_for(Leaf::FadeLayers).duration_ms(), 200);
        // workspacesIn inherits workspaces (3.8 expressive).
        let ws_in = manager.config_for(Leaf::WorkspacesIn);
        assert_eq!(ws_in.duration_ms(), 380);
        assert_eq!(ws_in.curve, CurveKind::Bezier(MD3_EXPRESSIVE));
        // Windows move inherits nothing above its own explicit config.
        assert_eq!(manager.config_for(Leaf::WindowsMove).duration_ms(), 200);
    }

    #[test]
    fn manager_windows_in_lifecycle() {
        let base = Instant::now();
        let mut manager = AnimationManager::new();
        let goal = WindowGeom {
            pos: Vec2::new(100.0, 100.0),
            size: Vec2::new(200.0, 100.0),
            alpha: 1.0,
        };
        let key = AnimKey::new(7, Leaf::WindowsIn);
        manager.begin_windows_in(7, goal, base);
        let start = manager.get(key).expect("active").current();
        assert_eq!(start.alpha, 0.0);
        assert_eq!(start.size, Vec2::new(170.0, 85.0));
        assert_eq!(start.pos, Vec2::new(115.0, 107.5));
        assert!(manager.is_animating(key));
        assert!(manager.tick_all(at(base, 100)).is_empty());
        let completed = manager.tick_all(at(base, 280));
        assert_eq!(completed, vec![key]);
        assert!(manager.get(key).is_none(), "completed entries are removed");
        assert!(manager.tick_all(at(base, 400)).is_empty());
    }

    #[test]
    fn manager_windows_out_uses_spring_and_fade_style() {
        let base = Instant::now();
        let mut manager = AnimationManager::new();
        let goal = WindowGeom {
            pos: Vec2::new(100.0, 100.0),
            size: Vec2::new(200.0, 100.0),
            alpha: 1.0,
        };
        let key = AnimKey::new(9, Leaf::WindowsOut);
        manager.begin_windows_out(9, goal, goal, base);
        let var = manager.get(key).expect("active");
        assert_eq!(var.goal().alpha, 0.5, "fade 50% ends at half alpha");
        assert_eq!(var.goal().size, Vec2::new(100.0, 50.0));
        assert!(manager.tick_all(at(base, 2000)) == vec![key]);
    }

    #[test]
    fn manager_disabled_leaf_is_instant() {
        let base = Instant::now();
        let mut manager = AnimationManager::new();
        manager.set_leaf_config(LeafConfig::new(
            Leaf::WindowsIn,
            false,
            2.8,
            CurveKind::Bezier(MD3_EXPRESSIVE),
        ));
        let goal = WindowGeom {
            pos: Vec2::new(10.0, 20.0),
            size: Vec2::new(300.0, 200.0),
            alpha: 1.0,
        };
        let key = AnimKey::new(3, Leaf::WindowsIn);
        manager.begin_windows_in(3, goal, base);
        let var = manager.get(key).expect("tracked");
        assert!(!var.is_animating());
        assert_eq!(var.current(), goal);
        assert!(manager.tick_all(at(base, 50)).is_empty());
    }

    #[test]
    fn manager_cancel_and_retarget() {
        let base = Instant::now();
        let mut manager = AnimationManager::new();
        let from = WindowGeom {
            pos: Vec2::ZERO,
            size: Vec2::new(100.0, 100.0),
            alpha: 1.0,
        };
        let to = WindowGeom {
            pos: Vec2::new(200.0, 0.0),
            ..from
        };
        let key = AnimKey::new(5, Leaf::WindowsMove);
        manager.begin(key, from, to, base);
        assert!(manager.tick_all(at(base, 50)).is_empty());
        let before = manager.get(key).expect("active").current();
        assert!(manager.retarget(key, from, at(base, 50)));
        let after = manager.get(key).expect("active").current();
        assert_eq!(after.pos, before.pos, "retarget must not jump");
        assert!(!manager.retarget(AnimKey::new(404, Leaf::WindowsMove), to, base));
        assert_eq!(manager.cancel_window(5), 1);
        assert!(manager.get(key).is_none());
        assert!(manager.tick_all(at(base, 1000)).is_empty());
        assert!(manager.is_empty());
    }

    #[test]
    fn spring_curve_settle_duration_and_completion() {
        let spring = CurveKind::Spring(SpringParams::SPRING_REFLOW);
        let settle = spring.settle_duration(Duration::ZERO);
        assert!(
            settle > Duration::from_millis(300) && settle < Duration::from_secs(2),
            "reflow settle {settle:?}"
        );
        assert!(!spring.is_settled_at(Duration::ZERO, Duration::ZERO));
        assert!(spring.is_settled_at(Duration::from_secs(5), Duration::ZERO));
        // Beziers settle exactly at the nominal duration.
        let bezier = CurveKind::Bezier(MD3_DECEL);
        assert_eq!(
            bezier.settle_duration(Duration::from_millis(250)),
            Duration::from_millis(250)
        );
        assert!(!bezier.is_settled_at(
            Duration::from_millis(249),
            Duration::from_millis(250)
        ));
        assert!(bezier.is_settled_at(
            Duration::from_millis(250),
            Duration::from_millis(250)
        ));
        // The reflow spring overshoots its goal mid-flight.
        let peak = (0..=100)
            .map(|i| spring_step(SpringParams::SPRING_REFLOW, i as f32 * 0.01))
            .fold(f32::MIN, f32::max);
        assert!(peak > 1.01, "expected overshoot, peak={peak}");
    }
}
