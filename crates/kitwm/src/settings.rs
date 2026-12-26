//! Runtime settings supplied by the Python configuration.
//!
//! The Python side builds one JSON document and sends it over Kit's IPC socket.
//! Everything here is live-applicable: bindings, window rules, effects and
//! decoration values all have defaults, so a partial document is valid.

use serde::{Deserialize, Serialize};

/// RGB colour serde helper.  Accepts `[r, g, b]` and, for compatibility with
/// older Kit documents, `[r, g, b, a]` (the alpha channel is ignored; opacity
/// is a separate setting everywhere in this schema).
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

/// Appearance and layout defaults.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    /// Gap between adjacent tiled windows, horizontal.
    pub gap_inner_horizontal: i32,
    /// Gap between adjacent tiled windows, vertical.
    pub gap_inner_vertical: i32,
    /// Gap between the layout and the output edge, horizontal.
    pub gap_outer_horizontal: i32,
    /// Gap between the layout and the output edge, vertical.
    pub gap_outer_vertical: i32,
    /// Rounded window corner radius.
    pub border_radius: i32,
    /// Border stroke width.
    pub border_width: i32,
    /// Whether the compositor draws a border around window content.
    pub border_enabled: bool,
    /// Focused border colour, straight RGB.
    #[serde(with = "rgb")]
    pub border_color: [f32; 3],
    /// Focused border opacity, 0..=1.
    pub border_opacity: f32,
    /// Unfocused border colour, straight RGB.
    #[serde(with = "rgb")]
    pub border_color_unfocused: [f32; 3],
    /// Unfocused border opacity, 0..=1.
    pub border_opacity_unfocused: f32,
    /// Focused border gradient stops. Empty means solid `border_color`.
    #[serde(with = "rgb::list")]
    pub border_gradient: Vec<[f32; 3]>,
    /// Unfocused border gradient stops. Empty means solid `border_color_unfocused`.
    #[serde(with = "rgb::list")]
    pub border_gradient_unfocused: Vec<[f32; 3]>,
    /// Gradient angle in degrees. 0 = left-to-right, 90 = bottom-to-top.
    pub border_angle: f32,
    /// Draw the border around the titlebar as well as the content.
    pub border_include_titlebar: bool,
    /// Opacity of focused window content, 0..=1.
    pub active_opacity: f32,
    /// Opacity of unfocused window content, 0..=1.
    pub inactive_opacity: f32,
    /// Drop shadow for ordinary windows.
    pub shadow: Shadow,
    /// Decoration overrides for maximized windows.
    pub maximized: Maximized,
    /// Inset (logical px) applied on every edge of a maximized
    /// window's frame within the work area. 0 = flush to the edges.
    pub maximized_padding: i32,
    /// Wallpaper path; `None` draws the clear colour.
    pub wallpaper: Option<String>,
    /// Layout for non-floating clients: floating, horizontal, vertical,
    /// dwindle, scroller, vertical-scroller or monocle.
    pub layout: String,
    /// Master count for tiled layouts.
    pub master_count: u32,
    /// Master area fraction for tiled layouts.
    pub master_factor: f64,
    /// New tiled clients become master.
    pub new_is_master: bool,
    /// Drop gaps when only one window is tiled.
    pub smart_gaps: bool,
    /// Number of workspaces/tags.
    pub workspace_count: u32,
    /// Output scale factor (1.0 = unscaled). `None` keeps the backend default.
    pub scale: Option<f64>,
    /// Preferred icon theme names for titlebar app icons, in order.
    /// Empty means: the GTK icon theme from settings.ini, then
    /// hicolor. Set via `kit.appearance(icon_theme_priority=[...])`.
    pub icon_theme_priority: Vec<String>,
    /// Encode the output as HDR10 (BT.2020 primaries, PQ transfer).
    /// Requires a renderer with colour management and a 10-bit path.
    pub hdr: bool,
    /// Per-app icon overrides: app id -> icon name/path.
    pub icon_overrides: std::collections::HashMap<String, String>,
    /// Per-app compositor opacity (compositor-side glass for apps whose
    /// own background opacity is unsupported): app id -> 0..=1.
    pub window_opacity: std::collections::HashMap<String, f32>,
}

