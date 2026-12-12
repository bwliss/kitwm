//! Hyprland-style window rules and layout semantics (pure logic, no state).
//!
//! This module is the Phase-3 port described in `docs/rules-layouts.md`. It
//! parses Hyprland `windowrule` v2 / `hl.window_rule` effect strings, matches
//! windows, resolves the resulting effects last-wins per kind, and provides
//! pure dwindle/master rectangle functions mirroring Hyprland's algorithms.
//! The main agent wires it into `state.rs`/`settings.rs`/`kit-layout` later;
//! nothing here touches live compositor state.
//!
//! # Matching: glob, not regex
//!
//! kitwm has no `regex` dependency (checked `crates/kitwm/Cargo.toml`; the
//! workspace `Cargo.lock` has no direct `regex` crate for kitwm either), and
//! this phase must not add dependencies. Hyprland matches with RE2
//! `FullMatch` plus a `negative:` prefix
//! (`references/hyprland/src/desktop/rule/matchEngine/RegexMatchEngine.cpp:6-17`).
//! The port keeps those two semantics — full-string match and `negative:` —
//! but the pattern language is a small glob: `*` (any sequence, also spelled
//! `.*`), `?` and `.` (any single character), `\x` (literal `x`), and
//! optional leading `^` / trailing `$` anchors (no-ops under full match).
//! RE2 constructs with no glob meaning — character classes, alternation,
//! groups, `+`, `{m,n}` quantifiers — are rejected at construction instead of
//! silently matching literally. Matching is case-sensitive, like RE2; Kit's
//! current exact rule match is case-insensitive (see the bug audit).
//!
//! # Effect strings
//!
//! [`parse_effect`] accepts one Hyprland effect: a name plus whitespace
//! separated arguments, e.g. `float`, `size 800 600`, `workspace 3`,
//! `tag web`, `idleinhibit focus`, `opacity 0.8`, `rounding 12`. Names use
//! Hyprland's current underscore spellings with the legacy v1/v2 aliases
//! (`dimaround`, `noanim`, `minsize`, `pos`, `sizewindow`, ...).
//!
//! Boolean effects take an optional argument. Empty means true ( Hyprland's
//! exec-string form passes `"1"` for a bare word,
//! `WindowRule.cpp:519-528`); `1/true/yes/on` and `0/false/no/off` are also
//! accepted. Anything else is an error — deliberately stricter than
//! Hyprland's `truthy()` helper, which never errors and treats garbage as
//! false (`helpers/string/StringUtils.hpp:51-62`).
//!
//! # Size/move dimensions
//!
//! Hyprland parses `size`/`move`/`min_size`/`max_size` as an *expression*
//! vec2: two whitespace-separated muParser expressions evaluated later with
//! variables such as `monitor_w`/`window_w`
//! (`helpers/math/Expression.cpp:31-47`,
//! `layout/target/WindowTarget.cpp:441-468`). Kit has no muParser, so a
//! component is stored as one of:
//!
//! * `Dim::Px(i32)` — a pixel literal (`800`),
//! * `Dim::Percent(f32)` — `50%`, a percentage of the output work-area
//!   length on that axis (legacy Hyprland rule syntax; Kit convenience),
//! * `Dim::Expr(String)` — any other single token (letters, `_`, operators,
//!   parentheses), kept verbatim for a future evaluator. `[`Dim::resolve`]`
//!   returns `None` for it.
//!
//! Exactly two components are required, which is stricter than Hyprland
//! (its right-hand side absorbs the rest of the string and only fails when
//! evaluated). `size`/`min_size`/`max_size` reject negative pixel literals
//! here rather than at apply time (Hyprland logs and drops `< 1` limits in
//! `WindowRuleApplicator.cpp:243-246,273-276`).
//!
//! # Supported effects
//!
//! [`RuleEffect::supported`] reports whether Kit already has a field to
//! honour the effect today (`settings::WindowStyle`, `view::ClientEntry`).
//! Unsupported variants still parse and resolve, so configurations port
//! losslessly and the integrator can log what it drops. See the doc table
//! in `docs/rules-layouts.md`.

// Not yet called from live code paths; the integrator wires it in.
#![allow(dead_code)]

use std::fmt;

/// Error for malformed effect strings and match patterns.
///
/// Messages name the effect and the offending token, matching the style of
/// `expression::Error` so the config overlay can show them verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    message: String,
}

impl ParseError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ParseError {}

type Result<T> = std::result::Result<T, ParseError>;

/// One size/position component: pixels, percent of the work area, or a raw
/// Hyprland expression kept for a future evaluator.
#[derive(Clone, Debug, PartialEq)]
pub enum Dim {
    /// Absolute pixels.
    Px(i32),
    /// Percentage (0..=100) of the output work-area length on that axis.
    Percent(f32),
    /// Verbatim expression token (`monitor_w*0.5` shape), not evaluated.
    Expr(String),
}

impl Dim {
    /// Resolves to pixels against a work-area length. `Expr` needs the
    /// muParser-style evaluator Kit does not have yet and returns `None`.
    #[must_use]
    pub fn resolve(&self, work_area_len: i32) -> Option<i32> {
        match self {
            Self::Px(px) => Some(*px),
            Self::Percent(pct) => {
                Some((work_area_len as f64 * f64::from(*pct) / 100.0).round() as i32)
            }
            Self::Expr(_) => None,
        }
    }
}

/// A two-component size or position (`size`, `move`, `min_size`, `max_size`).
#[derive(Clone, Debug, PartialEq)]
pub struct Vec2Dim {
    /// Horizontal component.
    pub x: Dim,
    /// Vertical component.
    pub y: Dim,
}

/// A workspace destination from a `workspace` effect.
///
/// Hyprland takes a workspace *string* (number, `name:<name>`,
/// `special:<name>`, relative forms). Relative (`+1`/`-1`) and `empty` forms
/// are rejected here; Kit only has numbered tags today.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceRef {
    /// Numbered workspace, 1-based as written.
    Id(i32),
    /// Named workspace (`name:web`, or a bare non-numeric word).
    Name(String),
    /// Special workspace; empty means the default scratchpad special.
    Special(String),
}

/// How a window inhibits idle, from an `idleinhibit`/`idle_inhibit` effect.
/// Mirrors `parseIdleInhibitMode` (`WindowRule.cpp:83-94`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleInhibitMode {
    /// Never inhibit.
    None,
    /// Always inhibit.
    Always,
    /// Inhibit only while focused.
    Focus,
    /// Inhibit only while fullscreen.
    Fullscreen,
}

/// Parsed `opacity` effect. One value fills all three alphas, as in
/// Hyprland (`WindowRule.cpp:132-135`); `overridden[i]` marks values given
/// the `override` keyword (index 0 = active, 1 = inactive, 2 = fullscreen).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpacityRule {
    /// Focused alpha, 0..=1.
    pub active: f32,
    /// Unfocused alpha, 0..=1.
    pub inactive: f32,
    /// Fullscreen alpha, 0..=1.
    pub fullscreen: f32,
    /// Per-alpha `override` flags.
    pub overridden: [bool; 3],
}

/// Parsed `border_color` effect: up to 10 gradient stops per side plus an
/// optional `<n>deg` angle per side, as in `parseBorderColorRule`
/// (`WindowRule.cpp:141-210`), minus `whole_monitor` (rejected).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BorderColorRule {
    /// Active (focused) gradient stops, straight RGB.
    pub active: Vec<[f32; 3]>,
    /// Inactive gradient stops, straight RGB.
    pub inactive: Vec<[f32; 3]>,
    /// Active gradient angle in degrees.
    pub active_angle_deg: Option<i32>,
    /// Inactive gradient angle in degrees.
    pub inactive_angle_deg: Option<i32>,
}

/// Parsed `rounding` effect: corner radii clockwise from top-left,
/// expanded from 1-4 integers like `Rounding::parse`
/// (`config/shared/rounding/Rounding.cpp:23-49`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundingRule {
    /// `[top-left, top-right, bottom-right, bottom-left]`.
    pub corners: [i32; 4],
    /// The legacy trailing `!` (`rounding! 12`): force the radius. Kit's
    /// single-radius border treats it as a no-op marker.
    pub force: bool,
}

/// Parsed `fullscreen_state`/`fullscreenstate` effect
/// (`WindowRule.cpp:61-81`): internal mode required, client mode optional.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FullscreenState {
    /// Internal fullscreen mode.
    pub internal: i32,
    /// Client fullscreen mode, if given.
    pub client: Option<i32>,
}

/// One Hyprland window-rule effect.
///
/// `Float`/`Tile` are separate variants because Hyprland has separate
/// effect keys that both write the same static field
/// (`WindowRuleApplicator.cpp:464-471`); resolution treats them as one kind.
#[derive(Clone, Debug, PartialEq)]
pub enum RuleEffect {
    /// `float` — start floating. Supported: `WindowStyle.floating`.
    Float,
    /// `tile` — start tiled. Supported: `WindowStyle.floating = false`.
    Tile,
    /// `fullscreen [bool]` — start fullscreen. Supported: `ClientEntry.fullscreen`.
    Fullscreen(bool),
    /// `maximize [bool]` — start maximized. Supported: `ClientEntry.maximized`.
    Maximize(bool),
    /// `fullscreen_state <internal> [client]`. Not supported: Kit has no
    /// internal/client mode pair, only the two booleans above.
    FullscreenState(FullscreenState),
    /// `pin [bool]` — keep on every workspace. Not supported: the closest
    /// Kit field is `ClientEntry.global` (visible on every tag), which is
    /// not the same contract.
    Pin(bool),
    /// `noanim [bool]` — skip open/close animations. Supported:
    /// `ClientEntry.noanimation`.
    NoAnim(bool),
    /// `dimaround [bool]` / `dim_around`. Not supported: Kit has no
    /// dim-around render path.
    DimAround(bool),
    /// `idleinhibit <none|always|focus|fullscreen>`. Not supported as a
    /// rule: Kit's idle-inhibit handling is client-protocol driven only.
    IdleInhibit(IdleInhibitMode),
    /// `size <w> <h>` / legacy `sizewindow`. Supported for floating
    /// windows via `ClientEntry.float_size`; the tiled "pseudo size"
    /// meaning is not carried over.
    Size(Vec2Dim),
    /// `min_size <w> <h>` / `minsize`. Not supported: no per-client
    /// min/max size fields in Kit.
    MinSize(Vec2Dim),
    /// `max_size <w> <h>` / `maxsize`. Not supported, see `MinSize`.
    MaxSize(Vec2Dim),
    /// `move <x> <y>` / legacy `pos`. Not supported: Kit has no initial
    /// placement field (closest is the remembered free position).
    Move(Vec2Dim),
    /// `center [bool]`. Not supported: no center-on-map field.
    Center(bool),
    /// `workspace <id|name:x|special:x>`. Supported for numbered ids
    /// within the tag count (`ClientEntry.tags`); names map to Kit's
    /// special-name plumbing only partially.
    Workspace(WorkspaceRef),
    /// `monitor <name>`. Not supported: Kit is single-output today.
    Monitor(String),
    /// `tag <tag>` — raw string kept, including Hyprland's `+tag` add,
    /// `-tag` remove and `tag*` prefix-remove forms
    /// (`WindowRuleApplicator.cpp:216-224`). Not supported: Kit client
    /// tags are a workspace bitmask, not a string label set.
    Tag(String),
    /// `opacity <a> [a [a]] [override...]`. Supported:
    /// `WindowStyle.opacity` (active alpha; inactive/fullscreen alphas
    /// have no per-rule field today).
    Opacity(OpacityRule),
    /// `border_color <colors...> [angle]`. Supported into
    /// `WindowStyle.border_color`/`border_gradient*`/`border_angle`;
    /// `whole_monitor` is rejected at parse time.
    BorderColor(BorderColorRule),
    /// `rounding[!] <1-4 non-negative ints, max 100>`. Supported into
    /// `WindowStyle.border_radius` using the top-left corner; non-uniform
    /// corners are lossy.
    Rounding(RoundingRule),
    /// `border_size <px>`. Supported: `WindowStyle.border_width`.
    BorderSize(i32),
    /// `noshadow [bool]`. Supported: `WindowStyle.shadow_enabled = !value`.
    NoShadow(bool),
}

