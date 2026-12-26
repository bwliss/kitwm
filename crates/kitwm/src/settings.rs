//! Runtime settings supplied by the Python configuration.

use serde::{Deserialize, Serialize};

pub(crate) mod rgb {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum AnyRgb {
        Three([f32; 3]),
        Four([f32; 4]),
    }

    pub fn serialize<S: Serializer>(color: &[f32; 3], serializer: S) -> Result<S::Ok, S::Error> {
        color.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[f32; 3], D::Error> {
        Ok(match AnyRgb::deserialize(deserializer)? {
            AnyRgb::Three(color) => color,
            AnyRgb::Four(color) => [color[0], color[1], color[2]],
        })
    }

    pub mod list {
        use super::AnyRgb;
        use serde::{Deserialize, Deserializer, Serialize, Serializer};

        pub fn serialize<S: Serializer>(
            colors: &[[f32; 3]],
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            colors.serialize(serializer)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Vec<[f32; 3]>, D::Error> {
            Ok(Vec::<AnyRgb>::deserialize(deserializer)?
                .into_iter()
                .map(|color| match color {
                    AnyRgb::Three(color) => color,
                    AnyRgb::Four(color) => [color[0], color[1], color[2]],
                })
                .collect())
        }
    }

    pub mod list_option {
        use super::AnyRgb;
        use serde::{Deserialize, Deserializer, Serialize, Serializer};

        pub fn serialize<S: Serializer>(
            colors: &Option<Vec<[f32; 3]>>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            colors.serialize(serializer)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Vec<[f32; 3]>>, D::Error> {
            Ok(
                Option::<Vec<AnyRgb>>::deserialize(deserializer)?.map(|colors| {
                    colors
                        .into_iter()
                        .map(|color| match color {
                            AnyRgb::Three(color) => color,
                            AnyRgb::Four(color) => [color[0], color[1], color[2]],
                        })
                        .collect()
                }),
            )
        }
    }

    pub mod option {
        use super::AnyRgb;
        use serde::{Deserialize, Deserializer, Serialize, Serializer};

        pub fn serialize<S: Serializer>(
            color: &Option<[f32; 3]>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            color.serialize(serializer)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<[f32; 3]>, D::Error> {
            Ok(
                Option::<AnyRgb>::deserialize(deserializer)?.map(|color| match color {
                    AnyRgb::Three(color) => color,
                    AnyRgb::Four(color) => [color[0], color[1], color[2]],
                }),
            )
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {

    pub gap_inner_horizontal: i32,

    pub gap_inner_vertical: i32,

    pub gap_outer_horizontal: i32,

    pub gap_outer_vertical: i32,

    pub border_radius: i32,

    pub border_width: i32,

    pub border_enabled: bool,

    #[serde(with = "rgb")]
    pub border_color: [f32; 3],

    pub border_opacity: f32,

    #[serde(with = "rgb")]
    pub border_color_unfocused: [f32; 3],

    pub border_opacity_unfocused: f32,

    #[serde(with = "rgb::list")]
    pub border_gradient: Vec<[f32; 3]>,

    #[serde(with = "rgb::list")]
    pub border_gradient_unfocused: Vec<[f32; 3]>,

    pub border_angle: f32,

    pub border_include_titlebar: bool,

    pub active_opacity: f32,

    pub inactive_opacity: f32,

    pub shadow: Shadow,

    pub maximized: Maximized,

    pub maximized_padding: i32,

    pub wallpaper: Option<String>,

    pub layout: String,

    pub master_count: u32,

    pub master_factor: f64,

    pub new_is_master: bool,

    pub smart_gaps: bool,

    pub workspace_count: u32,

    pub scale: Option<f64>,

    pub icon_theme_priority: Vec<String>,

    pub hdr: bool,

    pub icon_overrides: std::collections::HashMap<String, String>,

    pub window_opacity: std::collections::HashMap<String, f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Shadow {

    pub enabled: bool,

    pub blur: f32,

    pub offset_x: f32,

    pub offset_y: f32,

    #[serde(with = "rgb")]
    pub color: [f32; 3],

    pub opacity: f32,
}

impl Default for Shadow {
    fn default() -> Self {
        Self {
            enabled: true,
            blur: 16.0,
            offset_x: 0.0,
            offset_y: 4.0,
            color: [0.0, 0.0, 0.0],
            opacity: 0.35,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Maximized {

    pub shadow_enabled: bool,

    pub shadow_blur: f32,

    pub shadow_offset_x: f32,

    pub shadow_offset_y: f32,

    #[serde(with = "rgb")]
    pub shadow_color: [f32; 3],

    pub shadow_opacity: f32,

    pub border_enabled: bool,

    pub border_width: i32,

    pub border_radius: i32,

    #[serde(with = "rgb")]
    pub border_color: [f32; 3],

    pub border_opacity: f32,

    #[serde(with = "rgb")]
    pub border_color_unfocused: [f32; 3],

    pub border_opacity_unfocused: f32,

    #[serde(with = "rgb::list")]
    pub border_gradient: Vec<[f32; 3]>,

    #[serde(with = "rgb::list")]
    pub border_gradient_unfocused: Vec<[f32; 3]>,

    pub border_angle: f32,

    pub border_include_titlebar: bool,

    pub radius_enabled: bool,

    pub radius: i32,
}

impl Default for Maximized {
    fn default() -> Self {
        Self {
            shadow_enabled: false,
            shadow_blur: 24.0,
            shadow_offset_x: 0.0,
            shadow_offset_y: 6.0,
            shadow_color: [0.0, 0.0, 0.0],
            shadow_opacity: 0.45,
            border_enabled: false,
            border_width: 2,
            border_radius: 0,
            border_color: [0.45, 0.78, 0.69],
            border_opacity: 1.0,
            border_color_unfocused: [0.2, 0.2, 0.2],
            border_opacity_unfocused: 0.6,
            border_gradient: Vec::new(),
            border_gradient_unfocused: Vec::new(),
            border_angle: 45.0,
            border_include_titlebar: true,
            radius_enabled: false,
            radius: 0,
        }
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            gap_inner_horizontal: 10,
            gap_inner_vertical: 10,
            gap_outer_horizontal: 10,
            gap_outer_vertical: 10,
            border_radius: 12,
            border_width: 1,
            border_enabled: true,
            border_color: [0.45, 0.78, 0.69],
            border_opacity: 1.0,
            border_color_unfocused: [0.2, 0.2, 0.2],
            border_opacity_unfocused: 0.6,
            border_gradient: Vec::new(),
            border_gradient_unfocused: Vec::new(),
            border_angle: 45.0,
            border_include_titlebar: true,
            active_opacity: 1.0,
            inactive_opacity: 0.97,
            shadow: Shadow::default(),
            maximized: Maximized::default(),
            maximized_padding: 8,
            wallpaper: None,
            layout: "floating".into(),
            master_count: 1,
            master_factor: 0.55,
            new_is_master: true,
            smart_gaps: false,
            workspace_count: 10,
            scale: None,
            icon_theme_priority: Vec::new(),
            hdr: false,
            icon_overrides: std::collections::HashMap::new(),
            window_opacity: std::collections::HashMap::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Cursor {

    pub theme: String,

    pub size: u32,
}

impl Default for Cursor {
    fn default() -> Self {
        Self {
            theme: std::env::var("XCURSOR_THEME").unwrap_or_else(|_| "aosp-cursors".into()),
            size: std::env::var("XCURSOR_SIZE")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(24),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Genie {

    pub fold_ms: u64,

    pub unfold_ms: u64,

    pub lead: f32,

    pub trail: f32,

    pub absorb: f32,

    pub curvature: f32,

    pub tail_fade: f32,
}

impl Default for Genie {
    fn default() -> Self {
        Self {
            fold_ms: 420,
            unfold_ms: 300,
            lead: 0.58,
            trail: 0.38,
            absorb: 0.60,
            curvature: 0.85,
            tail_fade: 0.28,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Input {

    pub resize_edges: Vec<String>,

    pub resize_margin: i32,

    pub focus_mode: String,

    pub cursor_accel_speed: f64,

    pub scroll_speed: f64,

    pub cursor_accel_enabled: bool,

    pub touchpad_accel_speed: f64,

    pub touchpad_scroll_speed: f64,

    pub xkb_layout: String,

    pub xkb_variant: String,

    pub xkb_options: String,

    pub repeat_rate: u32,

    pub repeat_delay: u32,

    pub numlock_by_default: bool,

    pub natural_scroll: bool,

    pub gesture_reverse: bool,

    pub left_handed: bool,

    pub tap_to_click: bool,

    pub disable_while_typing: bool,

    pub focus_on_activate: bool,
}

impl Default for Input {
    fn default() -> Self {
        Self {
            resize_edges: [
                "left",
                "right",
                "top",
                "bottom",
                "top-left",
                "top-right",
                "bottom-left",
                "bottom-right",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            resize_margin: 8,
            focus_mode: "click".to_string(),
            cursor_accel_speed: 0.0,
            scroll_speed: 1.0,
            cursor_accel_enabled: false,
            touchpad_accel_speed: 0.0,
            touchpad_scroll_speed: 1.0,
            xkb_layout: std::env::var("XKB_DEFAULT_LAYOUT")
                .unwrap_or_else(|_| "us".to_string()),
            xkb_variant: std::env::var("XKB_DEFAULT_VARIANT").unwrap_or_default(),
            xkb_options: std::env::var("XKB_DEFAULT_OPTIONS").unwrap_or_default(),
            repeat_rate: 25,
            repeat_delay: 600,
            numlock_by_default: false,
            natural_scroll: false,
            gesture_reverse: false,
            left_handed: false,
            tap_to_click: false,
            disable_while_typing: false,
            focus_on_activate: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpringSpec {

    #[serde(default = "default_spring_stiffness")]
    pub stiffness: f32,

    #[serde(default = "default_spring_damping")]
    pub damping: f32,

    #[serde(default = "default_spring_mass")]
    pub mass: f32,
}

fn default_spring_stiffness() -> f32 {
    190.0
}

fn default_spring_damping() -> f32 {
    21.0
}

fn default_spring_mass() -> f32 {
    1.0
}

impl Default for SpringSpec {
    fn default() -> Self {
        Self {
            stiffness: default_spring_stiffness(),
            damping: default_spring_damping(),
            mass: default_spring_mass(),
        }
    }
}

impl From<SpringSpec> for crate::anim_tree::SpringParams {
    fn from(spec: SpringSpec) -> Self {
        Self {
            stiffness: spec.stiffness,
            damping: spec.damping,
            mass: spec.mass,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Easing {

    Curve([f64; 4]),

    Spring(SpringSpec),
}

impl Easing {

    #[must_use]
    pub fn to_curve_kind(&self) -> crate::anim_tree::CurveKind {
        match self {
            Self::Curve(points) => crate::anim_tree::CurveKind::Bezier([
                points[0] as f32,
                points[1] as f32,
                points[2] as f32,
                points[3] as f32,
            ]),
            Self::Spring(spec) => {
                crate::anim_tree::CurveKind::Spring(crate::anim_tree::SpringParams::from(*spec))
            }
        }
    }

    #[must_use]
    pub const fn is_spring(&self) -> bool {
        matches!(self, Self::Spring(_))
    }
}

impl Default for Easing {
    fn default() -> Self {
        Self::Curve([0.05, 0.9, 0.1, 1.0])
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {

    pub genie: Genie,

    pub genie_enabled: bool,

    pub open_ms: u64,

    pub close_ms: u64,

    pub open_curve: Easing,

    pub close_curve: Easing,

    pub maximize_ms: u64,

    pub maximize_curve: Easing,

    pub move_ms: u64,

    pub move_curve: Easing,

    pub open_zoom: f32,

    pub close_zoom: f32,

    pub fade_in_ms: u64,
    pub fade_in_curve: Easing,

    pub fade_out_ms: u64,
    pub fade_out_curve: Easing,

    pub dim_amount: f32,

    pub dim_in_ms: u64,

    pub dim_in_curve: Easing,

    pub dim_out_ms: u64,

    pub dim_out_curve: Easing,

    pub fade_in_begin: f32,

    pub fade_out_begin: f32,

    pub blur_enabled: bool,

    pub blur_passes: u8,

    pub blur_radius: f64,

    pub blur_xray: bool,

    pub blur_downsample: bool,

    pub blur_layers: bool,

    pub blur_layer_xray: bool,

    pub blur_popups: bool,

    pub blur_noise: f32,

    pub blur_noise_mono: bool,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            genie: Genie::default(),
            genie_enabled: false,
            open_ms: 0,
            close_ms: 0,
            open_curve: Easing::Curve([0.05, 0.9, 0.1, 1.0]),
            close_curve: Easing::Curve([0.05, 0.9, 0.1, 1.0]),
            maximize_ms: 250,
            maximize_curve: Easing::Curve([0.25, 0.46, 0.45, 0.94]),
            move_ms: 0,
            move_curve: Easing::Curve([0.05, 0.7, 0.1, 1.0]),
            open_zoom: 0.85,
            close_zoom: 0.45,
            fade_in_ms: 0,
            fade_in_curve: Easing::Curve([0.05, 0.7, 0.1, 1.0]),
            fade_out_ms: 0,
            fade_in_begin: 0.0,
            fade_out_begin: 1.0,
            fade_out_curve: Easing::Curve([0.3, 0.0, 0.8, 0.15]),
            dim_amount: 0.0,
            dim_in_ms: 200,
            dim_in_curve: Easing::Curve([0.05, 0.7, 0.1, 1.0]),
            dim_out_ms: 200,
            dim_out_curve: Easing::Curve([0.05, 0.7, 0.1, 1.0]),
            blur_enabled: false,
            blur_passes: 3,
            blur_radius: 4.0,
            blur_xray: false,
            blur_downsample: true,
            blur_layers: false,
            blur_layer_xray: false,
            blur_popups: false,
            blur_noise: 0.0,
            blur_noise_mono: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Workspaces {

    pub transition: String,

    pub duration: u64,

    pub curve: Easing,

    pub gap: i32,

    pub percent: f64,

    pub wraparound: bool,

    pub special_names: Vec<String>,
}

impl Default for Workspaces {
    fn default() -> Self {
        Self {
            transition: "slide".into(),
            duration: 400,
            curve: Easing::Curve([0.05, 0.9, 0.1, 1.0]),
            gap: 0,
            percent: 100.0,
            wraparound: false,
            special_names: vec!["scratchpad".to_string()],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct BindingConfig {

    pub mods: Vec<String>,

    pub key: String,

    pub action: String,

    pub args: Vec<serde_json::Value>,

    pub mode: Option<String>,
}

impl Default for BindingConfig {
    fn default() -> Self {
        Self {
            mods: Vec::new(),
            key: "Return".into(),
            action: String::new(),
            args: Vec::new(),
            mode: None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleConfig {

    pub app_id: Option<String>,

    pub title: Option<String>,

    pub floating: Option<bool>,

    pub titlebar: Option<bool>,

    pub workspace: Option<u32>,

    pub fullscreen: Option<bool>,

    pub maximized: Option<bool>,

    pub game_mode: Option<bool>,

    pub overlay: Option<bool>,

    pub global: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PreloadRuleConfig {

    pub exec: String,

    pub preload: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LayerRuleConfig {

    pub namespace: Option<String>,

    pub layer: Option<String>,

    pub blur: Option<bool>,

    pub opaque: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowStyle {

    pub floating: Option<bool>,

    pub titlebar: Option<bool>,

    pub border_enabled: Option<bool>,

    pub border_width: Option<i32>,

    pub border_radius: Option<i32>,

    #[serde(with = "rgb::option")]
    pub border_color: Option<[f32; 3]>,

    pub border_opacity: Option<f32>,

    #[serde(with = "rgb::list_option")]
    pub border_gradient: Option<Vec<[f32; 3]>>,

    #[serde(with = "rgb::list_option")]
    pub border_gradient_unfocused: Option<Vec<[f32; 3]>>,

    pub border_angle: Option<f32>,

    pub border_include_titlebar: Option<bool>,

    pub shadow_enabled: Option<bool>,

    pub shadow_blur: Option<f32>,

    pub shadow_offset_x: Option<f32>,

    pub shadow_offset_y: Option<f32>,

    #[serde(with = "rgb::option")]
    pub shadow_color: Option<[f32; 3]>,

    pub shadow_opacity: Option<f32>,

    pub opacity: Option<f32>,

    pub game_mode: Option<bool>,
}

impl WindowStyle {

    pub fn merge_style(&mut self, other: &Self) {
        macro_rules! copy {
            ($($field:ident),* $(,)?) => {
                $(if other.$field.is_some() {
                    self.$field = other.$field.clone();
                })*
            };
        }
        copy!(
            floating,
            titlebar,
            border_enabled,
            border_width,
            border_radius,
            border_color,
            border_opacity,
            border_gradient,
            border_gradient_unfocused,
            border_angle,
            border_include_titlebar,
            shadow_enabled,
            shadow_blur,
            shadow_offset_x,
            shadow_offset_y,
            shadow_color,
            shadow_opacity,
            opacity,
            game_mode,
        );
    }

    pub fn merge(&mut self, rule: &EventRule) {
        let style = &rule.style;
        macro_rules! copy {
            ($($field:ident),* $(,)?) => {
                $(if style.$field.is_some() {
                    self.$field = style.$field.clone();
                })*
            };
        }
        copy!(
            floating,
            titlebar,
            border_enabled,
            border_width,
            border_radius,
            border_color,
            border_opacity,
            border_gradient,
            border_gradient_unfocused,
            border_angle,
            border_include_titlebar,
            shadow_enabled,
            shadow_blur,
            shadow_offset_x,
            shadow_offset_y,
            shadow_color,
            shadow_opacity,
            opacity,
            game_mode,
        );
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EventRule {

    pub event: String,

    pub when: Option<String>,

    pub style: WindowStyle,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Ui {

    #[serde(with = "rgb")]
    pub surface: [f32; 3],

    #[serde(with = "rgb")]
    pub surface_container: [f32; 3],

    #[serde(with = "rgb")]
    pub surface_container_high: [f32; 3],

    #[serde(with = "rgb")]
    pub on_surface: [f32; 3],

    #[serde(with = "rgb")]
    pub on_surface_variant: [f32; 3],

    #[serde(with = "rgb")]
    pub outline: [f32; 3],

    #[serde(with = "rgb")]
    pub primary: [f32; 3],

    #[serde(with = "rgb")]
    pub primary_container: [f32; 3],

    #[serde(with = "rgb")]
    pub on_primary_container: [f32; 3],

    #[serde(with = "rgb")]
    pub error: [f32; 3],

    #[serde(with = "rgb")]
    pub error_container: [f32; 3],

    #[serde(with = "rgb")]
    pub on_error_container: [f32; 3],
}

impl Default for Ui {
    fn default() -> Self {
        let palette = crate::ui::Palette::default();
        Self {
            surface: palette.surface,
            surface_container: palette.surface_container,
            surface_container_high: palette.surface_container_high,
            on_surface: palette.on_surface,
            on_surface_variant: palette.on_surface_variant,
            outline: palette.outline,
            primary: palette.primary,
            primary_container: palette.primary_container,
            on_primary_container: palette.on_primary_container,
            error: palette.error,
            error_container: palette.error_container,
            on_error_container: palette.on_error_container,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Idle {

    pub enabled: bool,

    pub keep_awake: bool,

    pub dim_enabled: bool,

    pub dim_after_secs: u64,

    pub lock_enabled: bool,

    pub lock_after_secs: u64,

    pub screen_off_enabled: bool,

    pub screen_off_after_secs: u64,

    pub suspend_enabled: bool,

    pub suspend_after_secs: u64,
}

impl Default for Idle {
    fn default() -> Self {
        Self {
            enabled: true,
            keep_awake: false,
            dim_enabled: false,
            dim_after_secs: 300,
            lock_enabled: false,
            lock_after_secs: 600,
            screen_off_enabled: false,
            screen_off_after_secs: 900,
            suspend_enabled: false,
            suspend_after_secs: 1800,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {

    pub appearance: Appearance,

    pub ui: Ui,

    pub cursor: Cursor,

    pub titlebar: crate::titlebar::Style,

    pub input: Input,

    pub effects: Effects,

    pub workspaces: Workspaces,

    pub idle: Idle,

    pub bindings: Vec<BindingConfig>,

    pub bindrs: Vec<BindingConfig>,

    pub rules: Vec<RuleConfig>,

    pub preload_rules: Vec<PreloadRuleConfig>,

    pub layer_rules: Vec<LayerRuleConfig>,

    pub events: Vec<EventRule>,

    pub autostart: Vec<String>,

    pub gestures: Vec<GestureBindConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GestureBindConfig {

    pub mods: Vec<String>,

    pub fingers: u32,

    pub direction: String,

    pub action: String,

    pub args: Vec<String>,
}

impl Default for GestureBindConfig {
    fn default() -> Self {
        Self {
            mods: Vec::new(),
            fingers: 3,
            direction: "horizontal".to_string(),
            action: "workspace".to_string(),
            args: Vec::new(),
        }
    }
}

fn sanitize_color(color: &mut [f32; 3]) {
    for channel in color {
        if !channel.is_finite() {
            *channel = 0.0;
        }
        *channel = channel.clamp(0.0, 1.0);
    }
}

fn sanitize_opacity(opacity: &mut f32) {
    if !opacity.is_finite() {
        *opacity = 1.0;
    }
    *opacity = opacity.clamp(0.0, 1.0);
}

fn sanitize_easing(easing: &mut Easing) {
    match easing {
        Easing::Curve(points) => {
            if points.iter().any(|v| !v.is_finite()) {
                *points = [0.05, 0.9, 0.1, 1.0];
            }
            for value in points.iter_mut() {
                *value = value.clamp(-4.0, 4.0);
            }
        }
        Easing::Spring(spec) => {
            let fallback = SpringSpec::default();
            if !spec.stiffness.is_finite() {
                spec.stiffness = fallback.stiffness;
            }
            if !spec.damping.is_finite() {
                spec.damping = fallback.damping;
            }
            if !spec.mass.is_finite() {
                spec.mass = fallback.mass;
            }
            spec.stiffness = spec.stiffness.clamp(0.5, 20_000.0);
            spec.mass = spec.mass.clamp(0.05, 1_000.0);
            spec.damping = spec.damping.clamp(0.0, 5_000.0);
            let min_damping = 2.0 * 0.02 * (spec.stiffness * spec.mass).sqrt();
            if spec.damping < min_damping {
                spec.damping = min_damping;
            }
        }
    }
}

#[must_use]
pub fn parse_workspace_style(style: &str) -> (&str, Option<f64>) {
    let mut parts = style.split_whitespace();
    let base = parts.next().unwrap_or("slide");
    let percent = parts
        .find_map(|part| part.strip_suffix('%'))
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(0.0, 400.0));
    (base, percent)
}

impl Settings {

    pub fn sanitize(&mut self) {
        let appearance = &mut self.appearance;
        for gap in [
            &mut appearance.gap_inner_horizontal,
            &mut appearance.gap_inner_vertical,
            &mut appearance.gap_outer_horizontal,
            &mut appearance.gap_outer_vertical,
        ] {
            *gap = (*gap).clamp(0, 512);
        }
        appearance.maximized_padding = appearance.maximized_padding.clamp(0, 256);
        appearance.border_radius = appearance.border_radius.clamp(0, 128);
        appearance.border_width = appearance.border_width.clamp(0, 32);
        sanitize_color(&mut appearance.border_color);
        sanitize_color(&mut appearance.border_color_unfocused);
        sanitize_opacity(&mut appearance.border_opacity);
        sanitize_opacity(&mut appearance.border_opacity_unfocused);
        appearance.border_gradient.truncate(16);
        appearance.border_gradient_unfocused.truncate(16);
        for color in appearance
            .border_gradient
            .iter_mut()
            .chain(appearance.border_gradient_unfocused.iter_mut())
        {
            sanitize_color(color);
        }
        if !appearance.border_angle.is_finite() {
            appearance.border_angle = 0.0;
        }
        appearance.border_angle = appearance.border_angle.rem_euclid(360.0);

        let shadow = &mut appearance.shadow;
        if !shadow.blur.is_finite() {
            shadow.blur = 16.0;
        }
        shadow.blur = shadow.blur.clamp(0.0, 128.0);
        for offset in [&mut shadow.offset_x, &mut shadow.offset_y] {
            if !offset.is_finite() {
                *offset = 0.0;
            }
            *offset = offset.clamp(-256.0, 256.0);
        }
        sanitize_color(&mut shadow.color);
        sanitize_opacity(&mut shadow.opacity);

        let maximized = &mut appearance.maximized;
        if !maximized.shadow_blur.is_finite() {
            maximized.shadow_blur = 24.0;
        }
        maximized.shadow_blur = maximized.shadow_blur.clamp(0.0, 128.0);
        for offset in [
            &mut maximized.shadow_offset_x,
            &mut maximized.shadow_offset_y,
        ] {
            if !offset.is_finite() {
                *offset = 0.0;
            }
            *offset = offset.clamp(-256.0, 256.0);
        }
        sanitize_color(&mut maximized.shadow_color);
        sanitize_opacity(&mut maximized.shadow_opacity);
        maximized.border_width = maximized.border_width.clamp(0, 32);
        maximized.border_radius = maximized.border_radius.clamp(0, 128);
        sanitize_color(&mut maximized.border_color);
        sanitize_color(&mut maximized.border_color_unfocused);
        sanitize_opacity(&mut maximized.border_opacity);
        sanitize_opacity(&mut maximized.border_opacity_unfocused);
        maximized.border_gradient.truncate(16);
        maximized.border_gradient_unfocused.truncate(16);
        for color in maximized
            .border_gradient
            .iter_mut()
            .chain(maximized.border_gradient_unfocused.iter_mut())
        {
            sanitize_color(color);
        }
        if !maximized.border_angle.is_finite() {
            maximized.border_angle = 0.0;
        }
        maximized.border_angle = maximized.border_angle.rem_euclid(360.0);
        maximized.radius = maximized.radius.clamp(0, 128);

        appearance.workspace_count = appearance.workspace_count.clamp(1, 31);
        if let Some(scale) = appearance.scale {
            if !scale.is_finite() || scale <= 0.0 {
                appearance.scale = None;
            } else {
                appearance.scale = Some(scale.clamp(0.5, 4.0));
            }
        }
        if !appearance.master_factor.is_finite() {
            appearance.master_factor = 0.55;
        }
        appearance.master_factor = appearance.master_factor.clamp(0.1, 0.9);
        if !matches!(
            appearance.layout.as_str(),
            "floating"
                | "horizontal"
                | "vertical"
                | "dwindle"
                | "scroller"
                | "vertical-scroller"
                | "monocle"
                | "grid"
                | "vertical-grid"
                | "deck"
                | "vertical-deck"
                | "center-master"
                | "center"
                | "right-master"
                | "right"
                | "fair"
                | "vertical-fair"
        ) {
            appearance.layout = "floating".into();
        }
        if let Some(wallpaper) = &appearance.wallpaper {
            if wallpaper.len() > 4096 {
                appearance.wallpaper = None;
            }
        }

        self.cursor.theme.truncate(128);
        self.cursor.size = self.cursor.size.clamp(8, 256);
        for color in [
            &mut self.ui.surface,
            &mut self.ui.surface_container,
            &mut self.ui.surface_container_high,
            &mut self.ui.on_surface,
            &mut self.ui.on_surface_variant,
            &mut self.ui.outline,
            &mut self.ui.primary,
            &mut self.ui.primary_container,
            &mut self.ui.on_primary_container,
            &mut self.ui.error,
            &mut self.ui.error_container,
            &mut self.ui.on_error_container,
        ] {
            sanitize_color(color);
        }

        for gesture in &mut self.gestures {
            gesture.fingers = gesture.fingers.clamp(1, 8);
            gesture.direction = gesture.direction.trim().to_ascii_lowercase();
            if gesture.direction.is_empty() {
                gesture.direction = "horizontal".to_string();
            }
            if gesture.action.trim().is_empty() {
                gesture.action = "workspace".to_string();
            }
        }
        self.titlebar.sanitize();
        self.input.resize_margin = self.input.resize_margin.clamp(2, 64);
        if !self.input.cursor_accel_speed.is_finite() {
            self.input.cursor_accel_speed = 0.0;
        }
        self.input.cursor_accel_speed = self.input.cursor_accel_speed.clamp(-1.0, 1.0);
        if !self.input.scroll_speed.is_finite() {
            self.input.scroll_speed = 1.0;
        }
        self.input.scroll_speed = self.input.scroll_speed.clamp(0.1, 4.0);
        if !self.input.touchpad_accel_speed.is_finite() {
            self.input.touchpad_accel_speed = 0.0;
        }
        self.input.touchpad_accel_speed = self.input.touchpad_accel_speed.clamp(-1.0, 1.0);
        if !self.input.touchpad_scroll_speed.is_finite() {
            self.input.touchpad_scroll_speed = 1.0;
        }
        self.input.touchpad_scroll_speed = self.input.touchpad_scroll_speed.clamp(0.1, 4.0);
        self.input.xkb_layout.truncate(256);
        self.input.xkb_variant.truncate(256);
        self.input.xkb_options.truncate(512);
        self.input.repeat_rate = self.input.repeat_rate.min(100);
        self.input.repeat_delay = self.input.repeat_delay.min(5000);
        if self.input.focus_mode != "hover" {
            self.input.focus_mode = "click".to_string();
        }
        self.input.resize_edges.truncate(8);
        self.input.resize_edges.retain(|edge| {
            matches!(
                edge.to_ascii_lowercase().replace('_', "-").as_str(),
                "left"
                    | "right"
                    | "top"
                    | "bottom"
                    | "top-left"
                    | "top-right"
                    | "bottom-left"
                    | "bottom-right"
            )
        });

        let genie = &mut self.effects.genie;
        genie.fold_ms = genie.fold_ms.clamp(1, 60_000);
        genie.unfold_ms = genie.unfold_ms.clamp(1, 60_000);
        for value in [
            &mut genie.lead,
            &mut genie.trail,
            &mut genie.absorb,
            &mut genie.curvature,
            &mut genie.tail_fade,
        ] {
            if !value.is_finite() {
                *value = 0.0;
            }
            *value = value.clamp(0.0, 4.0);
        }
        self.effects.open_ms = self.effects.open_ms.min(60_000);
        self.effects.close_ms = self.effects.close_ms.min(60_000);
        self.effects.maximize_ms = self.effects.maximize_ms.min(60_000);
        self.effects.move_ms = self.effects.move_ms.min(60_000);
        self.effects.fade_in_ms = self.effects.fade_in_ms.min(60_000);
        self.effects.fade_out_ms = self.effects.fade_out_ms.min(60_000);
        self.effects.dim_in_ms = self.effects.dim_in_ms.min(60_000);
        self.effects.dim_out_ms = self.effects.dim_out_ms.min(60_000);
        sanitize_opacity(&mut self.effects.dim_amount);
        if !self.effects.fade_in_begin.is_finite() {
            self.effects.fade_in_begin = 0.0;
        }
        self.effects.fade_in_begin = self.effects.fade_in_begin.clamp(0.0, 1.0);
        if !self.effects.fade_out_begin.is_finite() {
            self.effects.fade_out_begin = 1.0;
        }
        self.effects.fade_out_begin = self.effects.fade_out_begin.clamp(0.0, 1.0);
        if !self.effects.open_zoom.is_finite() {
            self.effects.open_zoom = 0.85;
        }
        self.effects.open_zoom = self.effects.open_zoom.clamp(0.05, 1.0);
        if !self.effects.close_zoom.is_finite() {
            self.effects.close_zoom = 0.45;
        }
        self.effects.close_zoom = self.effects.close_zoom.clamp(0.05, 1.0);
        for easing in [
            &mut self.effects.open_curve,
            &mut self.effects.close_curve,
            &mut self.effects.maximize_curve,
            &mut self.effects.move_curve,
            &mut self.effects.fade_in_curve,
            &mut self.effects.fade_out_curve,
            &mut self.effects.dim_in_curve,
            &mut self.effects.dim_out_curve,
            &mut self.workspaces.curve,
        ] {
            sanitize_easing(easing);
        }
        self.effects.blur_passes = self.effects.blur_passes.clamp(1, 8);
        if !self.effects.blur_radius.is_finite() {
            self.effects.blur_radius = 4.0;
        }
        self.effects.blur_radius = self.effects.blur_radius.clamp(0.5, 64.0);
        if !self.effects.blur_noise.is_finite() {
            self.effects.blur_noise = 0.0;
        }
        self.effects.blur_noise = self.effects.blur_noise.clamp(0.0, 1.0);
        sanitize_opacity(&mut appearance.active_opacity);
        sanitize_opacity(&mut appearance.inactive_opacity);

        self.workspaces.duration = self.workspaces.duration.min(60_000);
        self.workspaces.gap = self.workspaces.gap.clamp(0, 512);
        if !self.workspaces.percent.is_finite() {
            self.workspaces.percent = 100.0;
        }
        self.workspaces.percent = self.workspaces.percent.clamp(0.0, 400.0);

        for secs in [
            &mut self.idle.dim_after_secs,
            &mut self.idle.lock_after_secs,
            &mut self.idle.screen_off_after_secs,
            &mut self.idle.suspend_after_secs,
        ] {
            *secs = (*secs).clamp(10, 86_400);
        }
        let base_style = self
            .workspaces
            .transition
            .split_whitespace()
            .next()
            .unwrap_or("");
        if !matches!(
            base_style,
            "slide" | "slidevert" | "slidefade" | "slidefadevert" | "fade" | "none"
        ) {
            self.workspaces.transition = "slide".into();
            self.workspaces.percent = 100.0;
        } else if !matches!(base_style, "slidefade" | "slidefadevert") {
            self.workspaces.transition = base_style.to_owned();
            self.workspaces.percent = 100.0;
        }

        self.bindings.truncate(4096);
        self.rules.truncate(4096);
        self.preload_rules.truncate(256);
        for rule in &mut self.preload_rules {
            rule.exec.truncate(1024);
        }
        self.events.truncate(4096);
        self.autostart.truncate(256);
    }

    #[must_use]
    pub fn titlebar_effective_radii(&self) -> (f32, f32) {
        let top = self.titlebar.radius.max(0) as f32;
        let bottom = self.titlebar.bottom_radius.max(0) as f32;
        let height = self.titlebar.height.max(1) as f32;
        let fitted = glint::CornerRadius {
            top_left: top,
            top_right: top,
            bottom_right: bottom,
            bottom_left: bottom,
        }
        .fitted(f32::MAX, height);
        (fitted.top_left, fitted.bottom_left)
    }

    #[must_use]
    pub fn preload_rules_text(&self) -> String {
        let mut out = String::from("# kit preload rules: <1|0>\\t<exec regex>\n");
        for rule in &self.preload_rules {
            let pattern = rule.exec.trim();
            if pattern.is_empty()
                || pattern.contains(['\n', '\r', '\t'])
                || regex::Regex::new(pattern).is_err()
            {
                tracing::warn!(pattern, "ignoring invalid preload_rule expression");
                continue;
            }
            let preload = rule.preload.unwrap_or(true);
            out.push_str(if preload { "1\t" } else { "0\t" });
            out.push_str(pattern);
            out.push('\n');
        }
        out
    }

    #[must_use]
    pub fn rule_for(&self, app_id: &str, title: &str) -> Option<RuleConfig> {
        let mut merged: Option<RuleConfig> = None;
        for rule in &self.rules {
            let matches = rule
                .app_id
                .as_ref()
                .is_none_or(|wanted| wanted.eq_ignore_ascii_case(app_id))
                && rule
                    .title
                    .as_ref()
                    .is_none_or(|wanted| wanted.eq_ignore_ascii_case(title));
            if !matches {
                continue;
            }
            let slot = merged.get_or_insert_with(RuleConfig::default);
            if rule.floating.is_some() {
                slot.floating = rule.floating;
            }
            if rule.titlebar.is_some() {
                slot.titlebar = rule.titlebar;
            }
            if rule.workspace.is_some() {
                slot.workspace = rule.workspace;
            }
            if rule.fullscreen.is_some() {
                slot.fullscreen = rule.fullscreen;
            }
            if rule.maximized.is_some() {
                slot.maximized = rule.maximized;
            }
            if rule.game_mode.is_some() {
                slot.game_mode = rule.game_mode;
            }
            slot.app_id = slot.app_id.clone().or_else(|| rule.app_id.clone());
            slot.title = slot.title.clone().or_else(|| rule.title.clone());
        }
        merged
    }
}

#[cfg(test)]
mod safety_tests {
    use super::*;

    #[test]
    fn input_controls_parse_and_sanitize() {
        let mut settings: Settings = serde_json::from_str(
            r#"{
                "input": {
                    "repeat_rate": 999,
                    "repeat_delay": 999999,
                    "numlock_by_default": true,
                    "natural_scroll": true,
                    "left_handed": true,
                    "tap_to_click": true,
                    "disable_while_typing": true,
                    "focus_on_activate": false
                }
            }"#,
        )
        .expect("input controls parse");
        settings.sanitize();
        assert_eq!(settings.input.repeat_rate, 100);
        assert_eq!(settings.input.repeat_delay, 5000);
        assert!(settings.input.numlock_by_default);
        assert!(settings.input.natural_scroll);
        assert!(settings.input.left_handed);
        assert!(settings.input.tap_to_click);
        assert!(settings.input.disable_while_typing);
        assert!(!settings.input.focus_on_activate);
        let defaults = Input::default();
        assert_eq!(defaults.repeat_rate, 25);
        assert_eq!(defaults.repeat_delay, 600);
        assert!(defaults.focus_on_activate);
    }

    #[test]
    fn extreme_values_are_sanitized() {
        let mut settings: Settings = serde_json::from_str(
            r#"{
                "appearance": {
                    "gap_outer_horizontal": 2147483647,
                    "border_radius": -2147483648,
                    "border_width": 999999,
                    "border_opacity": 9.0,
                    "workspace_count": 99999,
                    "master_factor": 1e300,
                    "layout": "not-a-layout",
                    "shadow": {"blur": 1e300, "offset_x": 1e300, "opacity": -2.0},
                    "maximized": {"border_width": 999999, "radius": -5, "shadow_blur": 1e300}
                },
                "cursor": {"size": 99999},
                "titlebar": {
                    "height": 2147483647,
                    "radius": 2147483647,
                    "shadow_blur": 3.4e38,
                    "font_size": 3.4e38,
                    "buttons": [
                        {"radius": 999999},
                        {"radius": 999999},
                        {"radius": 999999}
                    ]
                },
                "effects": {
                    "genie": {"fold_ms": 18446744073709551615, "lead": 1e300},
                    "open_ms": 18446744073709551615
                },
                "workspaces": {"duration": 18446744073709551615, "percent": 1e300, "gap": 999999},
                "bindings": [],
                "rules": [],
                "events": [],
                "autostart": []
            }"#,
        )
        .expect("large JSON integers fit serde defaults");
        settings.sanitize();
        assert_eq!(settings.appearance.border_radius, 0);
        assert_eq!(settings.appearance.border_width, 32);
        assert_eq!(settings.appearance.border_opacity, 1.0);
        assert_eq!(settings.appearance.workspace_count, 31);
        assert_eq!(settings.appearance.layout, "floating");
        assert!(settings.appearance.shadow.blur <= 128.0);
        assert!(settings.appearance.maximized.border_width <= 32);
        assert!(settings.appearance.maximized.radius <= 128);
        assert_eq!(settings.cursor.size, 256);
        assert!(settings.titlebar.height <= 256);
        assert!(settings.titlebar.radius <= 128);
        assert!(settings.titlebar.font_size <= 128.0);
        assert!(settings.titlebar.buttons[0].radius <= 64);
        assert!(settings.effects.genie.fold_ms <= 60_000);
        assert!(settings.effects.genie.lead <= 4.0);
        assert!(settings.workspaces.duration <= 60_000);
        assert!(settings.workspaces.percent <= 400.0);
    }

    #[test]
    fn invalid_json_is_an_error_not_a_panic() {
        let result = serde_json::from_str::<Settings>("{not json");
        assert!(result.is_err());
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let settings: Settings =
            serde_json::from_str(r#"{"appearance":{"border_radius":9},"some_future_key":{"x":1}}"#)
                .expect("unknown keys must not break older binaries");
        assert_eq!(settings.appearance.border_radius, 9);
    }

    #[test]
    fn four_channel_rgb_is_accepted() {
        let settings: Settings =
            serde_json::from_str(r#"{"appearance":{"border_color":[1.0,0.5,0.25,0.2]}}"#)
                .expect("legacy RGBA border colours keep loading");
        assert_eq!(settings.appearance.border_color, [1.0, 0.5, 0.25]);
    }

    #[test]
    fn maximized_overrides_are_optional() {
        let settings: Settings = serde_json::from_str(
            r#"{"appearance":{"maximized":{"shadow_enabled":true,"border_enabled":true}}}"#,
        )
        .expect("maximized overrides parse");
        assert!(settings.appearance.maximized.shadow_enabled);
        assert!(settings.appearance.maximized.border_enabled);
        assert!(!settings.appearance.maximized.radius_enabled);
        assert!(settings.appearance.border_include_titlebar);
        assert_eq!(settings.ui.surface, crate::ui::Palette::default().surface);
        assert!(!settings.effects.blur_xray);
        assert!(settings.effects.blur_downsample);
    }
}

#[cfg(test)]
mod workspace_style_tests {
    use super::parse_workspace_style;

    #[test]
    fn hyprland_percentage_suffix_is_parsed() {
        assert_eq!(parse_workspace_style("slide 20%"), ("slide", Some(20.0)));
        assert_eq!(
            parse_workspace_style("slidefade 35%"),
            ("slidefade", Some(35.0))
        );
        assert_eq!(parse_workspace_style("slide"), ("slide", None));
        assert_eq!(parse_workspace_style("slide 500%"), ("slide", Some(400.0)));
    }
}

#[cfg(test)]
mod event_style_tests {
    use super::*;

    #[test]
    fn event_style_merges_only_named_fields() {
        let mut base = WindowStyle {
            border_width: Some(3),
            border_color: Some([1.0, 0.0, 0.0]),
            ..WindowStyle::default()
        };
        let other = WindowStyle {
            border_color: Some([0.0, 1.0, 0.0]),
            ..WindowStyle::default()
        };
        base.merge_style(&other);
        assert_eq!(base.border_width, Some(3));
        assert_eq!(base.border_color, Some([0.0, 1.0, 0.0]));
        assert_eq!(base.shadow_blur, None);
    }

    #[test]
    fn event_rules_parse_and_keep_nested_style() {
        let settings: Settings = serde_json::from_str(
            r#"{"events":[{"event":"open","when":"class == 'kitty'","style":{"border_width":4,"shadow_enabled":false}}]}"#,
        )
        .expect("event rule parses");
        assert_eq!(settings.events.len(), 1);
        assert_eq!(settings.events[0].event, "open");
        assert_eq!(settings.events[0].style.border_width, Some(4));
        assert_eq!(settings.events[0].style.shadow_enabled, Some(false));
    }

    #[test]
    fn preload_rules_render_in_order_and_skip_invalid_expressions() {
        let mut settings = Settings::default();
        settings.preload_rules.push(PreloadRuleConfig {
            exec: "^enteauth$".into(),
            preload: Some(false),
        });
        settings.preload_rules.push(PreloadRuleConfig {
            exec: "^firefox$".into(),
            preload: None,
        });
        settings.preload_rules.push(PreloadRuleConfig {
            exec: "(".into(),
            preload: Some(false),
        });
        let text = settings.preload_rules_text();
        assert!(text.contains("0\t^enteauth$\n"));
        assert!(text.contains("1\t^firefox$\n"));
        assert_eq!(text.matches('\t').count(), 2);
    }

    #[test]
    fn easing_parses_curve_arrays_and_spring_objects() {

        let settings: Settings =
            serde_json::from_str(r#"{"effects":{"open_curve":[0.05,0.9,0.1,1.12]}}"#)
                .expect("curve array parses");
        assert_eq!(
            settings.effects.open_curve,
            Easing::Curve([0.05, 0.9, 0.1, 1.12])
        );
        assert!(!settings.effects.open_curve.is_spring());

        let settings: Settings = serde_json::from_str(
            r#"{"effects":{"close_curve":{"stiffness":190.0,"damping":21.0,"mass":1.0},"dim_amount":0.4,"dim_in_ms":250}}"#,
        )
        .expect("spring object parses");
        assert_eq!(
            settings.effects.close_curve,
            Easing::Spring(SpringSpec {
                stiffness: 190.0,
                damping: 21.0,
                mass: 1.0,
            })
        );
        assert!(settings.effects.close_curve.is_spring());
        assert_eq!(settings.effects.dim_amount, 0.4);
        assert_eq!(settings.effects.dim_in_ms, 250);

        let settings: Settings =
            serde_json::from_str(r#"{"effects":{"move_curve":{"stiffness":300.0}}}"#)
                .expect("partial spring parses");
        assert_eq!(
            settings.effects.move_curve,
            Easing::Spring(SpringSpec {
                stiffness: 300.0,
                damping: 21.0,
                mass: 1.0,
            })
        );

        let json = serde_json::to_value(&settings.effects.move_curve).unwrap();
        assert_eq!(json["stiffness"], serde_json::json!(300.0));
        let json = serde_json::to_value(&settings.effects.open_curve).unwrap();
        assert!(json.is_array());
    }

    #[test]
    fn spring_sanitize_floors_damping_ratio() {
        let mut settings: Settings = serde_json::from_str(
            r#"{"effects":{"open_curve":{"stiffness":20000.0,"damping":0.0,"mass":1000.0},"dim_amount":7.0}}"#,
        )
        .expect("extreme spring parses");
        settings.sanitize();
        let Easing::Spring(spec) = settings.effects.open_curve else {
            panic!("expected spring");
        };

        let zeta = spec.damping / (2.0 * (spec.stiffness * spec.mass).sqrt());
        assert!(zeta >= 0.02 - 1e-6, "zeta={zeta}");
        assert_eq!(settings.effects.dim_amount, 1.0);
    }

    #[test]
    fn titlebar_effective_radii_css_fit_to_bar_height() {

        let mut settings = Settings::default();
        settings.titlebar.height = 35;
        settings.titlebar.radius = 22;
        settings.titlebar.bottom_radius = 4;
        assert_eq!(settings.titlebar_effective_radii(), (22.0, 4.0));
        settings.titlebar.radius = 40;
        let (top, bottom) = settings.titlebar_effective_radii();
        assert!((top + bottom - 35.0).abs() < 1e-4, "top={top} bottom={bottom}");
        assert!(top > bottom);
    }
}