/// Drop-shadow parameters, modelled on Hyprland's shadow options.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Shadow {
    /// Whether shadows are drawn.
    pub enabled: bool,
    /// Gaussian blur radius in logical pixels.
    pub blur: f32,
    /// Horizontal offset in logical pixels.
    pub offset_x: f32,
    /// Vertical offset in logical pixels.
    pub offset_y: f32,
    /// Shadow colour, straight RGB.
    #[serde(with = "rgb")]
    pub color: [f32; 3],
    /// Shadow opacity, 0..=1.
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

/// Per-window decoration overrides applied while a window is maximized.
///
/// Each `*_enabled` switch selects whether the override replaces the base
/// appearance for maximized windows. All parameters are independently live.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Maximized {
    /// Use a different shadow while maximized.
    pub shadow_enabled: bool,
    /// Shadow blur in logical pixels.
    pub shadow_blur: f32,
    /// Shadow horizontal offset.
    pub shadow_offset_x: f32,
    /// Shadow vertical offset.
    pub shadow_offset_y: f32,
    /// Shadow colour, straight RGB.
    #[serde(with = "rgb")]
    pub shadow_color: [f32; 3],
    /// Shadow opacity.
    pub shadow_opacity: f32,

    /// Use a different border while maximized.
    pub border_enabled: bool,
    /// Border width in pixels.
    pub border_width: i32,
    /// Border corner radius.
    pub border_radius: i32,
    /// Focused border colour, straight RGB.
    #[serde(with = "rgb")]
    pub border_color: [f32; 3],
    /// Focused border opacity.
    pub border_opacity: f32,
    /// Unfocused border colour, straight RGB.
    #[serde(with = "rgb")]
    pub border_color_unfocused: [f32; 3],
    /// Unfocused border opacity.
    pub border_opacity_unfocused: f32,
    /// Focused border gradient stops.
    #[serde(with = "rgb::list")]
    pub border_gradient: Vec<[f32; 3]>,
    /// Unfocused border gradient stops.
    #[serde(with = "rgb::list")]
    pub border_gradient_unfocused: Vec<[f32; 3]>,
    /// Gradient angle in degrees.
    pub border_angle: f32,
    /// Draw the border around the titlebar while maximized.
    pub border_include_titlebar: bool,

    /// Use a different corner radius while maximized.
    pub radius_enabled: bool,
    /// Corner radius in pixels.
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

/// Cursor theme and size. The compositor draws named cursors from this theme;
/// clients that publish their own cursor surface keep it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Cursor {
    /// XCursor theme name. An empty string searches the configured paths and
    /// the `default` theme.
    pub theme: String,
    /// Nominal cursor size in logical pixels.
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

/// Genie parameters.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Genie {
    /// Minimize duration in milliseconds.
    pub fold_ms: u64,
    /// Restore duration in milliseconds.
    pub unfold_ms: u64,
    /// Lead fraction.
    pub lead: f32,
    /// Trail fraction.
    pub trail: f32,
    /// Icon absorb fraction.
    pub absorb: f32,
    /// Side curve amount.
    pub curvature: f32,
    /// Tail fade fraction.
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

/// Pointer and window-management input settings.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Input {
    /// Enabled resize zones: `left`, `right`, `top`, `bottom`, `top-left`,
    /// `top-right`, `bottom-left`, `bottom-right`.
    pub resize_edges: Vec<String>,
    /// Hit width of an edge in pixels.
    pub resize_margin: i32,
    /// Keyboard focus policy: `click` (traditional, default — focus on
    /// click, raise on focus) or `hover` (focus-follows-pointer without
    /// raising).
    pub focus_mode: String,
    /// Pointer acceleration speed in libinput units (-1..1); 0 = default.
    pub cursor_accel_speed: f64,
    /// Scroll amount multiplier applied to axis deltas (1 = unchanged).
    pub scroll_speed: f64,
    /// Pointer acceleration on (adaptive) or off (flat, constant speed).
    pub cursor_accel_enabled: bool,
    /// Touchpad acceleration speed in libinput units (-1..1).
    pub touchpad_accel_speed: f64,
    /// Touchpad scroll multiplier (1 = unchanged).
    pub touchpad_scroll_speed: f64,
    /// XKB RMLVO layout list (comma separated). Empty uses the environment.
    pub xkb_layout: String,
    /// XKB RMLVO variant list (comma separated).
    pub xkb_variant: String,
    /// XKB RMLVO options (comma separated).
    pub xkb_options: String,
    /// Keyboard repeat rate in keys per second (0 disables repeat).
    pub repeat_rate: u32,
    /// Keyboard repeat delay in milliseconds.
    pub repeat_delay: u32,
    /// Lock Num Lock when the keyboard is configured.
    pub numlock_by_default: bool,
    /// Natural scrolling for pointer and touchpad devices.
    pub natural_scroll: bool,
    /// Reverse horizontal workspace-switching swipe gestures (e.g. 4-finger left/right).
    pub gesture_reverse: bool,
    /// Swap primary and secondary pointer buttons.
    pub left_handed: bool,
    /// Tap-to-click on touchpads.
    pub tap_to_click: bool,
    /// Ignore touchpad input while typing.
    pub disable_while_typing: bool,
    /// Allow applications to take focus through activation requests.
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