impl RuleEffect {
    /// Whether Kit already has a field that can honour this effect today.
    /// Unsupported effects still parse and resolve; the integrator applies
    /// what it can and logs the rest (see [`ResolvedEffects::unsupported`]).
    #[must_use]
    pub const fn supported(&self) -> bool {
        matches!(
            self,
            Self::Float
                | Self::Tile
                | Self::Fullscreen(_)
                | Self::Maximize(_)
                | Self::Size(_)
                | Self::NoAnim(_)
                | Self::Workspace(_)
                | Self::Opacity(_)
                | Self::BorderColor(_)
                | Self::Rounding(_)
                | Self::BorderSize(_)
                | Self::NoShadow(_)
        )
    }

    /// Hyprland effect name, for logging dropped effects.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Float => "float",
            Self::Tile => "tile",
            Self::Fullscreen(_) => "fullscreen",
            Self::Maximize(_) => "maximize",
            Self::FullscreenState(_) => "fullscreen_state",
            Self::Pin(_) => "pin",
            Self::NoAnim(_) => "no_anim",
            Self::DimAround(_) => "dim_around",
            Self::IdleInhibit(_) => "idle_inhibit",
            Self::Size(_) => "size",
            Self::MinSize(_) => "min_size",
            Self::MaxSize(_) => "max_size",
            Self::Move(_) => "move",
            Self::Center(_) => "center",
            Self::Workspace(_) => "workspace",
            Self::Monitor(_) => "monitor",
            Self::Tag(_) => "tag",
            Self::Opacity(_) => "opacity",
            Self::BorderColor(_) => "border_color",
            Self::Rounding(_) => "rounding",
            Self::BorderSize(_) => "border_size",
            Self::NoShadow(_) => "no_shadow",
        }
    }
}

/// Parses one Hyprland window-rule effect string.
///
/// Accepts `name args...` with the legacy aliases documented on
/// [`RuleEffect`]. Returns an error naming the effect and the bad token for
/// unknown names, wrong argument counts, out-of-range values, and malformed
/// numbers/colors. See the module docs for the deliberate divergences from
/// Hyprland's never-error boolean and expression parsing.
pub fn parse_effect(s: &str) -> Result<RuleEffect> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(ParseError::new("empty window rule effect"));
    }
    let mut split = trimmed.splitn(2, char::is_whitespace);
    let raw_name = split.next().unwrap_or_default();
    let rest = split.next().unwrap_or("").trim();

    let (name, bang) = match raw_name.strip_suffix('!') {
        Some(stripped) => (stripped.to_ascii_lowercase(), true),
        None => (raw_name.to_ascii_lowercase(), false),
    };
    if bang && name != "rounding" {
        return Err(ParseError::new(format!(
            "window rule effect {raw_name:?}: trailing '!' is only supported on rounding"
        )));
    }

    match name.as_str() {
        "float" => bool_arg(&name, rest).map(|on| {
            if on {
                RuleEffect::Float
            } else {
                RuleEffect::Tile
            }
        }),
        "tile" => bool_arg(&name, rest).map(|on| {
            if on {
                RuleEffect::Tile
            } else {
                RuleEffect::Float
            }
        }),
        "fullscreen" => bool_arg(&name, rest).map(RuleEffect::Fullscreen),
        "maximize" => bool_arg(&name, rest).map(RuleEffect::Maximize),
        "pin" => bool_arg(&name, rest).map(RuleEffect::Pin),
        "noanim" | "no_anim" => bool_arg(&name, rest).map(RuleEffect::NoAnim),
        "dimaround" | "dim_around" => bool_arg(&name, rest).map(RuleEffect::DimAround),
        "center" => bool_arg(&name, rest).map(RuleEffect::Center),
        "noshadow" | "no_shadow" => bool_arg(&name, rest).map(RuleEffect::NoShadow),
        "idleinhibit" | "idle_inhibit" => {
            let mode = single_token(&name, rest)?;
            parse_idle_inhibit(mode).map(RuleEffect::IdleInhibit)
        }
        "fullscreenstate" | "fullscreen_state" => {
            parse_fullscreen_state(rest).map(RuleEffect::FullscreenState)
        }
        "size" | "sizewindow" => parse_vec2(&name, rest, false).map(RuleEffect::Size),
        "minsize" | "min_size" => parse_vec2(&name, rest, false).map(RuleEffect::MinSize),
        "maxsize" | "max_size" => parse_vec2(&name, rest, false).map(RuleEffect::MaxSize),
        "move" | "pos" => parse_vec2(&name, rest, true).map(RuleEffect::Move),
        "workspace" => parse_workspace(single_token(&name, rest)?).map(RuleEffect::Workspace),
        "monitor" => single_token(&name, rest).map(|token| RuleEffect::Monitor(token.to_owned())),
        "tag" => single_token(&name, rest).map(|token| RuleEffect::Tag(token.to_owned())),
        "opacity" => parse_opacity(rest).map(RuleEffect::Opacity),
        "bordercolor" | "border_color" => parse_border_color(rest).map(RuleEffect::BorderColor),
        "rounding" => parse_rounding(rest, bang).map(RuleEffect::Rounding),
        "bordersize" | "border_size" => parse_border_size(rest),
        other => Err(ParseError::new(format!(
            "unknown window rule effect {other:?}"
        ))),
    }
}

/// Optional boolean argument: empty is true, as in Hyprland's exec-string
/// form; otherwise exactly one of the truthy/falsy tokens.
fn bool_arg(name: &str, rest: &str) -> Result<bool> {
    let mut tokens = rest.split_whitespace();
    match tokens.next() {
        None => Ok(true),
        Some(token) => {
            if tokens.next().is_some() {
                return Err(ParseError::new(format!(
                    "{name} rule takes at most one boolean argument, got {rest:?}"
                )));
            }
            match token.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => Ok(true),
                "0" | "false" | "no" | "off" => Ok(false),
                _ => Err(ParseError::new(format!(
                    "{name} rule has invalid boolean {token:?} (expected 1/0, true/false, yes/no, on/off)"
                ))),
            }
        }
    }
}

fn single_token<'a>(name: &str, rest: &'a str) -> Result<&'a str> {
    let mut tokens = rest.split_whitespace();
    match (tokens.next(), tokens.next()) {
        (Some(token), None) => Ok(token),
        (Some(_), Some(_)) => Err(ParseError::new(format!(
            "{name} rule takes exactly one argument, got {rest:?}"
        ))),
        _ => Err(ParseError::new(format!("{name} rule requires an argument"))),
    }
}

fn parse_idle_inhibit(raw: &str) -> Result<IdleInhibitMode> {
    // Hyprland: exact strings only, error otherwise (WindowRule.cpp:83-94).
    match raw {
        "none" => Ok(IdleInhibitMode::None),
        "always" => Ok(IdleInhibitMode::Always),
        "focus" => Ok(IdleInhibitMode::Focus),
        "fullscreen" => Ok(IdleInhibitMode::Fullscreen),
        other => Err(ParseError::new(format!(
            "idle_inhibit rule has unknown mode {other:?} (expected none, always, focus or fullscreen)"
        ))),
    }
}

fn parse_fullscreen_state(rest: &str) -> Result<FullscreenState> {
    // Hyprland: CVarList2 over whitespace (WindowRule.cpp:61-81).
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 2 {
        return Err(ParseError::new(format!(
            "fullscreen_state rule {rest:?} requires internal [client] integers"
        )));
    }
    let internal: i32 = tokens[0].parse().map_err(|_| {
        ParseError::new(format!(
            "fullscreen_state rule {rest:?} failed with: bad input in internal mode {:?}",
            tokens[0]
        ))
    })?;
    let client = match tokens.get(1) {
        Some(token) => Some(token.parse::<i32>().map_err(|_| {
            ParseError::new(format!(
                "fullscreen_state rule {rest:?} failed with: bad input in client mode {token:?}"
            ))
        })?),
        None => None,
    };
    Ok(FullscreenState { internal, client })
}

fn parse_vec2(name: &str, rest: &str, signed: bool) -> Result<Vec2Dim> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.len() != 2 {
        return Err(ParseError::new(format!(
            "{name} rule {rest:?} requires two whitespace-separated values (e.g. `{name} 800 600`)"
        )));
    }
    Ok(Vec2Dim {
        x: parse_dim(name, tokens[0], signed)?,
        y: parse_dim(name, tokens[1], signed)?,
    })
}

fn parse_dim(name: &str, token: &str, signed: bool) -> Result<Dim> {
    if let Some(pct) = token.strip_suffix('%') {
        let value: f32 = pct.parse().map_err(|_| {
            ParseError::new(format!("{name} rule has invalid percentage {token:?}"))
        })?;
        if !value.is_finite() || !(0.0..=100.0).contains(&value) {
            return Err(ParseError::new(format!(
                "{name} rule percentage {token:?} is out of range 0..=100"
            )));
        }
        return Ok(Dim::Percent(value));
    }
    let digits = token.strip_prefix(['-', '+']).unwrap_or(token);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        let value: i32 = token
            .parse()
            .map_err(|_| ParseError::new(format!("{name} rule value {token:?} is out of range")))?;
        if !signed && value < 0 {
            return Err(ParseError::new(format!(
                "{name} rule value {token:?} must not be negative"
            )));
        }
        return Ok(Dim::Px(value));
    }
    // Expression token, kept verbatim. Restrict to the muParser-ish
    // alphabet so obvious garbage (`800,600`, `foo;bar`) is a parse error
    // instead of a late evaluation failure.
    let valid = token
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '(')
        && token.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '.' | '+' | '-' | '*' | '/' | '(' | ')' | ',' | '%')
        });
    if valid {
        Ok(Dim::Expr(token.to_owned()))
    } else {
        Err(ParseError::new(format!(
            "{name} rule has invalid value {token:?} (integer, percentage, or expression)"
        )))
    }
}

fn parse_workspace(token: &str) -> Result<WorkspaceRef> {
    if token.starts_with('+') {
        return Err(ParseError::new(format!(
            "workspace rule {token:?}: relative workspaces (+n/-n) are not supported"
        )));
    }
    if token.starts_with('-') {
        return Err(ParseError::new(format!(
            "workspace rule {token:?}: relative/negative workspaces are not supported"
        )));
    }
    if !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()) {
        let id: i32 = token
            .parse()
            .map_err(|_| ParseError::new(format!("workspace rule {token:?} is out of range")))?;
        if id == 0 {
            return Err(ParseError::new(
                "workspace rule 0 is invalid (workspaces are 1-based)".to_owned(),
            ));
        }
        return Ok(WorkspaceRef::Id(id));
    }
    if let Some(name) = token.strip_prefix("name:") {
        if name.is_empty() {
            return Err(ParseError::new(
                "workspace name: requires a name".to_owned(),
            ));
        }
        return Ok(WorkspaceRef::Name(name.to_owned()));
    }
    if token == "special" {
        return Ok(WorkspaceRef::Special(String::new()));
    }
    if let Some(name) = token.strip_prefix("special:") {
        return Ok(WorkspaceRef::Special(name.to_owned()));
    }
    if token == "empty" {
        return Err(ParseError::new(
            "workspace rule \"empty\" is not supported".to_owned(),
        ));
    }
    Ok(WorkspaceRef::Name(token.to_owned()))
}

