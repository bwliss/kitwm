//! Input completeness semantics ported from Hyprland (pure logic.

#![allow(dead_code)]

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowMouse {

    Off,

    Follow,

    Detached,

    Separate,
}

impl FollowMouse {
    #[must_use]
    pub fn from_hyprland_int(v: i64) -> Option<Self> {
        Some(match v {
            0 => Self::Off,
            1 => Self::Follow,
            2 => Self::Detached,
            3 => Self::Separate,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn to_hyprland_int(self) -> i64 {
        match self {
            Self::Off => 0,
            Self::Follow => 1,
            Self::Detached => 2,
            Self::Separate => 3,
        }
    }

    #[must_use]
    pub fn from_kit_focus_mode(mode: &str) -> Self {
        if mode == "hover" {
            Self::Follow
        } else {
            Self::Detached
        }
    }

    #[must_use]
    pub const fn pointer_follows_hover(self, hovered_is_focused: bool) -> bool {
        match self {
            Self::Off => hovered_is_focused,
            Self::Follow | Self::Detached | Self::Separate => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerFocusEventKind {
    Hover,
    Press,
    Release,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusAction {
    Keep,

    Focus { raise: bool },

    FocusNoRaise,

    Clear,
}

impl FocusAction {
    #[must_use]
    pub const fn raises(self) -> bool {
        matches!(self, Self::Focus { raise: true })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FocusContext {

    pub floating_class_change: bool,

    pub raise_on_hover: bool,
}

impl FocusFollowsMousePolicy {

    #[must_use]
    pub fn decide<T: PartialEq>(
        mode: FollowMouse,
        kind: PointerFocusEventKind,
        current: Option<&T>,
        hovered: Option<&T>,
        ctx: FocusContext,
    ) -> FocusAction {
        match kind {
            PointerFocusEventKind::Release => FocusAction::Keep,
            PointerFocusEventKind::Press => {
                if mode == FollowMouse::Separate {
                    return FocusAction::Keep;
                }
                match hovered {
                    None => FocusAction::Clear,
                    Some(h) if current == Some(h) => FocusAction::Keep,
                    Some(_) => FocusAction::Focus { raise: true },
                }
            }
            PointerFocusEventKind::Hover => {
                let Some(h) = hovered else {
                    return FocusAction::Keep;
                };
                if current == Some(h) {
                    return FocusAction::Keep;
                }
                match mode {
                    FollowMouse::Follow => {
                        if ctx.raise_on_hover {
                            FocusAction::Focus { raise: true }
                        } else {
                            FocusAction::FocusNoRaise
                        }
                    }

                    FollowMouse::Off | FollowMouse::Detached
                        if ctx.floating_class_change =>
                    {
                        FocusAction::FocusNoRaise
                    }
                    FollowMouse::Off | FollowMouse::Detached | FollowMouse::Separate => {
                        FocusAction::Keep
                    }
                }
            }
        }
    }
}

pub struct FocusFollowsMousePolicy;

pub const MOD_SUPER: u32 = 1 << 0;
pub const MOD_CTRL: u32 = 1 << 1;
pub const MOD_ALT: u32 = 1 << 2;
pub const MOD_SHIFT: u32 = 1 << 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BindFlags(pub u32);

impl BindFlags {
    pub const LOCKED: Self = Self(1 << 0);
    pub const REPEAT: Self = Self(1 << 1);
    pub const RELEASE: Self = Self(1 << 2);
    pub const NON_CONSUMING: Self = Self(1 << 3);
    pub const AUTO_CONSUMING: Self = Self(1 << 4);
    pub const TRANSPARENT: Self = Self(1 << 5);
    pub const IGNORE_MODS: Self = Self(1 << 6);
    pub const MOUSE: Self = Self(1 << 7);
    pub const CLICK: Self = Self(1 << 8);
    pub const DRAG: Self = Self(1 << 9);
    pub const LONG_PRESS: Self = Self(1 << 10);
    pub const SUBMAP_UNIVERSAL: Self = Self(1 << 11);
    pub const DONT_INHIBIT: Self = Self(1 << 12);
    pub const DEVICE_INCLUSIVE: Self = Self(1 << 13);
    pub const ALLOW_INPUT_CAPTURE: Self = Self(1 << 14);
    pub const CATCH_ALL: Self = Self(1 << 15);

    #[must_use]
    pub const fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub fn from_lua_name(name: &str) -> Option<Self> {
        Some(match name {
            "repeating" | "repeat" => Self::REPEAT,
            "locked" => Self::LOCKED,
            "release" => Self::RELEASE,
            "non_consuming" => Self::NON_CONSUMING,
            "auto_consuming" => Self::AUTO_CONSUMING,
            "transparent" => Self::TRANSPARENT,
            "ignore_mods" => Self::IGNORE_MODS,
            "long_press" => Self::LONG_PRESS,
            "dont_inhibit" => Self::DONT_INHIBIT,
            "submap_universal" => Self::SUBMAP_UNIVERSAL,
            "mouse" => Self::MOUSE,
            "click" => Self::CLICK,
            "drag" => Self::DRAG,
            "device_inclusive" => Self::DEVICE_INCLUSIVE,
            "allow_input_capture" => Self::ALLOW_INPUT_CAPTURE,
            "catchall" | "catch_all" => Self::CATCH_ALL,
            _ => return None,
        })
    }

    pub fn validate(self) -> Result<(), &'static str> {
        if self.contains(Self::REPEAT)
            && (self.contains(Self::LONG_PRESS) || self.contains(Self::RELEASE))
        {
            return Err("long_press / release is incompatible with repeat");
        }
        if self.contains(Self::MOUSE)
            && (self.contains(Self::REPEAT)
                || self.contains(Self::RELEASE)
                || self.contains(Self::LOCKED))
        {
            return Err("mouse is exclusive");
        }
        if self.contains(Self::CLICK) && self.contains(Self::DRAG) {
            return Err("click and drag are exclusive");
        }
        Ok(())
    }

    #[must_use]
    pub const fn normalized(self) -> Self {
        if self.contains(Self::CLICK) || self.contains(Self::DRAG) {
            self.union(Self::RELEASE)
        } else {
            self
        }
    }

    #[must_use]
    pub const fn passes_event_through(self) -> bool {
        self.contains(Self::NON_CONSUMING) || self.contains(Self::TRANSPARENT)
    }
}

impl std::ops::BitOr for BindFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

impl std::ops::BitOrAssign for BindFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyTrigger {
    Press,
    Repeat,
    Release,
}

#[must_use]
pub fn mods_match(spec_mods: u32, active_mods: u32, flags: BindFlags) -> bool {
    flags.contains(BindFlags::IGNORE_MODS) || spec_mods == active_mods
}

#[must_use]
pub fn bind_fires(flags: BindFlags, trigger: KeyTrigger, locked: bool, inhibited: bool) -> bool {
    if flags.contains(BindFlags::MOUSE) {
        return false;
    }
    if locked && !flags.contains(BindFlags::LOCKED) {
        return false;
    }
    if inhibited && !flags.contains(BindFlags::DONT_INHIBIT) {
        return false;
    }
    let release_bind = flags.normalized().contains(BindFlags::RELEASE);
    match trigger {
        KeyTrigger::Press => !release_bind,
        KeyTrigger::Release => release_bind,
        KeyTrigger::Repeat => flags.contains(BindFlags::REPEAT),
    }
}

#[derive(Clone, Debug)]
pub struct BindSpec {
    pub mods: u32,
    pub key: String,
    pub flags: BindFlags,
    pub action: String,

    pub description: Option<String>,

    pub submap: String,
}

impl BindSpec {
    #[must_use]
    pub fn mods_match_active(&self, active_mods: u32) -> bool {
        mods_match(self.mods, active_mods, self.flags)
    }
}

#[derive(Clone, Debug)]
pub struct SubmapDef {
    pub name: String,

    pub reset: Option<String>,

    pub exit_after_action: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmapError {
    Unknown(String),
}

pub struct SubmapStack {
    defs: HashMap<String, SubmapDef>,
    stack: Vec<String>,

    pub base_fallthrough: bool,
}

pub struct SubmapLookupHit<'a> {
    pub spec: &'a BindSpec,
    pub from_active_submap: bool,
}

pub struct SubmapActionOutcome {
    pub popped: Option<String>,
    pub reset_dispatcher: Option<String>,
}

impl Default for SubmapStack {
    fn default() -> Self {
        Self {
            defs: HashMap::new(),
            stack: Vec::new(),
            base_fallthrough: false,
        }
    }
}

impl SubmapStack {
    pub fn define(&mut self, def: SubmapDef) {
        self.defs.insert(def.name.clone(), def);
    }

    #[must_use]
    pub fn active(&self) -> Option<&str> {
        self.stack.last().map(String::as_str)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    pub fn set(&mut self, name: &str) -> Result<(), SubmapError> {
        if name.is_empty() || name == "reset" {
            self.stack.clear();
            return Ok(());
        }
        self.push(name)
    }

    pub fn push(&mut self, name: &str) -> Result<(), SubmapError> {
        if self.defs.contains_key(name) {
            self.stack.push(name.to_string());
            Ok(())
        } else {
            Err(SubmapError::Unknown(name.to_string()))
        }
    }

    pub fn pop(&mut self) -> Option<String> {
        self.stack.pop()
    }

    pub fn reset(&mut self) {
        self.stack.clear();
    }

    pub fn escape_exits(&mut self, key: &str) -> Option<String> {
        if key == "Escape" {
            self.pop()
        } else {
            None
        }
    }

    #[must_use]
    pub fn lookup<'a>(
        &self,
        binds: &'a [BindSpec],
        active_mods: u32,
        key: &str,
    ) -> Option<SubmapLookupHit<'a>> {
        let matches = |b: &BindSpec| b.key == key && b.mods_match_active(active_mods);
        if let Some(active) = self.active() {
            if let Some(spec) = binds
                .iter()
                .rev()
                .find(|b| b.submap == active && matches(b))
            {
                return Some(SubmapLookupHit {
                    spec,
                    from_active_submap: true,
                });
            }
        }
        if let Some(spec) = binds.iter().rev().find(|b| {
            b.submap.is_empty()
                && b.flags.contains(BindFlags::SUBMAP_UNIVERSAL)
                && matches(b)
        }) {
            return Some(SubmapLookupHit {
                spec,
                from_active_submap: false,
            });
        }
        if self.base_fallthrough || self.stack.is_empty() {
            if let Some(spec) = binds
                .iter()
                .rev()
                .find(|b| b.submap.is_empty() && matches(b))
            {
                return Some(SubmapLookupHit {
                    spec,
                    from_active_submap: false,
                });
            }
        }
        None
    }

    pub fn on_action_fired(&mut self, hit: &SubmapLookupHit<'_>) -> SubmapActionOutcome {
        let mut out = SubmapActionOutcome {
            popped: None,
            reset_dispatcher: None,
        };
        if hit.from_active_submap
            && let Some(active) = self.active().map(str::to_owned)
            && self
                .defs
                .get(&active)
                .is_some_and(|d| d.exit_after_action)
        {
            out.reset_dispatcher = self.defs.get(&active).and_then(|d| d.reset.clone());
            out.popped = self.pop();
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum GestureEvent {
    SwipeBegin { fingers: u32 },
    SwipeUpdate { dx: f64, dy: f64 },

    SwipeEnd { cancelled: bool, velocity: f64 },
    PinchBegin { fingers: u32 },
    PinchUpdate { scale: f64 },
    PinchEnd { cancelled: bool },
    HoldBegin { fingers: u32 },
    HoldEnd { cancelled: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub enum GestureIntent {
    None,

    Progress { progress: f64, direction: &'static str },

    WorkspaceSwitch { delta: &'static str },
    PinchProgress { scale: f64 },

    OverviewToggle,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct GestureConfig {

    pub swipe_distance: f64,

    pub cancel_ratio: f64,

    pub min_speed_to_force: f64,

    pub direction_lock_threshold: f64,
    pub direction_lock: bool,

    pub invert: bool,
    pub swipe_fingers: Vec<u32>,
    pub pinch_fingers: Vec<u32>,
    pub hold_fingers: Vec<u32>,

    pub activation_delta: f64,

    pub pinch_activation: f64,

    pub dead_delta: f64,
}

impl Default for GestureConfig {
    fn default() -> Self {
        Self {
            swipe_distance: 300.0,
            cancel_ratio: 0.5,
            min_speed_to_force: 30.0,
            direction_lock_threshold: 10.0,
            direction_lock: true,
            invert: false,
            swipe_fingers: vec![3, 4],
            pinch_fingers: vec![3, 4],
            hold_fingers: vec![3],
            activation_delta: 5.0,
            pinch_activation: 0.1,
            dead_delta: 2.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum SwipePhase {
    Inert,
    Undecided,
    Active { direction: &'static str },
}

pub struct GestureMachine {
    pub config: GestureConfig,
    phase: SwipePhase,
    accum: (f64, f64),
    locked_direction: Option<&'static str>,
    speed_sum: f64,
    speed_points: u32,
    pinch_fingers: u32,
    pinch_scale: f64,
    pinch_active: bool,
}

impl Default for GestureMachine {
    fn default() -> Self {
        Self::new(GestureConfig::default())
    }
}

impl GestureMachine {
    #[must_use]
    pub fn new(config: GestureConfig) -> Self {
        Self {
            config,
            phase: SwipePhase::Inert,
            accum: (0.0, 0.0),
            locked_direction: None,
            speed_sum: 0.0,
            speed_points: 0,
            pinch_fingers: 0,
            pinch_scale: 1.0,
            pinch_active: false,
        }
    }

    #[must_use]
    pub fn is_tracking(&self) -> bool {
        self.phase != SwipePhase::Inert || self.pinch_active
    }

    fn reset_swipe(&mut self) {
        self.phase = SwipePhase::Inert;
        self.accum = (0.0, 0.0);
        self.locked_direction = None;
        self.speed_sum = 0.0;
        self.speed_points = 0;
    }

    fn along(&self, direction: &str) -> f64 {
        let (ax, ay) = self.accum;
        match direction {
            "left" => -ax,
            "right" => ax,
            "up" => -ay,
            _ => ay,
        }
    }

    fn dominant_direction(&self) -> &'static str {
        let (ax, ay) = self.accum;
        if ax.abs() >= ay.abs() {
            if ax < 0.0 {
                "left"
            } else {
                "right"
            }
        } else if ay < 0.0 {
            "up"
        } else {
            "down"
        }
    }

    fn effective(&self, direction: &str) -> f64 {
        let along = self.along(direction);
        if self.config.direction_lock
            && let Some(locked) = self.locked_direction
            && locked == direction
            && along < 0.0
        {
            return 0.0;
        }
        along
    }

    pub fn handle(&mut self, event: GestureEvent) -> GestureIntent {
        match event {
            GestureEvent::SwipeBegin { fingers } => {
                self.reset_swipe();
                self.phase = if self.config.swipe_fingers.contains(&fingers) {
                    SwipePhase::Undecided
                } else {
                    SwipePhase::Inert
                };
                GestureIntent::None
            }
            GestureEvent::SwipeUpdate { dx, dy } => {
                if self.phase == SwipePhase::Inert {
                    return GestureIntent::None;
                }
                let (dx, dy) = if self.config.invert {
                    (-dx, -dy)
                } else {
                    (dx, dy)
                };
                self.speed_sum += dx.abs() + dy.abs();
                self.speed_points += 1;
                self.accum.0 += dx;
                self.accum.1 += dy;
                if self.phase == SwipePhase::Undecided {
                    let dominant = self.accum.0.abs().max(self.accum.1.abs());
                    if dominant < self.config.activation_delta {
                        return GestureIntent::None;
                    }
                    let dir = self.dominant_direction();
                    self.phase = SwipePhase::Active { direction: dir };
                }
                let SwipePhase::Active { direction } = self.phase else {
                    return GestureIntent::None;
                };
                if self.config.direction_lock
                    && self.locked_direction.is_none()
                    && self.along(direction).abs() > self.config.direction_lock_threshold
                {
                    self.locked_direction = Some(direction);
                }
                let progress =
                    (self.effective(direction) / self.config.swipe_distance).clamp(0.0, 1.0);
                GestureIntent::Progress {
                    progress,
                    direction,
                }
            }
            GestureEvent::SwipeEnd { cancelled, velocity } => {
                let phase = self.phase;
                let accum = self.accum;
                let avg_speed = if velocity > 0.0 {
                    velocity
                } else if self.speed_points > 0 {
                    self.speed_sum / f64::from(self.speed_points)
                } else {
                    0.0
                };
                let locked = self.locked_direction;
                let SwipePhase::Active { direction } = phase else {
                    self.reset_swipe();
                    return if cancelled {
                        GestureIntent::Cancelled
                    } else {
                        GestureIntent::None
                    };
                };
                if cancelled || accum == (0.0, 0.0) {
                    self.reset_swipe();
                    return GestureIntent::Cancelled;
                }
                let along = self.along(direction);
                self.reset_swipe();

                let effective = if self.config.direction_lock && locked == Some(direction) && along < 0.0
                {
                    0.0
                } else {
                    along
                };
                if effective.abs() < self.config.dead_delta || effective <= 0.0 {
                    return GestureIntent::Cancelled;
                }
                let forced = self.config.min_speed_to_force > 0.0
                    && avg_speed >= self.config.min_speed_to_force;
                let committed =
                    effective >= self.config.swipe_distance * self.config.cancel_ratio || forced;
                if !committed {
                    return GestureIntent::Cancelled;
                }
                GestureIntent::WorkspaceSwitch {
                    delta: match direction {
                        "left" | "up" => "next",
                        _ => "prev",
                    },
                }
            }
            GestureEvent::PinchBegin { fingers } => {
                self.pinch_fingers = fingers;
                self.pinch_scale = 1.0;
                self.pinch_active = self.config.pinch_fingers.contains(&fingers);
                GestureIntent::None
            }
            GestureEvent::PinchUpdate { scale } => {
                if !self.pinch_active {
                    return GestureIntent::None;
                }
                self.pinch_scale = scale;
                GestureIntent::PinchProgress { scale }
            }
            GestureEvent::PinchEnd { cancelled } => {
                let active = self.pinch_active;
                let scale = self.pinch_scale;
                self.pinch_active = false;
                self.pinch_fingers = 0;
                self.pinch_scale = 1.0;
                if cancelled || !active {
                    return GestureIntent::Cancelled;
                }
                if (scale - 1.0).abs() >= self.config.pinch_activation {
                    GestureIntent::OverviewToggle
                } else {
                    GestureIntent::None
                }
            }
            GestureEvent::HoldBegin { fingers } => {
                if self.config.hold_fingers.contains(&fingers) {
                    GestureIntent::OverviewToggle
                } else {
                    GestureIntent::None
                }
            }
            GestureEvent::HoldEnd { .. } => GestureIntent::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Mouse,
    Touchpad,
    Unknown,
}

#[must_use]
pub fn classify_device(name: &str, has_pointer: bool, has_gesture: bool) -> DeviceKind {
    if has_pointer && has_gesture {
        return DeviceKind::Touchpad;
    }
    let lower = name.to_ascii_lowercase();
    if has_pointer
        && (lower.contains("touchpad")
            || lower.contains("trackpad")
            || lower.contains("synaptics"))
    {
        return DeviceKind::Touchpad;
    }
    if has_pointer {
        DeviceKind::Mouse
    } else {
        DeviceKind::Unknown
    }
}

#[derive(Clone, Copy, Debug)]
pub struct InputSpeedSettings {
    pub cursor_accel_speed: f64,
    pub cursor_accel_enabled: bool,
    pub scroll_speed: f64,
    pub touchpad_accel_speed: Option<f64>,
    pub touchpad_accel_enabled: Option<bool>,
    pub touchpad_scroll_speed: Option<f64>,
}

impl Default for InputSpeedSettings {
    fn default() -> Self {
        Self {
            cursor_accel_speed: 0.0,
            cursor_accel_enabled: false,
            scroll_speed: 1.0,
            touchpad_accel_speed: None,
            touchpad_accel_enabled: None,
            touchpad_scroll_speed: None,
        }
    }
}

impl InputSpeedSettings {

    #[must_use]
    pub const fn legacy_from_plain(
        cursor_accel_speed: f64,
        cursor_accel_enabled: bool,
        scroll_speed: f64,
        touchpad_accel_speed: f64,
        touchpad_accel_enabled: bool,
        touchpad_scroll_speed: f64,
    ) -> Self {
        Self {
            cursor_accel_speed,
            cursor_accel_enabled,
            scroll_speed,
            touchpad_accel_speed: Some(touchpad_accel_speed),
            touchpad_accel_enabled: Some(touchpad_accel_enabled),
            touchpad_scroll_speed: Some(touchpad_scroll_speed),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedSpeeds {
    pub accel_speed: f64,
    pub accel_enabled: bool,
    pub scroll_speed: f64,
}

#[must_use]
pub fn resolve_speeds(kind: DeviceKind, s: &InputSpeedSettings) -> ResolvedSpeeds {
    let (accel, enabled, scroll) = if kind == DeviceKind::Touchpad {
        (
            s.touchpad_accel_speed.unwrap_or(s.cursor_accel_speed),
            s.touchpad_accel_enabled
                .unwrap_or(s.cursor_accel_enabled),
            s.touchpad_scroll_speed.unwrap_or(s.scroll_speed),
        )
    } else {
        (s.cursor_accel_speed, s.cursor_accel_enabled, s.scroll_speed)
    };
    ResolvedSpeeds {
        accel_speed: if accel.is_finite() {
            accel.clamp(-1.0, 1.0)
        } else {
            0.0
        },
        accel_enabled: enabled,
        scroll_speed: if scroll.is_finite() {
            scroll.clamp(0.1, 4.0)
        } else {
            1.0
        },
    }
}

#[must_use]
pub const fn use_flat_profile(resolved: &ResolvedSpeeds, env_flat: bool) -> bool {
    !resolved.accel_enabled || env_flat
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> FocusContext {
        FocusContext::default()
    }

    #[test]
    fn follow_mouse_int_roundtrip() {
        for (v, m) in [
            (0, FollowMouse::Off),
            (1, FollowMouse::Follow),
            (2, FollowMouse::Detached),
            (3, FollowMouse::Separate),
        ] {
            assert_eq!(FollowMouse::from_hyprland_int(v), Some(m));
            assert_eq!(m.to_hyprland_int(), v);
        }
        assert_eq!(FollowMouse::from_hyprland_int(4), None);
        assert_eq!(FollowMouse::from_hyprland_int(-1), None);
    }

    #[test]
    fn kit_focus_mode_mapping() {
        assert_eq!(
            FollowMouse::from_kit_focus_mode("hover"),
            FollowMouse::Follow
        );
        assert_eq!(
            FollowMouse::from_kit_focus_mode("click"),
            FollowMouse::Detached
        );
        assert_eq!(
            FollowMouse::from_kit_focus_mode("anything"),
            FollowMouse::Detached
        );
    }

    #[test]
    fn hover_focuses_only_in_follow_mode() {
        let cur: &str = "a";
        let hov: &str = "b";
        type P = PointerFocusEventKind;
        assert_eq!(
            FocusFollowsMousePolicy::decide(FollowMouse::Follow, P::Hover, Some(&cur), Some(&hov), ctx()),
            FocusAction::FocusNoRaise
        );
        for mode in [FollowMouse::Off, FollowMouse::Detached, FollowMouse::Separate] {
            assert_eq!(
                FocusFollowsMousePolicy::decide(mode, P::Hover, Some(&cur), Some(&hov), ctx()),
                FocusAction::Keep,
                "{mode:?} hover must not focus"
            );
        }

        assert_eq!(
            FocusFollowsMousePolicy::decide(FollowMouse::Follow, P::Hover, Some(&cur), Some(&cur), ctx()),
            FocusAction::Keep
        );
        assert_eq!(
            FocusFollowsMousePolicy::decide(FollowMouse::Follow, P::Hover, Some(&cur), None, ctx()),
            FocusAction::Keep
        );
        assert_eq!(
            FocusFollowsMousePolicy::decide(FollowMouse::Follow, P::Release, Some(&cur), Some(&hov), ctx()),
            FocusAction::Keep
        );
    }

    #[test]
    fn hover_raise_only_with_hyprland_parity_flag() {
        let (a, b): (&str, &str) = ("a", "b");
        let c = FocusContext {
            raise_on_hover: true,
            ..ctx()
        };
        assert_eq!(
            FocusFollowsMousePolicy::decide(
                FollowMouse::Follow,
                PointerFocusEventKind::Hover,
                Some(&a),
                Some(&b),
                c
            ),
            FocusAction::Focus { raise: true }
        );
    }

    #[test]
    fn float_switch_override_focuses_in_off_and_detached_not_separate() {
        let (a, b): (&str, &str) = ("a", "b");
        let c = FocusContext {
            floating_class_change: true,
            ..ctx()
        };
        type P = PointerFocusEventKind;
        for mode in [FollowMouse::Off, FollowMouse::Detached] {
            assert_eq!(
                FocusFollowsMousePolicy::decide(mode, P::Hover, Some(&a), Some(&b), c),
                FocusAction::FocusNoRaise,
                "{mode:?}"
            );
        }
        assert_eq!(
            FocusFollowsMousePolicy::decide(FollowMouse::Separate, P::Hover, Some(&a), Some(&b), c),
            FocusAction::Keep
        );
    }

    #[test]
    fn press_focuses_and_raises_except_separate() {
        let (a, b): (&str, &str) = ("a", "b");
        type P = PointerFocusEventKind;
        for mode in [FollowMouse::Off, FollowMouse::Follow, FollowMouse::Detached] {
            assert_eq!(
                FocusFollowsMousePolicy::decide(mode, P::Press, Some(&a), Some(&b), ctx()),
                FocusAction::Focus { raise: true },
                "{mode:?}"
            );
        }
        assert_eq!(
            FocusFollowsMousePolicy::decide(FollowMouse::Separate, P::Press, Some(&a), Some(&b), ctx()),
            FocusAction::Keep
        );

        assert_eq!(
            FocusFollowsMousePolicy::decide(FollowMouse::Detached, P::Press, Some(&a), None, ctx()),
            FocusAction::Clear
        );
        assert_eq!(
            FocusFollowsMousePolicy::decide(FollowMouse::Separate, P::Press, Some(&a), None, ctx()),
            FocusAction::Keep
        );

        assert_eq!(
            FocusFollowsMousePolicy::decide(FollowMouse::Follow, P::Press, Some(&a), Some(&a), ctx()),
            FocusAction::Keep
        );
    }

    #[test]
    fn pointer_focus_follows_hover_by_mode() {
        assert!(!FollowMouse::Off.pointer_follows_hover(false));
        assert!(FollowMouse::Off.pointer_follows_hover(true));
        for m in [FollowMouse::Follow, FollowMouse::Detached, FollowMouse::Separate] {
            assert!(m.pointer_follows_hover(false), "{m:?}");
        }
    }

    #[test]
    fn bind_flag_names_and_validation() {
        assert_eq!(
            BindFlags::from_lua_name("repeating"),
            Some(BindFlags::REPEAT)
        );
        assert_eq!(BindFlags::from_lua_name("locked"), Some(BindFlags::LOCKED));
        assert_eq!(BindFlags::from_lua_name("nope"), None);

        assert!(BindFlags::validate(BindFlags::RELEASE | BindFlags::REPEAT).is_err());
        assert!(BindFlags::validate(BindFlags::LONG_PRESS | BindFlags::REPEAT).is_err());
        assert!(BindFlags::validate(BindFlags::MOUSE | BindFlags::LOCKED).is_err());
        assert!(BindFlags::validate(BindFlags::CLICK | BindFlags::DRAG).is_err());
        assert!(BindFlags::validate(
            BindFlags::LOCKED | BindFlags::REPEAT | BindFlags::IGNORE_MODS
        )
        .is_ok());

        assert!(BindFlags::CLICK.normalized().contains(BindFlags::RELEASE));
        assert!(BindFlags::DRAG.normalized().contains(BindFlags::RELEASE));
        assert!(BindFlags::NON_CONSUMING.passes_event_through());
        assert!(BindFlags::TRANSPARENT.passes_event_through());
        assert!(!BindFlags::LOCKED.passes_event_through());
    }

    #[test]
    fn bind_fires_gates() {
        type T = KeyTrigger;

        assert!(bind_fires(BindFlags::default(), T::Press, false, false));
        assert!(!bind_fires(BindFlags::default(), T::Repeat, false, false));
        assert!(!bind_fires(BindFlags::default(), T::Release, false, false));

        assert!(bind_fires(BindFlags::REPEAT, T::Press, false, false));
        assert!(bind_fires(BindFlags::REPEAT, T::Repeat, false, false));

        assert!(!bind_fires(BindFlags::RELEASE, T::Press, false, false));
        assert!(bind_fires(BindFlags::RELEASE, T::Release, false, false));
        assert!(bind_fires(BindFlags::CLICK, T::Release, false, false));

        assert!(!bind_fires(BindFlags::default(), T::Press, true, false));
        assert!(bind_fires(BindFlags::LOCKED, T::Press, true, false));

        assert!(!bind_fires(BindFlags::default(), T::Press, false, true));
        assert!(bind_fires(BindFlags::DONT_INHIBIT, T::Press, false, true));

        assert!(!bind_fires(BindFlags::MOUSE, T::Press, false, false));

        assert!(mods_match(MOD_SUPER, MOD_SUPER | MOD_SHIFT, BindFlags::IGNORE_MODS));
        assert!(!mods_match(MOD_SUPER, MOD_SUPER | MOD_SHIFT, BindFlags::default()));
        assert!(mods_match(MOD_SUPER, MOD_SUPER, BindFlags::default()));
    }

    fn spec(mods: u32, key: &str, submap: &str) -> BindSpec {
        BindSpec {
            mods,
            key: key.into(),
            flags: BindFlags::default(),
            action: format!("act-{key}"),
            description: None,
            submap: submap.into(),
        }
    }

    #[test]
    fn submap_push_unknown_and_reset_names() {
        let mut st = SubmapStack::default();
        assert_eq!(
            st.push("resize"),
            Err(SubmapError::Unknown("resize".into()))
        );
        st.define(SubmapDef {
            name: "resize".into(),
            reset: Some("arrange".into()),
            exit_after_action: true,
        });
        st.push("resize").unwrap();
        assert_eq!(st.active(), Some("resize"));
        st.set("reset").unwrap();
        assert!(st.is_empty());
        st.push("resize").unwrap();
        st.set("").unwrap();
        assert!(st.is_empty());
    }

    #[test]
    fn submap_lookup_order_and_fallthrough() {
        let mut binds = vec![
            spec(MOD_SUPER, "q", ""),
            spec(0, "h", "resize"),
            spec(MOD_SUPER, "h", ""),
        ];
        binds[0].flags = BindFlags::SUBMAP_UNIVERSAL;
        let mut st = SubmapStack::default();
        st.define(SubmapDef {
            name: "resize".into(),
            reset: None,
            exit_after_action: false,
        });

        assert_eq!(st.lookup(&binds, MOD_SUPER, "h").unwrap().spec.action, "act-h");
        st.push("resize").unwrap();

        let hit = st.lookup(&binds, 0, "h").unwrap();
        assert!(hit.from_active_submap);

        let hit = st.lookup(&binds, MOD_SUPER, "q").unwrap();
        assert!(!hit.from_active_submap);

        assert!(st.lookup(&binds, MOD_SUPER, "h").is_none());

        st.base_fallthrough = true;
        assert!(st.lookup(&binds, MOD_SUPER, "h").is_some());

        assert_eq!(st.escape_exits("Escape"), Some("resize".into()));
        assert!(st.is_empty());
        assert_eq!(st.escape_exits("Escape"), None);
    }

    #[test]
    fn submap_exit_after_action_returns_reset() {
        let binds = vec![spec(0, "h", "resize")];
        let mut st = SubmapStack::default();
        st.define(SubmapDef {
            name: "resize".into(),
            reset: Some("arrange".into()),
            exit_after_action: true,
        });
        st.push("resize").unwrap();
        let hit = st.lookup(&binds, 0, "h").unwrap();
        let out = st.on_action_fired(&hit);
        assert_eq!(out.popped.as_deref(), Some("resize"));
        assert_eq!(out.reset_dispatcher.as_deref(), Some("arrange"));
        assert!(st.is_empty());
    }

    fn swipe_left(m: &mut GestureMachine, total: f64, velocity: f64) -> GestureIntent {
        m.handle(GestureEvent::SwipeBegin { fingers: 3 });

        for _ in 0..10 {
            m.handle(GestureEvent::SwipeUpdate {
                dx: -total / 10.0,
                dy: 0.0,
            });
        }
        m.handle(GestureEvent::SwipeEnd {
            cancelled: false,
            velocity,
        })
    }

    #[test]
    fn gesture_activation_and_progress() {
        let mut m = GestureMachine::default();
        m.handle(GestureEvent::SwipeBegin { fingers: 3 });

        assert_eq!(
            m.handle(GestureEvent::SwipeUpdate { dx: -3.0, dy: 0.0 }),
            GestureIntent::None
        );
        let intent = m.handle(GestureEvent::SwipeUpdate { dx: -147.0, dy: 0.0 });
        assert_eq!(
            intent,
            GestureIntent::Progress {
                progress: 0.5,
                direction: "left"
            }
        );

        assert_eq!(
            m.handle(GestureEvent::SwipeEnd {
                cancelled: false,
                velocity: 0.0
            }),
            GestureIntent::WorkspaceSwitch { delta: "next" }
        );
    }

    #[test]
    fn gesture_commit_cancel_and_direction() {

        let mut m = GestureMachine::default();
        assert_eq!(
            swipe_left(&mut m, 200.0, 0.0),
            GestureIntent::WorkspaceSwitch { delta: "next" }
        );
        m.handle(GestureEvent::SwipeBegin { fingers: 4 });
        m.handle(GestureEvent::SwipeUpdate { dx: 200.0, dy: 0.0 });
        assert_eq!(
            m.handle(GestureEvent::SwipeEnd {
                cancelled: false,
                velocity: 0.0
            }),
            GestureIntent::WorkspaceSwitch { delta: "prev" }
        );

        assert_eq!(swipe_left(&mut m, 100.0, 0.0), GestureIntent::Cancelled);

        m.handle(GestureEvent::SwipeBegin { fingers: 3 });
        m.handle(GestureEvent::SwipeUpdate { dx: -250.0, dy: 0.0 });
        assert_eq!(
            m.handle(GestureEvent::SwipeEnd {
                cancelled: true,
                velocity: 0.0
            }),
            GestureIntent::Cancelled
        );

        assert_eq!(
            {
                m.handle(GestureEvent::SwipeBegin { fingers: 2 });
                m.handle(GestureEvent::SwipeUpdate { dx: -250.0, dy: 0.0 });
                m.handle(GestureEvent::SwipeEnd {
                    cancelled: false,
                    velocity: 0.0
                })
            },
            GestureIntent::None
        );
    }

    #[test]
    fn gesture_speed_force_and_dead_delta() {
        let mut m = GestureMachine::default();

        assert_eq!(
            swipe_left(&mut m, 60.0, 40.0),
            GestureIntent::WorkspaceSwitch { delta: "next" }
        );

        assert_eq!(swipe_left(&mut m, 1.5, 999.0), GestureIntent::None);

        let mut m3 = GestureMachine::new(GestureConfig {
            activation_delta: 0.0,
            ..GestureConfig::default()
        });
        assert_eq!(swipe_left(&mut m3, 1.5, 999.0), GestureIntent::Cancelled);

        let mut m2 = GestureMachine::new(GestureConfig {
            min_speed_to_force: 0.0,
            ..GestureConfig::default()
        });
        assert_eq!(swipe_left(&mut m2, 60.0, 999.0), GestureIntent::Cancelled);
    }

    #[test]
    fn gesture_direction_lock_zeroes_reversal() {
        let mut m = GestureMachine::default();
        m.handle(GestureEvent::SwipeBegin { fingers: 3 });
        m.handle(GestureEvent::SwipeUpdate { dx: -50.0, dy: 0.0 });
        let intent = m.handle(GestureEvent::SwipeUpdate { dx: 120.0, dy: 0.0 });
        assert_eq!(
            intent,
            GestureIntent::Progress {
                progress: 0.0,
                direction: "left"
            }
        );
        assert_eq!(
            m.handle(GestureEvent::SwipeEnd {
                cancelled: false,
                velocity: 0.0
            }),
            GestureIntent::Cancelled
        );

        let mut m2 = GestureMachine::new(GestureConfig {
            direction_lock: false,
            ..GestureConfig::default()
        });
        m2.handle(GestureEvent::SwipeBegin { fingers: 3 });
        m2.handle(GestureEvent::SwipeUpdate { dx: -50.0, dy: 0.0 });
        m2.handle(GestureEvent::SwipeUpdate { dx: 120.0, dy: 0.0 });

        assert_eq!(
            m2.handle(GestureEvent::SwipeEnd {
                cancelled: false,
                velocity: 0.0
            }),
            GestureIntent::Cancelled
        );
    }

    #[test]
    fn gesture_pinch_and_hold() {
        let mut m = GestureMachine::default();
        m.handle(GestureEvent::PinchBegin { fingers: 3 });
        assert_eq!(
            m.handle(GestureEvent::PinchUpdate { scale: 1.05 }),
            GestureIntent::PinchProgress { scale: 1.05 }
        );

        assert_eq!(
            m.handle(GestureEvent::PinchEnd { cancelled: false }),
            GestureIntent::None
        );
        m.handle(GestureEvent::PinchBegin { fingers: 3 });
        m.handle(GestureEvent::PinchUpdate { scale: 0.7 });
        assert_eq!(
            m.handle(GestureEvent::PinchEnd { cancelled: false }),
            GestureIntent::OverviewToggle
        );

        m.handle(GestureEvent::PinchBegin { fingers: 3 });
        m.handle(GestureEvent::PinchUpdate { scale: 0.5 });
        assert_eq!(
            m.handle(GestureEvent::PinchEnd { cancelled: true }),
            GestureIntent::Cancelled
        );

        assert_eq!(
            m.handle(GestureEvent::HoldBegin { fingers: 3 }),
            GestureIntent::OverviewToggle
        );
        assert_eq!(
            m.handle(GestureEvent::HoldBegin { fingers: 2 }),
            GestureIntent::None
        );
    }

    #[test]
    fn gesture_invert_flips_direction() {
        let mut m = GestureMachine::new(GestureConfig {
            invert: true,
            ..GestureConfig::default()
        });

        assert_eq!(
            swipe_left(&mut m, 200.0, 0.0),
            GestureIntent::WorkspaceSwitch { delta: "prev" }
        );
    }

    #[test]
    fn classify_device_mirrors_drm_heuristic() {
        assert_eq!(classify_device("whatever", true, true), DeviceKind::Touchpad);
        assert_eq!(
            classify_device("Elan Touchpad", true, false),
            DeviceKind::Touchpad
        );
        assert_eq!(
            classify_device("Synaptics TMxxxx", true, false),
            DeviceKind::Touchpad
        );
        assert_eq!(classify_device("Logitech Mouse", true, false), DeviceKind::Mouse);
        assert_eq!(classify_device("Keyboard", false, false), DeviceKind::Unknown);
    }

    #[test]
    fn touchpad_falls_back_to_mouse_values_when_unset() {
        let s = InputSpeedSettings {
            cursor_accel_speed: 0.3,
            cursor_accel_enabled: true,
            scroll_speed: 2.0,
            ..InputSpeedSettings::default()
        };
        let r = resolve_speeds(DeviceKind::Touchpad, &s);
        assert_eq!(r.accel_speed, 0.3);
        assert!(r.accel_enabled);
        assert_eq!(r.scroll_speed, 2.0);

        let s2 = InputSpeedSettings {
            touchpad_accel_speed: Some(-0.2),
            touchpad_scroll_speed: Some(0.5),
            touchpad_accel_enabled: Some(false),
            ..s
        };
        let r = resolve_speeds(DeviceKind::Touchpad, &s2);
        assert_eq!((r.accel_speed, r.accel_enabled, r.scroll_speed), (-0.2, false, 0.5));
        let r = resolve_speeds(DeviceKind::Mouse, &s2);
        assert_eq!((r.accel_speed, r.accel_enabled, r.scroll_speed), (0.3, true, 2.0));
    }

    #[test]
    fn resolved_speeds_sanitize_like_settings() {
        let s = InputSpeedSettings {
            cursor_accel_speed: 5.0,
            scroll_speed: 0.0,
            ..InputSpeedSettings::default()
        };
        let r = resolve_speeds(DeviceKind::Mouse, &s);
        assert_eq!(r.accel_speed, 1.0);
        assert_eq!(r.scroll_speed, 0.1);
        let s = InputSpeedSettings {
            cursor_accel_speed: f64::NAN,
            scroll_speed: f64::INFINITY,
            ..InputSpeedSettings::default()
        };
        let r = resolve_speeds(DeviceKind::Mouse, &s);
        assert_eq!(r.accel_speed, 0.0);
        assert_eq!(r.scroll_speed, 1.0);
    }

    #[test]
    fn legacy_plain_fields_preserve_current_behavior() {

        let s = InputSpeedSettings::legacy_from_plain(0.3, true, 2.0, 0.0, false, 1.0);
        let r = resolve_speeds(DeviceKind::Touchpad, &s);
        assert_eq!((r.accel_speed, r.accel_enabled, r.scroll_speed), (0.0, false, 1.0));
        assert!(use_flat_profile(&r, false));
        let r = resolve_speeds(
            DeviceKind::Mouse,
            &InputSpeedSettings::legacy_from_plain(0.3, true, 2.0, 0.0, false, 1.0),
        );
        assert!(!use_flat_profile(&r, false));
        assert!(use_flat_profile(&r, true));
    }
}