/// Physical spring parameters (Hyprland `spring:` curve): a damped
/// harmonic oscillator `mass * x'' + damping * x' + stiffness * (x -
/// goal) = 0`, evaluated in closed form by `anim_tree::spring_unit`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpringSpec {
    /// Spring constant `k`.
    #[serde(default = "default_spring_stiffness")]
    pub stiffness: f32,
    /// Damping coefficient `c`.
    #[serde(default = "default_spring_damping")]
    pub damping: f32,
    /// Mass `m`.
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

/// Animation easing: either a CSS cubic-bezier `[x1, y1, x2, y2]` or a
/// physical [`SpringSpec`]. Serializes untagged, so existing configs
/// carrying plain arrays keep parsing as curves while spring objects
/// (`{"stiffness": …, "damping": …, "mass": …}`) select the spring.
/// Springs ignore the leaf's millisecond duration — the physics
/// decides when the motion settles (see `CurveKind::settle_duration`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Easing {
    /// Cubic-bezier control points `(x1, y1, x2, y2)`.
    Curve([f64; 4]),
    /// Damped harmonic oscillator.
    Spring(SpringSpec),
}

impl Easing {
    /// The animation-tree curve for this easing.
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

    /// Whether this easing is a spring.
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

/// Visual effects.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    /// Minimize/restore genie.
    pub genie: Genie,
    /// Whether the shader genie is enabled.
    pub genie_enabled: bool,
    /// Window open duration in milliseconds.
    pub open_ms: u64,
    /// Window close duration in milliseconds.
    pub close_ms: u64,
    /// Open animation easing: bezier `[x1, y1, x2, y2]` or spring.
    pub open_curve: Easing,
    /// Close animation easing: bezier or spring.
    pub close_curve: Easing,
    /// Maximize/unmaximize animation duration in milliseconds
    /// (mutter-style: snapshot scales/fades over the live window).
    pub maximize_ms: u64,
    /// Maximize animation easing: bezier or spring; the default
    /// approximates mutter's ease-out-quad.
    pub maximize_curve: Easing,
    /// Layout-driven move/resize animation duration in milliseconds
    /// (Hyprland windowsMove); 0 disables.
    pub move_ms: u64,
    /// Move animation easing: bezier or spring.
    pub move_curve: Easing,
    /// Open pop-in scale ratio (Hyprland popin %); 0.85 default.
    pub open_zoom: f32,
    /// Close pop-in scale ratio (Hyprland popin %); 0.45 default.
    pub close_zoom: f32,
    /// Separate fade-in duration (Hyprland fadeIn leaf); 0 = follow open.
    pub fade_in_ms: u64,
    pub fade_in_curve: Easing,
    /// Separate fade-out duration (Hyprland fadeOut leaf); 0 = follow close.
    pub fade_out_ms: u64,
    pub fade_out_curve: Easing,
    /// Black-overlay dimming of unfocused windows: overlay alpha at
    /// full dim, 0..=1 (0 disables). This is a true black veil over
    /// the fully opaque window, not window transparency — pair it
    /// with `inactive_opacity = 1` for the classic dim-inactive look.
    pub dim_amount: f32,
    /// How long dimming takes once a window loses focus, in ms.
    pub dim_in_ms: u64,
    /// Dim-in easing (bezier or spring).
    pub dim_in_curve: Easing,
    /// How long undimming takes once a window regains focus, in ms.
    pub dim_out_ms: u64,
    /// Dim-out easing (bezier or spring).
    pub dim_out_curve: Easing,
    /// Opacity at which an opening window starts (mango
    /// fade_in_begin_opacity; 0 = fully transparent).
    pub fade_in_begin: f32,
    /// Opacity at which a closing window starts fading down (mango
    /// fade_out_begin_opacity; 1 = fully opaque).
    pub fade_out_begin: f32,
    /// Blur the desktop backdrop.
    pub blur_enabled: bool,
    /// Number of Kawase down/up pass pairs.
    pub blur_passes: u8,
    /// Blur sample radius in pixels.
    pub blur_radius: f64,
    /// Blur only the shell wallpaper, ignoring windows and layers.
    pub blur_xray: bool,
    /// Render the blur chain at reduced resolution.
    pub blur_downsample: bool,
    /// Blur the backdrop behind layer-shell surfaces.
    pub blur_layers: bool,
    /// Layer blur samples only the wallpaper, ignoring windows below.
    pub blur_layer_xray: bool,
    /// Blur the backdrop behind translucent XDG popups (e.g. context menus).
    pub blur_popups: bool,
    /// Film grain intensity over blurred backdrops (0 = off, 1 = strong).
    pub blur_noise: f32,
    /// Monochromatic grain (shared across channels) when true.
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

/// Workspace transition behaviour, modelled on Hyprland's animation tree.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Workspaces {
    /// `slide`, `slidevert`, `slidefade`, `slidefadevert`, `fade` or `none`.
    pub transition: String,
    /// Duration in milliseconds.
    pub duration: u64,
    /// Transition easing: bezier `[x1, y1, x2, y2]` or spring.
    pub curve: Easing,
    /// Gap between workspaces during a slide, in pixels.
    pub gap: i32,
    /// Slide percentage (Hyprland's `20%` suffix).
    pub percent: f64,
    /// Wrap direction between the first and last workspace.
    pub wraparound: bool,
    /// Registered named special workspaces; the first is the scratchpad
    /// target of `toggle_special_tag`.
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

/// One key binding.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct BindingConfig {
    /// Modifier names, e.g. `["SUPER", "SHIFT"]`.
    pub mods: Vec<String>,
    /// XKB keysym name, e.g. `Return` or `Q`.
    pub key: String,
    /// Dispatcher name.
    pub action: String,
    /// Dispatcher arguments. Strings are passed verbatim; other JSON values
    /// are converted to their textual form.
    pub args: Vec<serde_json::Value>,
    /// Key mode this binding belongs to; `None` means always active,
    /// `"common"` is active in every mode.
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

/// One window rule. Empty matchers apply to every window.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleConfig {
    /// Exact app id (Wayland) or class (X11); case-insensitive.
    pub app_id: Option<String>,
    /// Exact title; case-insensitive.
    pub title: Option<String>,
    /// Floating state.
    pub floating: Option<bool>,
    /// Titlebar visibility.
    pub titlebar: Option<bool>,
    /// Workspace bit (1-based), 0 means none.
    pub workspace: Option<u32>,
    /// Start fullscreen.
    pub fullscreen: Option<bool>,
    /// Start maximized.
    pub maximized: Option<bool>,
    /// Start in game mode (no shadow/blur/rounding/border/animations).
    pub game_mode: Option<bool>,
    /// Draw above overlay layer surfaces on every workspace.
    pub overlay: Option<bool>,
    /// Visible on every workspace.
    pub global: Option<bool>,
}