fn parse_opacity(rest: &str) -> Result<OpacityRule> {
    // Modeled on parseOpacityRule (WindowRule.cpp:96-139): number tokens
    // fill active/inactive/fullscreen in order, `override` flags the most
    // recent value. Divergence: Hyprland's raw-string parser flags the
    // *next* alpha after a number (its index is incremented before the
    // override check), which reads as an off-by-one; here `override`
    // applies to the value it follows, e.g. `opacity 0.8 override`.
    let mut alphas = [0.0f32; 3];
    let mut overridden = [false; 3];
    let mut count = 0usize;
    for token in rest.split_whitespace() {
        if token == "override" {
            if count == 0 {
                return Err(ParseError::new(format!(
                    "opacity rule {rest:?} has `override` before any alpha value"
                )));
            }
            overridden[count - 1] = true;
            continue;
        }
        let value: f32 = token.parse().map_err(|_| {
            ParseError::new(format!(
                "opacity rule {rest:?} failed with: bad input {token:?}"
            ))
        })?;
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return Err(ParseError::new(format!(
                "opacity rule {rest:?} alpha {token:?} is out of range 0..=1"
            )));
        }
        if count >= 3 {
            return Err(ParseError::new(format!(
                "opacity rule {rest:?} failed with: more than 3 alpha values"
            )));
        }
        alphas[count] = value;
        count += 1;
    }
    if count == 0 {
        return Err(ParseError::new(
            "opacity rule requires at least one alpha value".to_owned(),
        ));
    }
    if count == 1 {
        alphas[1] = alphas[0];
        alphas[2] = alphas[0];
        overridden[1] = overridden[0];
        overridden[2] = overridden[0];
    }
    Ok(OpacityRule {
        active: alphas[0],
        inactive: alphas[1],
        fullscreen: alphas[2],
        overridden,
    })
}

fn parse_border_color(rest: &str) -> Result<BorderColorRule> {
    // Modeled on parseBorderColorRule (WindowRule.cpp:141-210), minus
    // `whole_monitor`. Two bare colors mean active+inactive (line 148);
    // otherwise colors before a `<n>deg` token are active, after it
    // inactive. Colors must not contain spaces (`rgb(1,2,3)`, not
    // `rgb(1, 2, 3)`) because tokenisation is whitespace-based, as in
    // Hyprland's VarList.
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() {
        return Err(ParseError::new(
            "border_color rule requires at least one color".to_owned(),
        ));
    }
    let mut rule = BorderColorRule::default();
    if tokens.len() == 2
        && !tokens.iter().any(|t| t.contains("deg"))
        && tokens.iter().all(|t| *t != "whole_monitor")
    {
        rule.active = vec![parse_color(rest, tokens[0])?];
        rule.inactive = vec![parse_color(rest, tokens[1])?];
        return Ok(rule);
    }
    let mut active = true;
    for token in &tokens {
        if *token == "whole_monitor" {
            return Err(ParseError::new(format!(
                "border_color rule {rest:?}: `whole_monitor` is not supported in Kit"
            )));
        }
        if let Some(angle) = token.strip_suffix("deg") {
            let degrees: i32 = angle.parse().map_err(|_| {
                ParseError::new(format!(
                    "border_color rule {rest:?} has invalid angle {token:?}: bad input"
                ))
            })?;
            if active {
                rule.active_angle_deg = Some(degrees);
                active = false;
            } else {
                rule.inactive_angle_deg = Some(degrees);
            }
            continue;
        }
        let color = parse_color(rest, token)?;
        let stops = if active {
            &mut rule.active
        } else {
            &mut rule.inactive
        };
        stops.push(color);
        if stops.len() > 10 {
            return Err(ParseError::new(format!(
                "border_color rule {rest:?} has more than 10 colors in one gradient"
            )));
        }
    }
    if rule.active.is_empty() && rule.inactive.is_empty() {
        return Err(ParseError::new(format!(
            "border_color rule {rest:?} has no colors"
        )));
    }
    Ok(rule)
}

/// Parses one Hyprland color token to straight RGB, following
/// `ParserUtils::parseColor` (`config/shared/parserUtils/ParserUtils.cpp:23-132`):
/// `#rgb`, `#rrggbb`, `#rrggbbaa`, `0xAARRGGBB`/`0xRRGGBB`, `rgb(...)` /
/// `rgba(...)` (alpha ignored, matching Kit's serde color convention), and
/// bare decimal numbers (low 24 bits as RRGGBB). Named colors do not exist
/// in Hyprland and are rejected.
fn parse_color(raw: &str, token: &str) -> Result<[f32; 3]> {
    fn byte(hex: &str) -> Result<u32> {
        u32::from_str_radix(hex, 16)
            .map_err(|_| ParseError::new(format!("invalid hex {hex:?} in color")))
    }
    fn rgb(r: u32, g: u32, b: u32) -> [f32; 3] {
        [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]
    }
    let err = || {
        ParseError::new(format!(
            "border_color rule {raw:?} has invalid color {token:?}"
        ))
    };
    if let Some(hex) = token.strip_prefix('#') {
        return match hex.len() {
            3 => Ok(rgb(
                byte(&hex[0..1]).map_err(|_| err())? * 17,
                byte(&hex[1..2]).map_err(|_| err())? * 17,
                byte(&hex[2..3]).map_err(|_| err())? * 17,
            )),
            6 => Ok(rgb(
                byte(&hex[0..2]).map_err(|_| err())?,
                byte(&hex[2..4]).map_err(|_| err())?,
                byte(&hex[4..6]).map_err(|_| err())?,
            )),
            8 => Ok(rgb(
                byte(&hex[0..2]).map_err(|_| err())?,
                byte(&hex[2..4]).map_err(|_| err())?,
                byte(&hex[4..6]).map_err(|_| err())?,
            )),
            _ => Err(err()),
        };
    }
    if let Some(hex) = token.strip_prefix("0x") {
        return match hex.len() {
            8 => Ok(rgb(
                byte(&hex[2..4]).map_err(|_| err())?,
                byte(&hex[4..6]).map_err(|_| err())?,
                byte(&hex[6..8]).map_err(|_| err())?,
            )),
            6 => Ok(rgb(
                byte(&hex[0..2]).map_err(|_| err())?,
                byte(&hex[2..4]).map_err(|_| err())?,
                byte(&hex[4..6]).map_err(|_| err())?,
            )),
            _ => Err(err()),
        };
    }
    for (prefix, parts) in [("rgba(", 4usize), ("rgb(", 3usize)] {
        if let Some(inner) = token.strip_prefix(prefix).and_then(|t| t.strip_suffix(')')) {
            let values: Vec<&str> = inner.split(',').map(str::trim).collect();
            if values.len() != parts {
                return Err(err());
            }
            let mut channels = [0u32; 3];
            for (slot, value) in channels.iter_mut().zip(&values) {
                *slot = value.parse().map_err(|_| err())?;
            }
            if parts == 4 {
                let alpha: f32 = values[3].parse().map_err(|_| err())?;
                if !alpha.is_finite() {
                    return Err(err());
                }
            }
            return Ok(rgb(channels[0], channels[1], channels[2]));
        }
    }
    if token.bytes().all(|b| b.is_ascii_digit()) && !token.is_empty() {
        let value: u32 = token.parse().map_err(|_| err())?;
        return Ok(rgb((value >> 16) & 0xFF, (value >> 8) & 0xFF, value & 0xFF));
    }
    Err(err())
}

fn parse_rounding(rest: &str, force: bool) -> Result<RoundingRule> {
    // Modeled on Rounding::parse (Rounding.cpp:23-49) with the config-value
    // cap of 100 (Rounding.hpp:14, WindowRuleEffectContainer.cpp:138).
    // A leading '+' is stripped per component (Rounding.cpp:13-21).
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 4 {
        return Err(ParseError::new(format!(
            "rounding rule {rest:?} requires one to four integers"
        )));
    }
    let mut values = [0i32; 4];
    for (slot, token) in values.iter_mut().zip(&tokens) {
        let stripped = if token.starts_with('+') && !token.starts_with("+-") {
            &token[1..]
        } else {
            token
        };
        let value: i32 = stripped.parse().map_err(|_| {
            ParseError::new(format!(
                "rounding rule {rest:?} has invalid integer {token:?}"
            ))
        })?;
        if value < 0 {
            return Err(ParseError::new(format!(
                "rounding rule {rest:?} must be non-negative, got {token:?}"
            )));
        }
        if value > 100 {
            return Err(ParseError::new(format!(
                "rounding rule {rest:?} must be at most 100, got {token:?}"
            )));
        }
        *slot = value;
    }
    let corners = match tokens.len() {
        1 => [values[0]; 4],
        2 => [values[0], values[1], values[0], values[1]],
        3 => [values[0], values[1], values[2], values[1]],
        _ => values,
    };
    Ok(RoundingRule { corners, force })
}

fn parse_border_size(rest: &str) -> Result<RuleEffect> {
    let token = single_token("border_size", rest)?;
    let value: i32 = token.parse().map_err(|_| {
        ParseError::new(format!(
            "border_size rule {rest:?} has invalid integer {token:?}"
        ))
    })?;
    if value < 0 {
        return Err(ParseError::new(format!(
            "border_size rule {rest:?} must not be negative"
        )));
    }
    Ok(RuleEffect::BorderSize(value))
}

#[derive(Clone, Debug, PartialEq)]
enum PatternToken {
    Lit(char),
    AnyOne,
    AnySeq,
}

/// A compiled full-match glob pattern (see the module docs for the
/// language). Built by [`Pattern::new`], which rejects RE2 constructs the
/// glob cannot express.
#[derive(Clone, Debug, PartialEq)]
pub struct Pattern {
    /// Original pattern text, including any `negative:` prefix.
    source: String,
    negative: bool,
    tokens: Vec<PatternToken>,
}

impl Pattern {
    /// Compiles a pattern. `negative:` inverts the match, as in Hyprland's
    /// `CRegexMatchEngine` (`RegexMatchEngine.cpp:6-17`).
    pub fn new(pattern: &str) -> Result<Self> {
        let (negative, body) = match pattern.strip_prefix("negative:") {
            Some(rest) => (true, rest),
            None => (false, pattern),
        };
        let chars: Vec<char> = body.chars().collect();
        let mut tokens = Vec::new();
        let mut i = 0usize;
        // Leading ^ / trailing $ are no-ops under full-match semantics.
        if chars.first() == Some(&'^') {
            i = 1;
        }
        while i < chars.len() {
            let c = chars[i];
            match c {
                '*' => tokens.push(PatternToken::AnySeq),
                '?' => tokens.push(PatternToken::AnyOne),
                '.' if chars.get(i + 1) == Some(&'*') => {
                    tokens.push(PatternToken::AnySeq);
                    i += 1;
                }
                '.' => tokens.push(PatternToken::AnyOne),
                '\\' => {
                    i += 1;
                    let escaped = chars.get(i).ok_or_else(|| {
                        ParseError::new(format!("pattern {pattern:?} ends with a dangling escape"))
                    })?;
                    tokens.push(PatternToken::Lit(*escaped));
                }
                '$' if i == chars.len() - 1 => {}
                '[' | ']' | '(' | ')' | '|' | '+' | '{' | '}' | '^' | '$' => {
                    return Err(ParseError::new(format!(
                        "pattern {pattern:?}: regex construct {c:?} is not supported by the glob matcher (use *, ? and literals)"
                    )));
                }
                _ => tokens.push(PatternToken::Lit(c)),
            }
            i += 1;
        }
        Ok(Self {
            source: pattern.to_owned(),
            negative,
            tokens,
        })
    }