/// Preload rule matched against a process's executable basename.
///
/// The compositor writes these rules for the GTK no-CSD preload shim; a
/// matching executable can opt out of the shim while all other processes
/// keep it. Later matching rules override earlier ones; the default is to
/// preload.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PreloadRuleConfig {
    /// Regular expression matched against the basename of `/proc/self/exe`.
    pub exec: String,
    /// Whether to inject the preload shim; `None` means true.
    pub preload: Option<bool>,
}

/// One layer-shell rule. All specified matchers must match; the
    /// first matching rule wins. `namespace` matches case-insensitively
    /// (exact or substring), `layer` is one of
    /// background/bottom/top/overlay (case-insensitive).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LayerRuleConfig {
    /// Layer namespace matcher, e.g. "quickshell".
    pub namespace: Option<String>,
    /// Band matcher: background, bottom, top or overlay.
    pub layer: Option<String>,
    /// Backdrop blur behind matching surfaces.
    pub blur: Option<bool>,
    /// Treat matching surfaces as opaque (never frosted behind).
    pub opaque: Option<bool>,
}

/// Per-window decoration and state overrides. Used by event handlers and by
/// rules. Every field is optional, so handlers only touch what they name.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowStyle {
    /// Floating state.
    pub floating: Option<bool>,
    /// Titlebar visibility.
    pub titlebar: Option<bool>,
    /// Border visibility.
    pub border_enabled: Option<bool>,
    /// Border width.
    pub border_width: Option<i32>,
    /// Border radius.
    pub border_radius: Option<i32>,
    /// Focused border colour, straight RGB.
    #[serde(with = "rgb::option")]
    pub border_color: Option<[f32; 3]>,
    /// Focused border opacity.
    pub border_opacity: Option<f32>,
    /// Focused border gradient stops.
    #[serde(with = "rgb::list_option")]
    pub border_gradient: Option<Vec<[f32; 3]>>,
    /// Unfocused border gradient stops.
    #[serde(with = "rgb::list_option")]
    pub border_gradient_unfocused: Option<Vec<[f32; 3]>>,
    /// Gradient angle in degrees.
    pub border_angle: Option<f32>,
    /// Draw the border around the titlebar.
    pub border_include_titlebar: Option<bool>,
    /// Shadow visibility.
    pub shadow_enabled: Option<bool>,
    /// Shadow blur.
    pub shadow_blur: Option<f32>,
    /// Shadow horizontal offset.
    pub shadow_offset_x: Option<f32>,
    /// Shadow vertical offset.
    pub shadow_offset_y: Option<f32>,
    /// Shadow colour, straight RGB.
    #[serde(with = "rgb::option")]
    pub shadow_color: Option<[f32; 3]>,
    /// Shadow opacity.
    pub shadow_opacity: Option<f32>,
    /// Window opacity multiplier.
    pub opacity: Option<f32>,
    /// Game mode: strip all eyecandy for this window.
    pub game_mode: Option<bool>,
}