    /// The original pattern text.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Whether this pattern was `negative:`-prefixed.
    #[must_use]
    pub const fn is_negative(&self) -> bool {
        self.negative
    }

    /// Full-string match, inverted for `negative:` patterns. Iterative
    /// star-backtracking over tokens (same shape as `expression::glob_match`).
    #[must_use]
    pub fn matches(&self, text: &str) -> bool {
        let text: Vec<char> = text.chars().collect();
        let (mut p, mut t) = (0usize, 0usize);
        let (mut star, mut mark) = (None::<usize>, 0usize);
        while t < text.len() {
            if p < self.tokens.len()
                && (matches!(self.tokens[p], PatternToken::AnyOne)
                    || self.tokens[p] == PatternToken::Lit(text[t]))
            {
                p += 1;
                t += 1;
            } else if p < self.tokens.len() && self.tokens[p] == PatternToken::AnySeq {
                star = Some(p);
                p += 1;
                mark = t;
            } else if let Some(star_position) = star {
                p = star_position + 1;
                mark += 1;
                t = mark;
            } else {
                return self.negative;
            }
        }
        while p < self.tokens.len() && self.tokens[p] == PatternToken::AnySeq {
            p += 1;
        }
        (p == self.tokens.len()) != self.negative
    }
}

/// Class + title matcher. Both present means both must match (AND), like
/// Hyprland's per-property match engines returning false on the first miss
/// (`WindowRule.cpp:392-493`). Absent fields match everything.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RuleMatcher {
    /// App id / class pattern, if specified.
    pub class: Option<Pattern>,
    /// Title pattern, if specified.
    pub title: Option<Pattern>,
}

impl RuleMatcher {
    /// Builds a matcher from optional class/title patterns.
    pub fn new(class: Option<&str>, title: Option<&str>) -> Result<Self> {
        Ok(Self {
            class: class.map(Pattern::new).transpose()?,
            title: title.map(Pattern::new).transpose()?,
        })
    }

    /// Whether both specified patterns match.
    #[must_use]
    pub fn matches(&self, class: &str, title: &str) -> bool {
        self.class.as_ref().is_none_or(|p| p.matches(class))
            && self.title.as_ref().is_none_or(|p| p.matches(title))
    }
}

/// One window rule: a matcher plus effects applied in order when it hits.
///
/// `enabled = false` rules are skipped by [`apply_rules`]. Hyprland's named
/// Lua rules replace a previous rule of the same name
/// (`LuaBindingsConfigRules.cpp:1138-1147`); replacement policy belongs to
/// the config layer, not this type.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowRule {
    /// Optional rule name for config replacement/logging.
    pub name: Option<String>,
    /// Disabled rules never match.
    pub enabled: bool,
    /// Class/title matcher.
    pub matcher: RuleMatcher,
    /// Effects in application order.
    pub effects: Vec<RuleEffect>,
}

impl WindowRule {
    /// Creates an enabled rule with the given matcher and effects.
    #[must_use]
    pub fn new(matcher: RuleMatcher, effects: Vec<RuleEffect>) -> Self {
        Self {
            name: None,
            enabled: true,
            matcher,
            effects,
        }
    }
}

impl Default for WindowRule {
    fn default() -> Self {
        Self {
            name: None,
            enabled: true,
            matcher: RuleMatcher::default(),
            effects: Vec::new(),
        }
    }
}

/// Collects the effects of every matching rule, in rule order.
///
/// This is Hyprland's accumulation semantics: `readStaticRules` applies
/// *all* matching rules in registration order, each overwriting the same
/// fields (`WindowRuleApplicator.cpp:567-584`). It is deliberately unlike
/// Kit's current first-match-wins `Settings::rule_for`.
#[must_use]
pub fn apply_rules(rules: &[WindowRule], class: &str, title: &str) -> Vec<RuleEffect> {
    let mut effects = Vec::new();
    for rule in rules {
        if rule.enabled && rule.matcher.matches(class, title) {
            effects.extend(rule.effects.iter().cloned());
        }
    }
    effects
}

/// Effects after last-wins resolution by kind. Every field is `None` when
/// no matching rule set it. `tags` is the exception: tag effects
/// accumulate in order (Hyprland pushes each dynamic tag,
/// `WindowRuleApplicator.cpp:216-225`), they do not overwrite.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedEffects {
    /// Floating state: `Float` sets true, `Tile` false; later wins.
    pub floating: Option<bool>,
    /// Fullscreen state.
    pub fullscreen: Option<bool>,
    /// Maximized state.
    pub maximize: Option<bool>,
    /// Fullscreen mode pair, independent of the booleans above.
    pub fullscreen_state: Option<FullscreenState>,
    /// Pin state.
    pub pin: Option<bool>,
    /// No-animation state.
    pub no_anim: Option<bool>,
    /// Dim-around state.
    pub dim_around: Option<bool>,
    /// Idle-inhibit mode.
    pub idle_inhibit: Option<IdleInhibitMode>,
    /// Requested size.
    pub size: Option<Vec2Dim>,
    /// Minimum size.
    pub min_size: Option<Vec2Dim>,
    /// Maximum size.
    pub max_size: Option<Vec2Dim>,
    /// Requested position.
    pub position: Option<Vec2Dim>,
    /// Center-on-map state.
    pub center: Option<bool>,
    /// Workspace destination.
    pub workspace: Option<WorkspaceRef>,
    /// Monitor destination.
    pub monitor: Option<String>,
    /// Accumulated tag strings, raw (including any `+`/`-`/`*` forms).
    pub tags: Vec<String>,
    /// Opacity alphas.
    pub opacity: Option<OpacityRule>,
    /// Border colors/gradient.
    pub border_color: Option<BorderColorRule>,
    /// Corner rounding.
    pub rounding: Option<RoundingRule>,
    /// Border width.
    pub border_size: Option<i32>,
    /// Shadow visibility (`NoShadow(v)` resolves to `!v`).
    pub shadow_enabled: Option<bool>,
    /// Effects Kit cannot honour yet, in order, for logging.
    pub unsupported: Vec<RuleEffect>,
}

/// Resolves an ordered effect list last-wins per kind. `Float` and `Tile`
/// are one kind; `Fullscreen`, `Maximize` and `FullscreenState` are three
/// kinds (separate static fields in Hyprland). Tag effects accumulate.
#[must_use]
pub fn resolve(effects: &[RuleEffect]) -> ResolvedEffects {
    let mut resolved = ResolvedEffects::default();
    for effect in effects {
        if !effect.supported() {
            resolved.unsupported.push(effect.clone());
        }
        match effect {
            RuleEffect::Float => resolved.floating = Some(true),
            RuleEffect::Tile => resolved.floating = Some(false),
            RuleEffect::Fullscreen(on) => resolved.fullscreen = Some(*on),
            RuleEffect::Maximize(on) => resolved.maximize = Some(*on),
            RuleEffect::FullscreenState(state) => resolved.fullscreen_state = Some(*state),
            RuleEffect::Pin(on) => resolved.pin = Some(*on),
            RuleEffect::NoAnim(on) => resolved.no_anim = Some(*on),
            RuleEffect::DimAround(on) => resolved.dim_around = Some(*on),
            RuleEffect::IdleInhibit(mode) => resolved.idle_inhibit = Some(*mode),
            RuleEffect::Size(size) => resolved.size = Some(size.clone()),
            RuleEffect::MinSize(size) => resolved.min_size = Some(size.clone()),
            RuleEffect::MaxSize(size) => resolved.max_size = Some(size.clone()),
            RuleEffect::Move(position) => resolved.position = Some(position.clone()),
            RuleEffect::Center(on) => resolved.center = Some(*on),
            RuleEffect::Workspace(workspace) => resolved.workspace = Some(workspace.clone()),
            RuleEffect::Monitor(monitor) => resolved.monitor = Some(monitor.clone()),
            RuleEffect::Tag(tag) => resolved.tags.push(tag.clone()),
            RuleEffect::Opacity(opacity) => resolved.opacity = Some(*opacity),
            RuleEffect::BorderColor(color) => resolved.border_color = Some(color.clone()),
            RuleEffect::Rounding(rounding) => resolved.rounding = Some(*rounding),
            RuleEffect::BorderSize(px) => resolved.border_size = Some(*px),
            RuleEffect::NoShadow(on) => resolved.shadow_enabled = Some(!on),
        }
    }
    resolved
}

impl ResolvedEffects {
    /// Mirrors `settings::WindowStyle` field-for-field for the fields a
    /// rule can reach today: floating, border width/radius/color/gradient/
    /// angle, shadow visibility, and opacity. Everything else stays
    /// `None` (untouched), exactly like a merged `WindowStyle`.
    ///
    /// Lossy corners, documented: the inactive border color has no solid
    /// field in `WindowStyle`, so it maps to `border_gradient_unfocused`;
    /// a multi-stop active gradient maps to `border_gradient` instead of
    /// `border_color`; non-uniform rounding maps the top-left corner.
    #[must_use]
    pub fn window_style(&self) -> crate::settings::WindowStyle {
        let mut style = crate::settings::WindowStyle::default();
        style.floating = self.floating;
        style.border_width = self.border_size;
        style.shadow_enabled = self.shadow_enabled;
        style.opacity = self.opacity.map(|opacity| opacity.active);
        if let Some(rounding) = &self.rounding {
            style.border_radius = Some(rounding.corners[0]);
        }
        if let Some(color) = &self.border_color {
            if color.active.len() == 1 {
                style.border_color = Some(color.active[0]);
            } else if !color.active.is_empty() {
                style.border_gradient = Some(color.active.clone());
            }
            if !color.inactive.is_empty() {
                style.border_gradient_unfocused = Some(color.inactive.clone());
            }
            style.border_angle = color.active_angle_deg.map(|deg| deg as f32);
        }
        style
    }
}

/// Pure Hyprland layout semantics: dwindle split decisions and master
/// placement over integer rectangles.
///
/// These are ports to wire into `kit-layout` later (exact mapping in
/// `docs/rules-layouts.md`); they intentionally mirror Hyprland's
/// node-insertion behaviour rather than kit-layout's stateless rebuild:
///
/// * Dwindle (`layout/algorithm/tiled/dwindle/DwindleAlgorithm.cpp`): each
///   new window splits the *newest* window's box; the split axis comes
///   from `box.h * split_width_multiplier > box.w` (line 36, 149-150)
///   unless `preserve_split` keeps the node's previous axis or
///   `smart_split` picks the axis — and which side the new window lands
///   on — from the cursor position (lines 182-212). The per-node split
///   ratio is Hyprland's `default_split_ratio` in `0.1..=1.9` where the
///   first child gets `length / 2 * ratio` (lines 47, 52), i.e. exactly
///   twice a `0.05..=0.95` fraction.
/// * Master (`layout/algorithm/tiled/master/MasterAlgorithm.cpp`): the
///   master side gets `mfact` of the work area (clamped `0.05..=0.95` on
///   resize, lines 370, 805). With `new_status = master` the new window
///   becomes master and the old master is demoted *in place* (lines
///   236-246) — stack order is otherwise unchanged.
/// * Scrolling focus-neighbour behaviour is out of scope here; see the
///   doc comment in `docs/rules-layouts.md`.
pub mod layout_semantics {
    /// An integer rectangle. `w`/`h` are expected non-negative; functions
    /// here clamp them when splitting.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct IRect {
        /// Left edge.
        pub x: i32,
        /// Top edge.
        pub y: i32,
        /// Width.
        pub w: i32,
        /// Height.
        pub h: i32,
    }

    impl IRect {
        /// Creates a rectangle.
        #[must_use]
        pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
            Self { x, y, w, h }
        }

        /// Right edge.
        #[must_use]
        pub const fn right(&self) -> i32 {
            self.x.saturating_add(self.w)
        }

        /// Bottom edge.
        #[must_use]
        pub const fn bottom(&self) -> i32 {
            self.y.saturating_add(self.h)
        }

        /// Area in pixels (0 for negative extents).
        #[must_use]
        pub fn area(&self) -> i64 {
            i64::from(self.w.max(0)) * i64::from(self.h.max(0))
        }

        /// Whether the interiors overlap (touching edges do not count).
        #[must_use]
        pub const fn overlaps(&self, other: &Self) -> bool {
            self.x < other.right()
                && other.x < self.right()
                && self.y < other.bottom()
                && other.y < self.bottom()
        }
    }

    /// Outer/inner gaps, mirroring `kit_layout::Gaps` but integer.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct LayoutGaps {
        /// Horizontal outer gap.
        pub outer_x: i32,
        /// Vertical outer gap.
        pub outer_y: i32,
        /// Horizontal inner gap (between side-by-side tiles).
        pub inner_x: i32,
        /// Vertical inner gap (between stacked tiles).
        pub inner_y: i32,
    }

    impl LayoutGaps {
        /// The area after outer gaps, each capped at half the axis so a
        /// huge gap collapses the area instead of inverting it (same rule
        /// as `kit_layout::util::tiled_area`).
        #[must_use]
        pub fn apply_outer(&self, area: IRect) -> IRect {
            let ox = self.outer_x.max(0).min(area.w.max(0) / 2);
            let oy = self.outer_y.max(0).min(area.h.max(0) / 2);
            IRect {
                x: area.x.saturating_add(ox),
                y: area.y.saturating_add(oy),
                w: (area.w.max(0) - 2 * ox).max(0),
                h: (area.h.max(0) - 2 * oy).max(0),
            }
        }
    }

    /// Which way one dwindle box splits. `SideBySide` is Hyprland
    /// `splitTop = false` (children left/right); `TopBottom` is
    /// `splitTop = true`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SplitAxis {
        /// Children placed left and right.
        SideBySide,
        /// Children placed top and bottom.
        TopBottom,
    }

    /// Hyprland dwindle options (`dwindle:` config group).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct DwindleOptions {
        /// Per-node split ratio in Hyprland units `0.1..=1.9` (default
        /// 1.0 = halves). The first child gets `length / 2 * ratio`.
        pub split_ratio: f32,
        /// Aspect multiplier for auto splits (default 1.0, Hyprland range
        /// `0.1..=3.0`): split top/bottom when `h * multiplier > w`.
        pub split_width_multiplier: f32,
        /// Keep a node's previous split axis regardless of its new aspect
        /// (`dwindle:preserve_split`).
        pub preserve_split: bool,
        /// Choose axis and side from the cursor position
        /// (`dwindle:smart_split`); needs per-split cursors, see
        /// [`dwindle_rects_with_axes`].
        pub smart_split: bool,
        /// Forced axis for every split (`dwindle:force_split` man-machine
        /// forms), if set.
        pub force_axis: Option<SplitAxis>,
    }

    impl Default for DwindleOptions {
        fn default() -> Self {
            Self {
                split_ratio: 1.0,
                split_width_multiplier: 1.0,
                preserve_split: false,
                smart_split: false,
                force_axis: None,
            }
        }
    }

    /// The split ratio as a `0.05..=0.95` fraction — the form kit-layout's
    /// `LayoutOptions::dwindle_split_ratio` uses.
    #[must_use]
    pub fn dwindle_fraction(opts: &DwindleOptions) -> f32 {
        let ratio = if opts.split_ratio.is_finite() {
            opts.split_ratio.clamp(0.1, 1.9)
        } else {
            1.0
        };
        ratio / 2.0
    }

    /// Picks the split axis for one box: forced axis first, then the
    /// preserved previous axis, then the aspect rule
    /// `h * split_width_multiplier > w` selects top/bottom
    /// (`DwindleAlgorithm.cpp:36,149-150`). Note the strict `>`: a square
    /// box at multiplier 1 splits side-by-side.
    #[must_use]
    pub fn dwindle_axis(
        area: IRect,
        opts: &DwindleOptions,
        previous: Option<SplitAxis>,
    ) -> SplitAxis {
        if let Some(axis) = opts.force_axis {
            return axis;
        }
        if opts.preserve_split {
            if let Some(axis) = previous {
                return axis;
            }
        }
        let multiplier = if opts.split_width_multiplier.is_finite() {
            f64::from(opts.split_width_multiplier.clamp(0.1, 3.0))
        } else {
            1.0
        };
        if f64::from(area.h.max(0)) * multiplier > f64::from(area.w.max(0)) {
            SplitAxis::TopBottom
        } else {
            SplitAxis::SideBySide
        }
    }

    /// Hyprland `smart_split` decision for a box and an absolute cursor
    /// point (`DwindleAlgorithm.cpp:182-212`): the cursor's offset from the
    /// box centre, compared against the box proportions, picks both the
    /// axis and whether the *new* window becomes the first child.
    ///
    /// Returns `(axis, new_window_is_first)`. A cursor exactly on the
    /// centre falls back to the aspect rule with the existing window first.
    #[must_use]
    pub fn smart_split(area: IRect, cursor: (i32, i32)) -> (SplitAxis, bool) {
        let w = area.w.max(0);
        let h = area.h.max(0);
        let dx = i64::from(cursor.0) - i64::from(area.x) - i64::from(w) / 2;
        let dy = i64::from(cursor.1) - i64::from(area.y) - i64::from(h) / 2;
        if dx == 0 && dy == 0 {
            let axis = if h > w {
                SplitAxis::TopBottom
            } else {
                SplitAxis::SideBySide
            };
            return (axis, false);
        }
        // |slope| < h/w means the cursor is mostly left/right of centre.
        // dx == 0 gives an infinite slope, i.e. the vertical branch.
        let horizontal = if dx == 0 {
            false
        } else {
            let slope = dy.abs() as f64 / dx.abs() as f64;
            let proportions = if w == 0 {
                f64::INFINITY
            } else {
                h as f64 / w as f64
            };
            slope < proportions
        };
        if horizontal {
            (SplitAxis::SideBySide, dx < 0)
        } else {
            (SplitAxis::TopBottom, dy < 0)
        }
    }

    /// Splits `len` into `(first, gap_used, second)` at `fraction`
    /// (0..=1) of the gap-reduced length. The whole inner gap sits between
    /// the children — kit-layout's model (`util::split_pair`), which
    /// differs from Hyprland's gap handling (gaps are applied by the Space
    /// around the work area, nodes fill it exactly) by at most half a gap.
    fn split_len(len: i32, gap: i32, fraction: f64) -> (i32, i32, i32) {
        let len = len.max(0);
        let gap_used = gap.max(0).min(len);
        let usable = len - gap_used;
        let fraction = if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let first = (f64::from(usable) * fraction).round() as i32;
        let first = first.clamp(0, usable);
        (first, gap_used, usable - first)
    }

    fn split_region(
        area: IRect,
        axis: SplitAxis,
        fraction: f64,
        gaps: &LayoutGaps,
    ) -> (IRect, IRect) {
        match axis {
            SplitAxis::SideBySide => {
                let (first, gap, second) = split_len(area.w, gaps.inner_x, fraction);
                (
                    IRect::new(area.x, area.y, first, area.h),
                    IRect::new(area.x.saturating_add(first + gap), area.y, second, area.h),
                )
            }
            SplitAxis::TopBottom => {
                let (first, gap, second) = split_len(area.h, gaps.inner_y, fraction);
                (
                    IRect::new(area.x, area.y, area.w, first),
                    IRect::new(area.x, area.y.saturating_add(first + gap), area.w, second),
                )
            }
        }
    }

    /// Dwindle rectangles in input order, plus the split axis chosen at
    /// each step (for `preserve_split` history on the next call).
    ///
    /// `cursors[i]` is the absolute cursor used for split `i` (the split
    /// that opens window `i + 1`) when `opts.smart_split`; missing entries
    /// fall back to [`dwindle_axis`]. `previous[i]` is the axis split `i`
    /// used last time, honoured only with `preserve_split`. Note that
    /// Hyprland's tree keeps node identity across closes, so its preserved
    /// axes survive removals; this list-order port renumbers steps, which
    /// the integrator must accept or replace with a persistent tree.
    #[must_use]
    pub fn dwindle_rects_with_axes(
        area: IRect,
        count: usize,
        opts: &DwindleOptions,
        gaps: &LayoutGaps,
        cursors: &[(i32, i32)],
        previous: &[SplitAxis],
    ) -> (Vec<IRect>, Vec<SplitAxis>) {
        let area = gaps.apply_outer(area);
        if count == 0 {
            return (Vec::new(), Vec::new());
        }
        let mut rects = vec![area; count];
        let mut axes = Vec::with_capacity(count - 1);
        let fraction = f64::from(dwindle_fraction(opts));
        for new_index in 1..count {
            let existing = new_index - 1;
            let region = rects[existing];
            let (chosen_axis, new_first) = if opts.smart_split {
                cursors
                    .get(existing)
                    .map(|&cursor| smart_split(region, cursor))
                    .unwrap_or_else(|| {
                        (
                            dwindle_axis(region, opts, previous.get(existing).copied()),
                            false,
                        )
                    })
            } else {
                (
                    dwindle_axis(region, opts, previous.get(existing).copied()),
                    false,
                )
            };
            let (first, second) = split_region(region, chosen_axis, fraction, gaps);
            if new_first {
                rects[new_index] = first;
                rects[existing] = second;
            } else {
                rects[existing] = first;
                rects[new_index] = second;
            }
            axes.push(chosen_axis);
        }
        (rects, axes)
    }

    /// Dwindle rectangles in input (arrival) order. See
    /// [`dwindle_rects_with_axes`].
    #[must_use]
    pub fn dwindle_rects(
        area: IRect,
        count: usize,
        opts: &DwindleOptions,
        gaps: &LayoutGaps,
        cursors: &[(i32, i32)],
    ) -> Vec<IRect> {
        dwindle_rects_with_axes(area, count, opts, gaps, cursors, &[]).0
    }

    /// Hyprland master options (`master:` config group).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct MasterOptions {
        /// Fraction of the main axis given to the master side, clamped to
        /// `0.05..=0.95` (Hyprland's resize clamp,
        /// `MasterAlgorithm.cpp:370,805`; the raw config value allows
        /// `0..=1`, `ConfigValues.cpp:813`). Kit clamps `0.1..=0.9` today.
        pub mfact: f32,
        /// Number of master slots. Hyprland normally keeps one master
        /// (`addmaster` can add more); 0 puts every window in the stack.
        pub master_count: usize,
        /// New windows become master (`new_status = master`), demoting the
        /// old master in place. Hyprland's default is `slave` (false).
        pub new_is_master: bool,
        /// Masters in a row on top (`orientation = top/bottom`) instead of
        /// a column on the left.
        pub vertical: bool,
    }

    impl Default for MasterOptions {
        fn default() -> Self {
            Self {
                mfact: 0.55,
                master_count: 1,
                new_is_master: false,
                vertical: false,
            }
        }
    }

    /// Tiling order for `count` windows given in arrival order (oldest
    /// first). With `new_is_master`, the newest window leads and the rest
    /// keep arrival order — the old master is demoted in place, not moved
    /// to the end of the stack (`MasterAlgorithm.cpp:236-246`). Contrast
    /// kit-layout, which reverses the whole list.
    #[must_use]
    pub fn master_order(count: usize, new_is_master: bool) -> Vec<usize> {
        let mut order: Vec<usize> = (0..count).collect();
        if new_is_master && count > 1 {
            order.rotate_right(1);
        }
        order
    }

    /// Evenly slices the cross axis `count` ways with `gap` between
    /// slices; remainder pixels go to the earliest slices so the slices
    /// plus gaps cover `total` exactly.
    fn linear_slices(total: i32, count: usize, gap: i32) -> Vec<(i32, i32)> {
        if count == 0 {
            return Vec::new();
        }
        let total = total.max(0);
        if count == 1 {
            return vec![(0, total)];
        }
        let gap_used = gap.max(0).min(total / (count as i32 - 1));
        let usable = (total - gap_used * (count as i32 - 1)).max(0);
        let base = usable / count as i32;
        let remainder = usable % count as i32;
        let mut slices = Vec::with_capacity(count);
        let mut offset = 0;
        for index in 0..count {
            let len = base + if (index as i32) < remainder { 1 } else { 0 };
            slices.push((offset, len));
            offset += len;
            if index + 1 < count {
                offset += gap_used;
            }
        }
        slices
    }

    /// Master-layout rectangles in *arrival* order (oldest first), applying
    /// [`master_order`] internally. The first `master_count` windows in
    /// tiling order are masters; the rest stack. A single window — or all
    /// windows being masters — fills the gapped area.
    #[must_use]
    pub fn master_rects(
        area: IRect,
        count: usize,
        opts: &MasterOptions,
        gaps: &LayoutGaps,
    ) -> Vec<IRect> {
        if count == 0 {
            return Vec::new();
        }
        let area = gaps.apply_outer(area);
        let mfact = if opts.mfact.is_finite() {
            f64::from(opts.mfact.clamp(0.05, 0.95))
        } else {
            0.55
        };
        let order = master_order(count, opts.new_is_master);
        let masters = opts.master_count.min(count);
        let mut tiling = vec![IRect::default(); count];

        let fill = |rects: &mut [IRect], positions: std::ops::Range<usize>, region: IRect| {
            let n = positions.len();
            if n == 0 {
                return;
            }
            if opts.vertical {
                let slices = linear_slices(region.w, n, gaps.inner_x);
                for (pos, (offset, len)) in positions.zip(slices) {
                    rects[pos] =
                        IRect::new(region.x.saturating_add(offset), region.y, len, region.h);
                }
            } else {
                let slices = linear_slices(region.h, n, gaps.inner_y);
                for (pos, (offset, len)) in positions.zip(slices) {
                    rects[pos] =
                        IRect::new(region.x, region.y.saturating_add(offset), region.w, len);
                }
            }
        };

        if masters == 0 {
            fill(&mut tiling, 0..count, area);
        } else if masters == count {
            fill(&mut tiling, 0..count, area);
        } else if opts.vertical {
            let (master_len, gap, stack_len) = split_len(area.h, gaps.inner_y, mfact);
            let master_region = IRect::new(area.x, area.y, area.w, master_len);
            let stack_region = IRect::new(
                area.x,
                area.y.saturating_add(master_len + gap),
                area.w,
                stack_len,
            );
            fill(&mut tiling, 0..masters, master_region);
            fill(&mut tiling, masters..count, stack_region);
        } else {
            let (master_len, gap, stack_len) = split_len(area.w, gaps.inner_x, mfact);
            let master_region = IRect::new(area.x, area.y, master_len, area.h);
            let stack_region = IRect::new(
                area.x.saturating_add(master_len + gap),
                area.y,
                stack_len,
                area.h,
            );
            fill(&mut tiling, 0..masters, master_region);
            fill(&mut tiling, masters..count, stack_region);
        }

        let mut rects = vec![IRect::default(); count];
        for (position, &window) in order.iter().enumerate() {
            rects[window] = tiling[position];
        }
        rects
    }
}