impl WindowStyle {
    /// Merges every field set in `other` into this style.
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

    /// Merges every field set in `rule` into this style.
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

/// One `kit.on(WindowEvent...)` handler.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EventRule {
    /// Event name, e.g. `open`, `hover`, `focus`, `move`, `maximize`.
    pub event: String,
    /// Optional expression evaluated against the window properties.
    pub when: Option<String>,
    /// Decoration/state changes applied while the event matches.
    pub style: WindowStyle,
}

/// Colours for compositor-owned Material 3 surfaces (error card, lock screen).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Ui {
    /// Card surface.
    #[serde(with = "rgb")]
    pub surface: [f32; 3],
    /// Raised card surface.
    #[serde(with = "rgb")]
    pub surface_container: [f32; 3],
    /// Text-field surface.
    #[serde(with = "rgb")]
    pub surface_container_high: [f32; 3],
    /// Primary text and icons.
    #[serde(with = "rgb")]
    pub on_surface: [f32; 3],
    /// Supporting text.
    #[serde(with = "rgb")]
    pub on_surface_variant: [f32; 3],
    /// Outlines.
    #[serde(with = "rgb")]
    pub outline: [f32; 3],
    /// Primary accent.
    #[serde(with = "rgb")]
    pub primary: [f32; 3],
    /// Primary container/badge.
    #[serde(with = "rgb")]
    pub primary_container: [f32; 3],
    /// Content on the primary container.
    #[serde(with = "rgb")]
    pub on_primary_container: [f32; 3],
    /// Error accent.
    #[serde(with = "rgb")]
    pub error: [f32; 3],
    /// Error container/badge.
    #[serde(with = "rgb")]
    pub error_container: [f32; 3],
    /// Content on the error container.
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

/// Compositor-side idle, dimming, lock, screen-off and sleep policy.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Idle {
    /// Master toggle for automatic idle actions.
    pub enabled: bool,
    /// Temporary keep-awake override (suppresses all idle timers).
    pub keep_awake: bool,
    /// Dim screen after `dim_after_secs`.
    pub dim_enabled: bool,
    /// Seconds of inactivity before dimming.
    pub dim_after_secs: u64,
    /// Lock session after `lock_after_secs`.
    pub lock_enabled: bool,
    /// Seconds of inactivity before locking.
    pub lock_after_secs: u64,
    /// Turn display off after `screen_off_after_secs`.
    pub screen_off_enabled: bool,
    /// Seconds of inactivity before turning displays off.
    pub screen_off_after_secs: u64,
    /// Suspend system after `suspend_after_secs`.
    pub suspend_enabled: bool,
    /// Seconds of inactivity before suspending.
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