#[cfg(test)]
mod tests {
    use super::layout_semantics::*;
    use super::*;

    // --- parse_effect: booleans ---

    #[test]
    fn parses_bare_and_valued_booleans() {
        assert_eq!(parse_effect("float").unwrap(), RuleEffect::Float);
        assert_eq!(parse_effect("float 1").unwrap(), RuleEffect::Float);
        assert_eq!(parse_effect("float true").unwrap(), RuleEffect::Float);
        assert_eq!(parse_effect("float 0").unwrap(), RuleEffect::Tile);
        assert_eq!(parse_effect("tile 0").unwrap(), RuleEffect::Float);
        assert_eq!(
            parse_effect("fullscreen").unwrap(),
            RuleEffect::Fullscreen(true)
        );
        assert_eq!(
            parse_effect("fullscreen off").unwrap(),
            RuleEffect::Fullscreen(false)
        );
        assert_eq!(
            parse_effect("maximize yes").unwrap(),
            RuleEffect::Maximize(true)
        );
        assert_eq!(parse_effect("pin").unwrap(), RuleEffect::Pin(true));
        assert_eq!(parse_effect("noanim").unwrap(), RuleEffect::NoAnim(true));
        assert_eq!(
            parse_effect("no_anim 0").unwrap(),
            RuleEffect::NoAnim(false)
        );
        assert_eq!(
            parse_effect("dimaround").unwrap(),
            RuleEffect::DimAround(true)
        );
        assert_eq!(
            parse_effect("dim_around").unwrap(),
            RuleEffect::DimAround(true)
        );
        assert_eq!(
            parse_effect("noshadow").unwrap(),
            RuleEffect::NoShadow(true)
        );
        assert_eq!(parse_effect(" FLOAT ").unwrap(), RuleEffect::Float);
    }

    #[test]
    fn rejects_bad_booleans_and_unknown_effects() {
        assert!(parse_effect("").is_err());
        assert!(parse_effect("float maybe").is_err());
        assert!(parse_effect("float 1 0").is_err());
        assert!(parse_effect("frobnicate").is_err());
        assert!(parse_effect("float!").is_err());
    }

    // --- parse_effect: dimensions ---

    #[test]
    fn parses_size_move_and_limits() {
        assert_eq!(
            parse_effect("size 800 600").unwrap(),
            RuleEffect::Size(Vec2Dim {
                x: Dim::Px(800),
                y: Dim::Px(600)
            })
        );
        assert_eq!(
            parse_effect("sizewindow 50% 25%").unwrap(),
            RuleEffect::Size(Vec2Dim {
                x: Dim::Percent(50.0),
                y: Dim::Percent(25.0)
            })
        );
        assert_eq!(
            parse_effect("pos 100 -20").unwrap(),
            RuleEffect::Move(Vec2Dim {
                x: Dim::Px(100),
                y: Dim::Px(-20)
            })
        );
        assert_eq!(
            parse_effect("move monitor_w*0.5 10").unwrap(),
            RuleEffect::Move(Vec2Dim {
                x: Dim::Expr("monitor_w*0.5".to_owned()),
                y: Dim::Px(10),
            })
        );
        assert_eq!(
            parse_effect("maxsize 1920 1080").unwrap(),
            RuleEffect::MaxSize(Vec2Dim {
                x: Dim::Px(1920),
                y: Dim::Px(1080)
            })
        );
        assert_eq!(
            parse_effect("min_size 320 240").unwrap(),
            RuleEffect::MinSize(Vec2Dim {
                x: Dim::Px(320),
                y: Dim::Px(240)
            })
        );
    }

    #[test]
    fn rejects_malformed_dimensions() {
        assert!(parse_effect("size").is_err());
        assert!(parse_effect("size 800").is_err());
        assert!(parse_effect("size 800 600 700").is_err());
        assert!(parse_effect("size -5 600").is_err());
        assert!(parse_effect("size 150% 600").is_err());
        assert!(parse_effect("size abc% 600").is_err());
        assert!(parse_effect("size 800,600 100").is_err());
        assert!(parse_effect("move 99999999999999999999 0").is_err());
    }

    #[test]
    fn dimensions_resolve_percent_and_pixels() {
        assert_eq!(Dim::Px(42).resolve(1000), Some(42));
        assert_eq!(Dim::Percent(50.0).resolve(1000), Some(500));
        assert_eq!(Dim::Percent(33.3).resolve(1000), Some(333));
        assert_eq!(Dim::Expr("monitor_w/2".to_owned()).resolve(1000), None);
    }

    // --- parse_effect: workspace/tag/idle/fullscreen_state ---

    #[test]
    fn parses_workspace_forms() {
        assert_eq!(
            parse_effect("workspace 3").unwrap(),
            RuleEffect::Workspace(WorkspaceRef::Id(3))
        );
        assert_eq!(
            parse_effect("workspace name:web").unwrap(),
            RuleEffect::Workspace(WorkspaceRef::Name("web".to_owned()))
        );
        assert_eq!(
            parse_effect("workspace special:scratch").unwrap(),
            RuleEffect::Workspace(WorkspaceRef::Special("scratch".to_owned()))
        );
        assert_eq!(
            parse_effect("workspace special").unwrap(),
            RuleEffect::Workspace(WorkspaceRef::Special(String::new()))
        );
        assert!(parse_effect("workspace 0").is_err());
        assert!(parse_effect("workspace +1").is_err());
        assert!(parse_effect("workspace -1").is_err());
        assert!(parse_effect("workspace").is_err());
        assert!(parse_effect("workspace 1 2").is_err());
    }

    #[test]
    fn parses_tag_idle_and_fullscreen_state() {
        assert_eq!(
            parse_effect("tag web").unwrap(),
            RuleEffect::Tag("web".to_owned())
        );
        assert_eq!(
            parse_effect("tag +web").unwrap(),
            RuleEffect::Tag("+web".to_owned())
        );
        assert_eq!(
            parse_effect("tag -web*").unwrap(),
            RuleEffect::Tag("-web*".to_owned())
        );
        assert!(parse_effect("tag").is_err());
        assert!(parse_effect("tag a b").is_err());

        assert_eq!(
            parse_effect("idleinhibit focus").unwrap(),
            RuleEffect::IdleInhibit(IdleInhibitMode::Focus)
        );
        assert_eq!(
            parse_effect("idle_inhibit always").unwrap(),
            RuleEffect::IdleInhibit(IdleInhibitMode::Always)
        );
        assert_eq!(
            parse_effect("idleinhibit none").unwrap(),
            RuleEffect::IdleInhibit(IdleInhibitMode::None)
        );
        assert!(parse_effect("idleinhibit").is_err());
        assert!(parse_effect("idleinhibit sometimes").is_err());

        assert_eq!(
            parse_effect("fullscreenstate 1").unwrap(),
            RuleEffect::FullscreenState(FullscreenState {
                internal: 1,
                client: None
            })
        );
        assert_eq!(
            parse_effect("fullscreen_state 0 2").unwrap(),
            RuleEffect::FullscreenState(FullscreenState {
                internal: 0,
                client: Some(2)
            })
        );
        assert!(parse_effect("fullscreen_state x").is_err());
        assert!(parse_effect("fullscreen_state 1 2 3").is_err());
    }

    // --- parse_effect: opacity/border color/rounding/border size ---

    #[test]
    fn parses_opacity_forms() {
        assert_eq!(
            parse_effect("opacity 0.8").unwrap(),
            RuleEffect::Opacity(OpacityRule {
                active: 0.8,
                inactive: 0.8,
                fullscreen: 0.8,
                overridden: [false; 3],
            })
        );
        assert_eq!(
            parse_effect("opacity 0.8 override").unwrap(),
            RuleEffect::Opacity(OpacityRule {
                active: 0.8,
                inactive: 0.8,
                fullscreen: 0.8,
                overridden: [true; 3],
            })
        );
        let three = parse_effect("opacity 0.9 0.7 0.5").unwrap();
        assert_eq!(
            three,
            RuleEffect::Opacity(OpacityRule {
                active: 0.9,
                inactive: 0.7,
                fullscreen: 0.5,
                overridden: [false; 3],
            })
        );
        assert!(parse_effect("opacity").is_err());
        assert!(parse_effect("opacity 1.5").is_err());
        assert!(parse_effect("opacity -0.1").is_err());
        assert!(parse_effect("opacity 0.1 0.2 0.3 0.4").is_err());
        assert!(parse_effect("opacity override 0.8").is_err());
        assert!(parse_effect("opacity high").is_err());
    }