/// The complete configuration document.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Appearance and layout.
    pub appearance: Appearance,
    /// Built-in UI colours.
    pub ui: Ui,
    /// Cursor theme and size.
    pub cursor: Cursor,
    /// Titlebar style.
    pub titlebar: crate::titlebar::Style,
    /// Pointer and window-management input.
    pub input: Input,
    /// Effects.
    pub effects: Effects,
    /// Workspace switching.
    pub workspaces: Workspaces,
    /// Idle, dimming, lock, screen-off and sleep timers.
    pub idle: Idle,
    /// Keyboard bindings.
    pub bindings: Vec<BindingConfig>,
    /// Release bindings (mango `bindr`): fire on key release when no
    /// other key was pressed while the modifiers were held (tap-Super
    /// launcher pattern; never conflicts with SUPER+key presses).
    pub bindrs: Vec<BindingConfig>,
    /// Window rules, first match wins.
    pub rules: Vec<RuleConfig>,
    /// Preload rules matched by executable name (regular expressions).
    pub preload_rules: Vec<PreloadRuleConfig>,
    /// Layer-shell rules, first match wins.
    pub layer_rules: Vec<LayerRuleConfig>,
    /// Event handlers evaluated when a window changes.
    pub events: Vec<EventRule>,
    /// Commands started once after configuration.
    pub autostart: Vec<String>,
    /// Touchpad gesture bindings (Hyprland-style gesturebind).
    pub gestures: Vec<GestureBindConfig>,
}

/// One touchpad gesture binding, modelled on Hyprland's `gesturebind`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GestureBindConfig {
    /// Required modifiers, e.g. `["SUPER"]`; empty means none.
    pub mods: Vec<String>,
    /// Finger count that triggers the binding.
    pub fingers: u32,
    /// Direction: `left`/`right`/`up`/`down`/`horizontal`/`vertical`/
    /// `pinch_in`/`pinch_out`/`hold`/`all`.
    pub direction: String,
    /// Action: `workspace`, `move`, `resize`, or any dispatcher name.
    pub action: String,
    /// Dispatcher arguments.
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

/// Sanitizes one easing in place: bezier components must be finite
/// (fallback to the default curve) and are clamped to `[-4, 4]`;
/// spring parameters are clamped to sane ranges with a minimum
/// damping ratio (zeta >= 0.02) so a spring always settles instead
/// of oscillating (nearly) forever.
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

/// Splits Hyprland's `slide 20%` style into the base style and percentage.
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
    /// Clamps every externally supplied value into a safe range.
    ///
    /// Configuration must never be able to overflow geometry arithmetic,
    /// allocate unbounded textures or produce non-finite matrices.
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

    /// Titlebar corner radii after CSS fitting to the bar height:
    /// `(top, bottom)` as actually rendered by the bar raster.
    ///
    /// Every other consumer of the titlebar radius — border ring,
    /// GPU border/shadow specs, shadow holes, ghost masks, frame
    /// plans — must use these values instead of the raw settings
    /// radii. The raw values diverge from the raster whenever a
    /// radius exceeds half the bar height or an adjacent pair
    /// overflows it (e.g. 22px top + 4px junction on a 35px bar):
    /// the ring then follows a wider arc than the bar fill and
    /// reads as a second, offset outline at the top corners.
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

    /// Renders `preload_rules` for the GTK preload shim.
    ///
    /// One rule per line: `<1|0>\t<regex>`. Invalid or empty expressions are
    /// skipped so a bad configuration cannot disable the shim for everyone.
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

    /// Collects every rule matching a window's app id and title, in
    /// order (Hyprland accumulate-all semantics): later rules override
    /// earlier ones field by field, so no rule is ever dead.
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
        // Existing configs carry plain arrays: still curves.
        let settings: Settings =
            serde_json::from_str(r#"{"effects":{"open_curve":[0.05,0.9,0.1,1.12]}}"#)
                .expect("curve array parses");
        assert_eq!(
            settings.effects.open_curve,
            Easing::Curve([0.05, 0.9, 0.1, 1.12])
        );
        assert!(!settings.effects.open_curve.is_spring());
        // Spring objects select the spring easing (untagged).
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
        // Partial spring objects take field defaults.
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
        // Round-trip: a spring serializes back to an object, a curve
        // to an array.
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
        // zeta floored at 0.02 so the spring always settles.
        let zeta = spec.damping / (2.0 * (spec.stiffness * spec.mass).sqrt());
        assert!(zeta >= 0.02 - 1e-6, "zeta={zeta}");
        assert_eq!(settings.effects.dim_amount, 1.0);
    }

    #[test]
    fn titlebar_effective_radii_css_fit_to_bar_height() {
        // 22px top + 4px junction on a 35px bar fits untouched; a
        // 40px top scales both down by 35/44.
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