    #[test]
    fn parses_border_colors() {
        let one = parse_effect("bordercolor #ff0000").unwrap();
        assert_eq!(
            one,
            RuleEffect::BorderColor(BorderColorRule {
                active: vec![[1.0, 0.0, 0.0]],
                inactive: vec![],
                active_angle_deg: None,
                inactive_angle_deg: None,
            })
        );
        let two = parse_effect("border_color #ff0000 #00ff00").unwrap();
        assert_eq!(
            two,
            RuleEffect::BorderColor(BorderColorRule {
                active: vec![[1.0, 0.0, 0.0]],
                inactive: vec![[0.0, 1.0, 0.0]],
                active_angle_deg: None,
                inactive_angle_deg: None,
            })
        );
        let gradient = parse_effect("bordercolor #ff0000 #0000ff 45deg #00ff00").unwrap();
        assert_eq!(
            gradient,
            RuleEffect::BorderColor(BorderColorRule {
                active: vec![[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
                inactive: vec![[0.0, 1.0, 0.0]],
                active_angle_deg: Some(45),
                inactive_angle_deg: None,
            })
        );
        assert_eq!(
            parse_effect("bordercolor rgb(255,128,0)").unwrap(),
            RuleEffect::BorderColor(BorderColorRule {
                active: vec![[1.0, 128.0 / 255.0, 0.0]],
                ..BorderColorRule::default()
            })
        );
        assert_eq!(
            parse_effect("bordercolor 0xffff0000").unwrap(),
            RuleEffect::BorderColor(BorderColorRule {
                active: vec![[1.0, 0.0, 0.0]],
                ..BorderColorRule::default()
            })
        );
        assert!(parse_effect("bordercolor").is_err());
        assert!(parse_effect("bordercolor red").is_err());
        assert!(parse_effect("bordercolor #ff00").is_err());
        assert!(parse_effect("bordercolor whole_monitor").is_err());
        assert!(parse_effect("bordercolor #ff0000 xdeg").is_err());
    }

    #[test]
    fn parses_rounding_forms() {
        assert_eq!(
            parse_effect("rounding 12").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [12; 4],
                force: false
            })
        );
        assert_eq!(
            parse_effect("rounding! 12").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [12; 4],
                force: true
            })
        );
        assert_eq!(
            parse_effect("rounding 1 2").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [1, 2, 1, 2],
                force: false
            })
        );
        assert_eq!(
            parse_effect("rounding 1 2 3").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [1, 2, 3, 2],
                force: false
            })
        );
        assert_eq!(
            parse_effect("rounding 1 2 3 4").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [1, 2, 3, 4],
                force: false
            })
        );
        assert_eq!(
            parse_effect("rounding +5").unwrap(),
            RuleEffect::Rounding(RoundingRule {
                corners: [5; 4],
                force: false
            })
        );
        assert!(parse_effect("rounding").is_err());
        assert!(parse_effect("rounding -1").is_err());
        assert!(parse_effect("rounding 101").is_err());
        assert!(parse_effect("rounding 1 2 3 4 5").is_err());
        assert!(parse_effect("rounding big").is_err());
    }

    #[test]
    fn parses_border_size() {
        assert_eq!(
            parse_effect("border_size 3").unwrap(),
            RuleEffect::BorderSize(3)
        );
        assert_eq!(
            parse_effect("bordersize 0").unwrap(),
            RuleEffect::BorderSize(0)
        );
        assert!(parse_effect("border_size").is_err());
        assert!(parse_effect("border_size -1").is_err());
    }

    // --- matcher ---

    #[test]
    fn matcher_is_full_match_and_case_sensitive() {
        let firefox = Pattern::new("firefox").unwrap();
        assert!(firefox.matches("firefox"));
        assert!(!firefox.matches("firefox-esr"));
        assert!(!firefox.matches("Firefox"));
        let star = Pattern::new("*fire*").unwrap();
        assert!(star.matches("firefox-esr"));
        let question = Pattern::new("f?refox").unwrap();
        assert!(question.matches("firefox"));
        assert!(!question.matches("frefx"));
        let anchored = Pattern::new("^firefox$").unwrap();
        assert!(anchored.matches("firefox"));
        let dotstar = Pattern::new("fire.*").unwrap();
        assert!(dotstar.matches("firefox"));
        let escaped = Pattern::new(r"foo\.bar").unwrap();
        assert!(escaped.matches("foo.bar"));
        assert!(!escaped.matches("fooXbar"));
    }

    #[test]
    fn matcher_supports_negative_prefix() {
        let pattern = Pattern::new("negative:*test*").unwrap();
        assert!(pattern.is_negative());
        assert!(pattern.matches("firefox"));
        assert!(!pattern.matches("test-window"));
    }

    #[test]
    fn matcher_rejects_regex_constructs() {
        assert!(Pattern::new("(firefox|chromium)").is_err());
        assert!(Pattern::new("[a-z]+").is_err());
        assert!(Pattern::new("firefox+").is_err());
        assert!(Pattern::new("a{2,3}").is_err());
        assert!(Pattern::new("foo\\").is_err());
    }

    #[test]
    fn matcher_requires_both_class_and_title() {
        let both = RuleMatcher::new(Some("firefox"), Some("*Picture*")).unwrap();
        assert!(both.matches("firefox", "Picture-in-Picture"));
        assert!(!both.matches("firefox", "Mozilla"));
        assert!(!both.matches("chromium", "Picture-in-Picture"));

        let class_only = RuleMatcher::new(Some("firefox"), None).unwrap();
        assert!(class_only.matches("firefox", "anything"));

        let empty = RuleMatcher::default();
        assert!(empty.matches("anything", "at all"));
    }

    // --- apply_rules + resolve ---

    #[test]
    fn empty_rule_list_resolves_to_nothing() {
        let effects = apply_rules(&[], "firefox", "Mozilla");
        assert!(effects.is_empty());
        let resolved = resolve(&effects);
        assert_eq!(resolved, ResolvedEffects::default());
    }

    #[test]
    fn apply_rules_accumulates_in_order_and_skips_disabled() {
        let mut disabled = WindowRule::new(
            RuleMatcher::new(Some("firefox"), None).unwrap(),
            vec![RuleEffect::Tile],
        );
        disabled.enabled = false;
        let rules = vec![
            WindowRule::new(
                RuleMatcher::new(Some("firefox"), None).unwrap(),
                vec![RuleEffect::Float],
            ),
            WindowRule::new(
                RuleMatcher::new(Some("*"), Some("*Picture*")).unwrap(),
                vec![RuleEffect::Fullscreen(true)],
            ),
            disabled,
            WindowRule::new(
                RuleMatcher::new(Some("chromium"), None).unwrap(),
                vec![RuleEffect::Pin(true)],
            ),
        ];
        assert_eq!(
            apply_rules(&rules, "firefox", "Picture-in-Picture"),
            vec![RuleEffect::Float, RuleEffect::Fullscreen(true)]
        );
        assert_eq!(
            apply_rules(&rules, "firefox", "Mozilla"),
            vec![RuleEffect::Float]
        );
    }

    #[test]
    fn resolve_is_last_wins_per_kind() {
        let effects = vec![
            RuleEffect::Float,
            RuleEffect::Fullscreen(true),
            RuleEffect::Maximize(true),
            RuleEffect::Tile,
            RuleEffect::Fullscreen(false),
            parse_effect("size 100 100").unwrap(),
            parse_effect("size 200 200").unwrap(),
            RuleEffect::Tag("a".to_owned()),
            RuleEffect::Tag("b".to_owned()),
            RuleEffect::NoShadow(true),
            RuleEffect::NoShadow(false),
        ];
        let resolved = resolve(&effects);
        assert_eq!(resolved.floating, Some(false));
        assert_eq!(resolved.fullscreen, Some(false));
        assert_eq!(resolved.maximize, Some(true));
        assert_eq!(
            resolved.size,
            Some(Vec2Dim {
                x: Dim::Px(200),
                y: Dim::Px(200)
            })
        );
        // Tags accumulate, they do not overwrite.
        assert_eq!(resolved.tags, vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(resolved.shadow_enabled, Some(true));
    }

    #[test]
    fn resolve_collects_unsupported_effects() {
        let resolved = resolve(&[
            RuleEffect::Pin(true),
            RuleEffect::DimAround(true),
            RuleEffect::Float,
        ]);
        assert_eq!(
            resolved.unsupported,
            vec![RuleEffect::Pin(true), RuleEffect::DimAround(true)]
        );
        assert!(RuleEffect::Float.supported());
        assert!(!RuleEffect::Tag("x".to_owned()).supported());
        assert!(
            !RuleEffect::MinSize(Vec2Dim {
                x: Dim::Px(1),
                y: Dim::Px(1)
            })
            .supported()
        );
    }

    #[test]
    fn resolved_mirrors_window_style_fields() {
        let resolved = resolve(&[
            RuleEffect::Float,
            RuleEffect::BorderSize(3),
            parse_effect("rounding 8").unwrap(),
            parse_effect("opacity 0.8").unwrap(),
            parse_effect("bordercolor #ff0000 #00ff00").unwrap(),
            RuleEffect::NoShadow(true),
        ]);
        let style = resolved.window_style();
        assert_eq!(style.floating, Some(true));
        assert_eq!(style.border_width, Some(3));
        assert_eq!(style.border_radius, Some(8));
        assert_eq!(style.opacity, Some(0.8));
        assert_eq!(style.border_color, Some([1.0, 0.0, 0.0]));
        assert_eq!(style.border_gradient_unfocused, Some(vec![[0.0, 1.0, 0.0]]));
        assert_eq!(style.shadow_enabled, Some(false));
        // Untouched fields stay unset.
        assert_eq!(style.game_mode, None);
        assert_eq!(style.titlebar, None);
    }

    // --- layout: dwindle ---

    fn assert_non_overlapping_inside(rects: &[IRect], area: IRect) {
        for (i, a) in rects.iter().enumerate() {
            assert!(
                a.x >= area.x && a.y >= area.y,
                "rect {i} escapes area: {a:?}"
            );
            assert!(
                a.right() <= area.right() && a.bottom() <= area.bottom(),
                "rect {i} escapes area: {a:?}"
            );
            for b in rects.iter().skip(i + 1) {
                assert!(!a.overlaps(b), "rects overlap: {a:?} {b:?}");
            }
        }
    }

    #[test]
    fn dwindle_one_window_fills_gapped_area() {
        let gaps = LayoutGaps {
            outer_x: 10,
            outer_y: 10,
            inner_x: 4,
            inner_y: 4,
        };
        let rects = dwindle_rects(
            IRect::new(0, 0, 100, 80),
            1,
            &DwindleOptions::default(),
            &gaps,
            &[],
        );
        assert_eq!(rects, vec![IRect::new(10, 10, 80, 60)]);
        assert!(
            dwindle_rects(
                IRect::new(0, 0, 100, 80),
                0,
                &DwindleOptions::default(),
                &gaps,
                &[]
            )
            .is_empty()
        );
    }

    #[test]
    fn dwindle_two_windows_split_by_ratio() {
        let area = IRect::new(0, 0, 100, 80);
        let gaps = LayoutGaps::default();
        // 100x80: h*1 > w is false, so side-by-side at ratio 1.0 (halves).
        let rects = dwindle_rects(area, 2, &DwindleOptions::default(), &gaps, &[]);
        assert_eq!(rects[0], IRect::new(0, 0, 50, 80));
        assert_eq!(rects[1], IRect::new(50, 0, 50, 80));

        // Hyprland ratio 1.9 clamps to a 0.95 fraction.
        let opts = DwindleOptions {
            split_ratio: 1.9,
            ..DwindleOptions::default()
        };
        let rects = dwindle_rects(area, 2, &opts, &gaps, &[]);
        assert_eq!(rects[0].w, 95);
        assert_eq!(rects[1], IRect::new(95, 0, 5, 80));

        // Tall area splits top/bottom.
        let tall = IRect::new(0, 0, 40, 100);
        let rects = dwindle_rects(tall, 2, &DwindleOptions::default(), &gaps, &[]);
        assert_eq!(rects[0], IRect::new(0, 0, 40, 50));
        assert_eq!(rects[1], IRect::new(0, 50, 40, 50));
    }

    #[test]
    fn dwindle_three_and_four_windows_tile_without_overlap() {
        let area = IRect::new(0, 0, 100, 80);
        let gaps = LayoutGaps {
            outer_x: 0,
            outer_y: 0,
            inner_x: 4,
            inner_y: 4,
        };
        let opts = DwindleOptions::default();

        let three = dwindle_rects(area, 3, &opts, &gaps, &[]);
        assert_non_overlapping_inside(&three, area);
        // 100x80 -> side split (48 + 4 gap + 48); 48x80 -> top/bottom.
        assert_eq!(three[0], IRect::new(0, 0, 48, 80));
        assert_eq!(three[1], IRect::new(52, 0, 48, 38));
        assert_eq!(three[2], IRect::new(52, 42, 48, 38));
        // Cover: 8000 - gap strips (4*80 + 48*4) = 7488.
        assert_eq!(three.iter().map(IRect::area).sum::<i64>(), 7488);

        let four = dwindle_rects(area, 4, &opts, &gaps, &[]);
        assert_non_overlapping_inside(&four, area);
        // Fourth window splits the 48x38 box side-by-side: (48-4)/2 = 22.
        assert_eq!(four[2], IRect::new(52, 42, 22, 38));
        assert_eq!(four[3], IRect::new(78, 42, 22, 38));
        // 8000 - (4*80 + 48*4 + 4*38) = 7336.
        assert_eq!(four.iter().map(IRect::area).sum::<i64>(), 7336);
    }

    #[test]
    fn dwindle_preserve_split_keeps_previous_axis() {
        // Square area: first split side-by-side (strict >), leaving a
        // 50x100 box whose aspect would now choose top/bottom.
        let area = IRect::new(0, 0, 100, 100);
        let gaps = LayoutGaps::default();
        let square = IRect::new(0, 0, 100, 100);
        assert_eq!(
            dwindle_axis(square, &DwindleOptions::default(), None),
            SplitAxis::SideBySide
        );
        let right_half = IRect::new(50, 0, 50, 100);
        assert_eq!(
            dwindle_axis(right_half, &DwindleOptions::default(), None),
            SplitAxis::TopBottom
        );

        let preserve = DwindleOptions {
            preserve_split: true,
            ..DwindleOptions::default()
        };
        assert_eq!(
            dwindle_axis(right_half, &preserve, Some(SplitAxis::SideBySide)),
            SplitAxis::SideBySide
        );

        let (rects, axes) = dwindle_rects_with_axes(
            area,
            3,
            &preserve,
            &gaps,
            &[],
            &[SplitAxis::SideBySide, SplitAxis::SideBySide],
        );
        assert_eq!(axes, vec![SplitAxis::SideBySide, SplitAxis::SideBySide]);
        assert_eq!(rects[1], IRect::new(50, 0, 25, 100));
        assert_eq!(rects[2], IRect::new(75, 0, 25, 100));
        assert_non_overlapping_inside(&rects, area);

        // Without preserve, the same box splits top/bottom.
        let (rects, axes) =
            dwindle_rects_with_axes(area, 3, &DwindleOptions::default(), &gaps, &[], &[]);
        assert_eq!(axes, vec![SplitAxis::SideBySide, SplitAxis::TopBottom]);
        assert_eq!(rects[1], IRect::new(50, 0, 50, 50));
    }

    #[test]
    fn smart_split_picks_axis_and_side_from_cursor() {
        let area = IRect::new(0, 0, 100, 100);
        // Right of centre, shallow slope: side-by-side, new window second.
        assert_eq!(smart_split(area, (90, 55)), (SplitAxis::SideBySide, false));
        // Left of centre: side-by-side, new window first.
        assert_eq!(smart_split(area, (10, 55)), (SplitAxis::SideBySide, true));
        // Below centre, steep slope: top/bottom, new window second.
        assert_eq!(smart_split(area, (55, 90)), (SplitAxis::TopBottom, false));
        // Above centre: top/bottom, new window first.
        assert_eq!(smart_split(area, (55, 10)), (SplitAxis::TopBottom, true));
        // Exactly on centre: aspect fallback (square -> side-by-side).
        assert_eq!(smart_split(area, (50, 50)), (SplitAxis::SideBySide, false));
    }

    #[test]
    fn smart_split_rects_place_new_window_on_cursor_side() {
        let area = IRect::new(0, 0, 100, 80);
        let opts = DwindleOptions {
            smart_split: true,
            ..DwindleOptions::default()
        };
        // Cursor left of centre when the second window opens: the new
        // window takes the left half.
        let rects = dwindle_rects(area, 2, &opts, &LayoutGaps::default(), &[(10, 40)]);
        assert_eq!(rects[0], IRect::new(50, 0, 50, 80));
        assert_eq!(rects[1], IRect::new(0, 0, 50, 80));
    }

    #[test]
    fn dwindle_force_axis_overrides_aspect() {
        let opts = DwindleOptions {
            force_axis: Some(SplitAxis::TopBottom),
            ..DwindleOptions::default()
        };
        let rects = dwindle_rects(
            IRect::new(0, 0, 100, 80),
            2,
            &opts,
            &LayoutGaps::default(),
            &[],
        );
        assert_eq!(rects[0], IRect::new(0, 0, 100, 40));
        assert_eq!(rects[1], IRect::new(0, 40, 100, 40));
    }

    // --- layout: master ---

    #[test]
    fn master_first_window_gets_mfact_of_width() {
        let area = IRect::new(0, 0, 1000, 600);
        let opts = MasterOptions {
            mfact: 0.6,
            ..MasterOptions::default()
        };
        let rects = master_rects(area, 3, &opts, &LayoutGaps::default());
        assert_eq!(rects[0], IRect::new(0, 0, 600, 600));
        assert_eq!(rects[1], IRect::new(600, 0, 400, 300));
        assert_eq!(rects[2], IRect::new(600, 300, 400, 300));
    }

    #[test]
    fn master_new_is_master_demotes_old_master_in_place() {
        assert_eq!(master_order(3, false), vec![0, 1, 2]);
        assert_eq!(master_order(3, true), vec![2, 0, 1]);
        assert_eq!(master_order(0, true), Vec::<usize>::new());
        assert_eq!(master_order(1, true), vec![0]);

        let area = IRect::new(0, 0, 1000, 600);
        let opts = MasterOptions {
            mfact: 0.6,
            new_is_master: true,
            ..MasterOptions::default()
        };
        // Arrival order [0,1,2]: window 2 is the newest master (600 wide,
        // left); windows 0 and 1 stack in their original order.
        let rects = master_rects(area, 3, &opts, &LayoutGaps::default());
        assert_eq!(rects[2], IRect::new(0, 0, 600, 600));
        assert_eq!(rects[0], IRect::new(600, 0, 400, 300));
        assert_eq!(rects[1], IRect::new(600, 300, 400, 300));
    }

    #[test]
    fn master_clamps_mfact_and_handles_edges() {
        let area = IRect::new(0, 0, 1000, 600);
        let opts = MasterOptions {
            mfact: 0.99,
            ..MasterOptions::default()
        };
        let rects = master_rects(area, 2, &opts, &LayoutGaps::default());
        assert_eq!(rects[0].w, 950); // clamped to 0.95

        let opts = MasterOptions {
            master_count: 0,
            ..MasterOptions::default()
        };
        let rects = master_rects(area, 2, &opts, &LayoutGaps::default());
        assert_eq!(rects[0], IRect::new(0, 0, 1000, 300));
        assert_eq!(rects[1], IRect::new(0, 300, 1000, 300));

        let opts = MasterOptions {
            master_count: 5,
            ..MasterOptions::default()
        };
        let rects = master_rects(area, 2, &opts, &LayoutGaps::default());
        assert_eq!(rects[0], IRect::new(0, 0, 1000, 300));
        assert_eq!(rects[1], IRect::new(0, 300, 1000, 300));

        assert!(
            master_rects(area, 0, &MasterOptions::default(), &LayoutGaps::default()).is_empty()
        );
        let single = master_rects(area, 1, &MasterOptions::default(), &LayoutGaps::default());
        assert_eq!(single, vec![area]);
    }

    #[test]
    fn master_vertical_and_gaps() {
        let area = IRect::new(0, 0, 800, 600);
        let gaps = LayoutGaps {
            outer_x: 0,
            outer_y: 0,
            inner_x: 0,
            inner_y: 10,
        };
        let opts = MasterOptions {
            mfact: 0.5,
            vertical: true,
            ..MasterOptions::default()
        };
        let rects = master_rects(area, 3, &opts, &gaps);
        // Main axis height 600: master (600-10)*0.5 = 295, gap 10, stack 295.
        assert_eq!(rects[0], IRect::new(0, 0, 800, 295));
        assert_eq!(rects[1], IRect::new(0, 305, 400, 295));
        assert_eq!(rects[2], IRect::new(400, 305, 400, 295));
    }
}
