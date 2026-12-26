//! GPU-composited window titlebars.
//!
//! mango draws its titlebar with Cairo into a shared-memory buffer. Kit keeps
//! the same visual model (`tb_*` options, rounded top corners, attached bars,
//! traffic lights, font selection), but rasterizes the cached chrome once per
//! change and composites it through the renderer as a normal texture. Corner
//! anti-aliasing, text and shadows are baked into that texture; the GPU still
//! does all per-frame compositing, scaling and output colour management.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use fontdue::{Font, FontSettings};
use serde::{Deserialize, Serialize};
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::utils::{Buffer, Logical, Point, Rectangle, Size};

// Shared pure raster/geometry primitives live in `glint::titlebar`;
// re-exported here under the paths existing callers use. The Smithay
// texture lifecycle and fontdue painting below stay Kit-specific.
pub(crate) use glint::titlebar::{
    blend, pixel_index, premultiply, rounded_offset_row_span, span_pixel_window,
};
use glint::titlebar::{
    brighten, clamped_radii, desaturate, ellipsize_to_width, fill_coverage, glyph_contrast_color,
    icon_is_symbolic, rounded_sdf, stroke_coverage, tint_by_luminance,
};

/// Traffic-light index: close.
pub const CLOSE: usize = 0;
/// Traffic-light index: minimize.
pub const MINIMIZE: usize = 1;
/// Traffic-light index: maximize.
pub const MAXIMIZE: usize = 2;

/// Horizontal alignment of one titlebar slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Align {
    /// Left edge.
    Left,
    /// Centered.
    Center,
    /// Right edge.
    Right,
}

/// Maps the configured slot alignment onto the shared Glint slot.
fn slot_of(align: Align) -> crate::titlebar_frame::Slot {
    match align {
        Align::Left => crate::titlebar_frame::Slot::Left,
        Align::Center => crate::titlebar_frame::Slot::Center,
        Align::Right => crate::titlebar_frame::Slot::Right,
    }
}

/// One traffic-light button's configuration.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ButtonStyle {
    /// Whether the button is shown.
    pub enabled: bool,
    /// Glyph colour.
    pub color: [f32; 4],
    /// Whether a filled circle is drawn.
    pub background: bool,
    /// Circle fill colour.
    pub background_color: [f32; 4],
    /// Whether an outline is drawn.
    pub outline: bool,
    /// Outline colour.
    pub outline_color: [f32; 4],
    /// Circle radius.
    pub radius: i32,
}

/// Parsed titlebar configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    /// `tb_enabled`.
    pub enabled: bool,
    /// Bar height in logical pixels.
    pub height: i32,
    /// Top corner radius.
    pub radius: i32,
    /// Bottom corner radius when attached.
    pub bottom_radius: i32,
    /// Gap between bar and content when not attached.
    pub gap: i32,
    /// Whether the bar touches the window content.
    pub attached: bool,
    /// Whether the attached window's top corners are squared.
    pub square_window_top: bool,
    /// Dim titlebar details when unfocused.
    pub dim_unfocused: bool,
    /// Wrap the outline in the compositor border colour.
    pub border_wrap: bool,
    /// Compositor border colour.
    pub border_color: [f32; 4],
    /// Compositor border width.
    pub border_width: i32,
    /// Bar opacity multiplier.
    pub opacity: f32,
    /// Focused background.
    pub background: [f32; 4],
    /// Unfocused background.
    pub background_unfocused: [f32; 4],
    /// Focused foreground.
    pub foreground: [f32; 4],
    /// Unfocused foreground.
    pub foreground_unfocused: [f32; 4],
    /// Bar outline colour.
    pub outline: [f32; 4],
    /// Bar outline width.
    pub outline_width: i32,
    /// Whether a drop shadow is drawn.
    pub shadow: bool,
    /// Shadow spread in pixels.
    pub shadow_size: i32,
    /// Shadow blur radius in pixels.
    pub shadow_blur: f32,
    /// Shadow colour.
    pub shadow_color: [f32; 4],
    /// Font family.
    pub font: String,
    /// Font size in logical pixels.
    pub font_size: f32,
    /// Font weight (100..=900).
    pub font_weight: u16,
    /// Letter tracking added after every glyph except the last,
    /// in logical pixels (can be negative).
    #[serde(default)]
    pub font_letter_spacing: f32,
    /// Variable-font axes `(tag, value)` requests, e.g.
    /// `[("wght", 700.0), ("ROND", 100.0)]`. Axes the resolved face
    /// does not support (static fonts included) are silently
    /// dropped; `wght` overrides `font_weight` for face selection.
    /// Note fontdue rasterizes the default instance, so axes other
    /// than `wght` are validated/stored but cannot affect glyphs
    /// until a variation-capable rasterizer lands.
    #[serde(default)]
    pub font_axes: Vec<(String, f32)>,
    /// Horizontal bar padding.
    pub padding_x: i32,
    /// Vertical bar padding.
    pub padding_y: i32,
    /// Traffic-light slot.
    pub slot_traffic: Align,
    /// Title slot.
    pub slot_title: Align,
    /// Icon slot.
    pub slot_icon: Align,
    /// Visual order of the traffic lights.
    pub traffic_order: [usize; 3],
    /// Traffic-light radius.
    pub traffic_radius: i32,
    /// Gap between traffic lights.
    pub traffic_gap: i32,
    /// Inset of the traffic-light group.
    pub traffic_padding: i32,
    /// Button styles indexed by [`CLOSE`], [`MINIMIZE`], [`MAXIMIZE`].
    pub buttons: [ButtonStyle; 3],
    /// Whether an app-id badge is drawn.
    pub icon: bool,
    /// App-id badge size.
    pub icon_size: i32,
    /// Badge corner radius.
    pub icon_radius: i32,
    /// Monochromeize the resolved icon before the accent tint.
    pub icon_monochrome: bool,
    /// Font family for the letter fallback icon (empty = titlebar font).
    pub fallback_font: String,
    /// Font weight for the letter fallback icon (0 = titlebar weight).
    pub fallback_font_weight: u16,
    /// Whether glyphs are always drawn.
    pub glyph_always: bool,
    /// Whether a double click on the bar toggles maximize.
    pub double_click_maximize: bool,
    /// Whether a separator is drawn along the bottom edge of the bar.
    pub bottom_outline: bool,
    /// Separator thickness in pixels.
    pub bottom_outline_width: i32,
    /// Separator colour, straight RGB.
    #[serde(with = "crate::settings::rgb")]
    pub bottom_outline_color: [f32; 3],
    /// Separator opacity, 0..=1.
    pub bottom_outline_opacity: f32,
    /// Horizontal edge where the titlebar is attached (`top` or `bottom`).
    #[serde(default)]
    pub position: glint::titlebar::TitlebarPosition,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            enabled: true,
            height: 38,
            radius: 13,
            bottom_radius: 0,
            gap: 0,
            attached: true,
            square_window_top: true,
            dim_unfocused: false,
            border_wrap: true,
            border_color: [0.286, 0.278, 0.243, 0.8],
            border_width: 1,
            opacity: 1.0,
            background: [0.106, 0.11, 0.125, 0.94],
            background_unfocused: [0.106, 0.11, 0.125, 0.85],
            foreground: [1.0, 1.0, 1.0, 1.0],
            foreground_unfocused: [1.0, 1.0, 1.0, 0.67],
            outline: [1.0, 1.0, 1.0, 0.12],
            outline_width: 1,
            shadow: true,
            shadow_size: 18,
            shadow_blur: 16.0,
            shadow_color: [0.0, 0.0, 0.0, 0.4],
            font: "Google Sans Flex".into(),
            font_size: 15.0,
            font_weight: 700,
            font_letter_spacing: 0.0,
            font_axes: Vec::new(),
            padding_x: 12,
            padding_y: 0,
            slot_traffic: Align::Left,
            slot_title: Align::Center,
            slot_icon: Align::Right,
            traffic_order: [CLOSE, MINIMIZE, MAXIMIZE],
            traffic_radius: 7,
            traffic_gap: 8,
            traffic_padding: 14,
            buttons: [
                ButtonStyle {
                    enabled: true,
                    color: [1.0, 0.373, 0.341, 1.0],
                    background: true,
                    background_color: [1.0, 0.373, 0.341, 1.0],
                    outline: false,
                    outline_color: [0.0, 0.0, 0.0, 0.25],
                    radius: 7,
                },
                ButtonStyle {
                    enabled: true,
                    color: [0.996, 0.737, 0.18, 1.0],
                    background: true,
                    background_color: [0.996, 0.737, 0.18, 1.0],
                    outline: false,
                    outline_color: [0.0, 0.0, 0.0, 0.25],
                    radius: 7,
                },
                ButtonStyle {
                    enabled: true,
                    color: [0.157, 0.784, 0.251, 1.0],
                    background: true,
                    background_color: [0.157, 0.784, 0.251, 1.0],
                    outline: false,
                    outline_color: [0.0, 0.0, 0.0, 0.25],
                    radius: 7,
                },
            ],
            icon: true,
            icon_size: 22,
            icon_radius: 6,
            icon_monochrome: true,
            fallback_font: String::new(),
            fallback_font_weight: 0,
            glyph_always: false,
            double_click_maximize: false,
            bottom_outline: false,
            bottom_outline_width: 1,
            bottom_outline_color: [1.0, 1.0, 1.0],
            bottom_outline_opacity: 0.16,
            position: glint::titlebar::TitlebarPosition::Top,
        }
    }
}

fn sanitize_color(color: &mut [f32; 4]) {
    for channel in color {
        if !channel.is_finite() {
            *channel = 0.0;
        }
        *channel = channel.clamp(0.0, 1.0);
    }
}

impl Style {
    /// Clamps hostile or accidental configuration values into safe ranges.
    pub fn sanitize(&mut self) {
        self.height = self.height.clamp(1, 256);
        self.radius = self.radius.clamp(0, 128);
        self.bottom_radius = self.bottom_radius.clamp(0, 128);
        self.gap = self.gap.clamp(0, 128);
        if !self.opacity.is_finite() {
            self.opacity = 1.0;
        }
        self.opacity = self.opacity.clamp(0.0, 1.0);
        self.bottom_outline_width = self.bottom_outline_width.clamp(0, 16);
        for channel in &mut self.bottom_outline_color {
            if !channel.is_finite() {
                *channel = 0.0;
            }
            *channel = channel.clamp(0.0, 1.0);
        }
        if !self.bottom_outline_opacity.is_finite() {
            self.bottom_outline_opacity = 0.0;
        }
        self.bottom_outline_opacity = self.bottom_outline_opacity.clamp(0.0, 1.0);
        self.shadow_size = self.shadow_size.clamp(0, 128);
        if !self.shadow_blur.is_finite() {
            self.shadow_blur = 0.0;
        }
        self.shadow_blur = self.shadow_blur.clamp(0.0, 128.0);
        if !self.font_size.is_finite() {
            self.font_size = 15.0;
        }
        self.font_size = self.font_size.clamp(4.0, 128.0);
        self.font_weight = self.font_weight.clamp(100, 900);
        if !self.font_letter_spacing.is_finite() {
            self.font_letter_spacing = 0.0;
        }
        self.font_letter_spacing = self.font_letter_spacing.clamp(-4.0, 32.0);
        // Keep only well-formed axis requests: 4-byte graphic tags
        // with finite values, last value per tag wins. Unsupported
        // axes are dropped silently at load time (see load_font).
        {
            let mut axes: Vec<(String, f32)> = Vec::with_capacity(self.font_axes.len());
            for (tag, value) in self.font_axes.drain(..) {
                let tag = tag.trim().to_owned();
                if tag.len() != 4
                    || !tag.bytes().all(|b| (0x21..=0x7e).contains(&b))
                    || !value.is_finite()
                {
                    continue;
                }
                let value = value.clamp(-10000.0, 10000.0);
                if let Some(existing) = axes.iter_mut().find(|(t, _)| *t == tag) {
                    existing.1 = value;
                } else {
                    axes.push((tag, value));
                }
            }
            self.font_axes = axes;
        }
        if self.fallback_font_weight > 0 {
            self.fallback_font_weight = self.fallback_font_weight.clamp(100, 900);
        }
        self.padding_x = self.padding_x.clamp(0, 512);
        self.padding_y = self.padding_y.clamp(0, 256);
        self.outline_width = self.outline_width.clamp(0, 32);
        self.traffic_radius = self.traffic_radius.clamp(0, 64);
        self.traffic_gap = self.traffic_gap.clamp(0, 128);
        self.traffic_padding = self.traffic_padding.clamp(0, 512);
        // Keep traffic_order a valid permutation so hostile configs
        // cannot index out of bounds or overwrite hit rects in Bar::update.
        {
            let mut order = [0usize; 3];
            let mut seen = [false; 3];
            let mut len = 0usize;
            for index in self.traffic_order {
                if index < 3 && !seen[index] {
                    order[len] = index;
                    seen[index] = true;
                    len += 1;
                }
            }
            for index in 0..3 {
                if !seen[index] {
                    order[len] = index;
                    len += 1;
                }
            }
            self.traffic_order = order;
        }
        self.icon_size = self.icon_size.clamp(0, 128);
        self.icon_radius = self.icon_radius.clamp(0, 64);
        // Family names arrive from config files and Settings alike:
        // trim padding (a padded name misses every fontdb query) and
        // fall back to the bundled default when empty, instead of
        // letting the query's generic-sans fallback silently swap in
        // an unrelated face. Truncation must land on a char boundary.
        self.font = self.font.trim().to_owned();
        if self.font.is_empty() {
            self.font = "Google Sans Flex".into();
        }
        self.fallback_font = self.fallback_font.trim().to_owned();
        for name in [&mut self.font, &mut self.fallback_font] {
            if name.len() > 256 {
                let mut end = 256;
                while end > 0 && !name.is_char_boundary(end) {
                    end -= 1;
                }
                name.truncate(end);
            }
        }
        for color in [
            &mut self.border_color,
            &mut self.background,
            &mut self.background_unfocused,
            &mut self.foreground,
            &mut self.foreground_unfocused,
            &mut self.outline,
            &mut self.shadow_color,
        ] {
            sanitize_color(color);
        }
        for button in &mut self.buttons {
            button.radius = button.radius.clamp(0, 64);
            sanitize_color(&mut button.color);
            sanitize_color(&mut button.background_color);
            sanitize_color(&mut button.outline_color);
        }
    }

    /// Height reserved above the client surface.
    #[must_use]
    pub fn reserved(&self) -> i32 {
        if self.enabled {
            self.height + self.gap
        } else {
            0
        }
    }

    /// Builds a style from the Python-supplied settings.
    #[must_use]
    pub fn from_settings(settings: &crate::settings::Settings) -> Self {
        settings.titlebar.clone()
    }
}

impl Default for ButtonStyle {
    fn default() -> Self {
        Self {
            enabled: true,
            color: [1.0, 1.0, 1.0, 1.0],
            background: true,
            background_color: [1.0, 1.0, 1.0, 1.0],
            outline: false,
            outline_color: [0.0, 0.0, 0.0, 0.25],
            radius: 7,
        }
    }
}

// ── font cache ──────────────────────────────────────────────────────────

fn fonts() -> &'static Mutex<fontdb::Database> {
    static FONTS: OnceLock<Mutex<fontdb::Database>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut database = fontdb::Database::new();
        database.load_system_fonts();
        // Only fall back to manual directory scans when fontconfig yielded no faces.
        if database.is_empty() {
            for directory in [
                "/usr/share/fonts",
                "/usr/local/share/fonts",
                "/usr/share/X11/fonts",
            ] {
                database.load_fonts_dir(directory);
            }
            if let Some(home) = std::env::var_os("HOME") {
                let home = std::path::PathBuf::from(home);
                database.load_fonts_dir(home.join(".fonts"));
                database.load_fonts_dir(home.join(".local/share/fonts"));
            }
        }
        Mutex::new(database)
    })
}

fn query_face_id(database: &fontdb::Database, family: &str, weight: u16) -> Option<fontdb::ID> {
    let wanted = fontdb::Weight(weight);
    let mut ids = Vec::new();
    // Variable-font naming drift: configs write both "Allo" and
    // "Allo Variable" for the same installed face. Try the exact
    // name, both Variable spellings, then a stem prefix scan —
    // otherwise the query misses and the generic fallback list
    // silently substitutes an unrelated sans.
    let mut candidates = vec![family.to_owned()];
    if let Some(stem) = family.strip_suffix(" Variable") {
        candidates.push(stem.to_owned());
    } else if !family
        .to_ascii_lowercase()
        .ends_with(" variable")
    {
        candidates.push(format!("{family} Variable"));
    }
    for candidate in &candidates {
        if let Some(id) = database.query(&fontdb::Query {
            families: &[fontdb::Family::Name(candidate)],
            weight: wanted,
            ..fontdb::Query::default()
        }) {
            ids.push(id);
            break;
        }
    }
    if ids.is_empty() {
        for candidate in &candidates {
            let prefix = format!("{} ", candidate.trim());
            if let Some(face) = database.faces().find(|face| {
                face.families.iter().any(|(name, _)| {
                    name.len() > prefix.len()
                        && name[..prefix.len()].eq_ignore_ascii_case(&prefix)
                })
            }) {
                ids.push(face.id);
                break;
            }
        }
    }
    if ids.is_empty() {
        // The requested family (exact, Variable-stem and prefix scans)
        // matched nothing: say so before substituting, or a typo'd or
        // not-yet-installed family silently renders in an unrelated
        // sans and the titlebar looks like the setting was ignored.
        tracing::warn!(
            family,
            weight,
            "titlebar font family not found; substituting a system sans"
        );
    }
    if ids.is_empty() {
        // Distributions ship different default families. Ask for the
        // common sans families directly; fontdb's generic `SansSerif`
        // alias defaults to Arial, which minimal images do not have.
        for candidate in [
            "DejaVu Sans",
            "Liberation Sans",
            "Noto Sans",
            "FreeSans",
            "Cantarell",
            "Ubuntu",
            "Adwaita Sans",
            "sans-serif",
        ] {
            if candidate == family {
                continue;
            }
            if let Some(id) = database.query(&fontdb::Query {
                families: &[fontdb::Family::Name(candidate)],
                weight: wanted,
                ..fontdb::Query::default()
            }) {
                ids.push(id);
                break;
            }
        }
    }
    if ids.is_empty() {
        // Last resort: any upright face, closest weight first.
        let mut faces: Vec<_> = database
            .faces()
            .filter(|face| face.style == fontdb::Style::Normal)
            .collect();
        faces.sort_by_key(|face| {
            (
                i32::from(face.weight.0).abs_diff(i32::from(weight)),
                u8::from(face.monospaced),
            )
        });
        ids.extend(faces.first().map(|face| face.id));
    }
    ids.first().copied()
}

fn fontdue_rasterizes_ascii(font: &Font) -> bool {
    let mut mapped = 0usize;
    let mut painted = 0usize;
    for ch in ['A', 'H', 'M', 'a', 'e', 'o'] {
        if font.lookup_glyph_index(ch) != 0 {
            mapped += 1;
            let (metrics, bitmap) = font.rasterize(ch, 16.0);
            if metrics.width > 0 && metrics.height > 0 && bitmap.iter().any(|&v| v > 0) {
                painted += 1;
            }
        }
    }
    mapped == 0 || painted * 2 >= mapped
}

pub(crate) fn load_font(family: &str, weight: u16) -> Option<Arc<Font>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, u16), Option<Arc<Font>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (family.to_owned(), weight);
    if let Some(cached) = cache.lock().unwrap().get(&key) {
        return cached.clone();
    }
    if let Some(bytes) = crate::fonts::face(family, weight) {
        let loaded = Font::from_bytes(bytes, FontSettings::default())
            .ok()
            .map(Arc::new);
        cache.lock().unwrap().insert(key, loaded.clone());
        return loaded;
    }
    let loaded = {
        let database = fonts().lock().unwrap();
        let id = match query_face_id(&database, family, weight) {
            Some(id) => id,
            None => return None,
        };
        database.with_face_data(id, |data, face_index| {
            Font::from_bytes(
                data,
                FontSettings {
                    collection_index: face_index,
                    ..FontSettings::default()
                },
            )
            .ok()
            .map(Arc::new)
        })?
    };
    let loaded = match loaded {
        Some(font) if !fontdue_rasterizes_ascii(&font) => {
            tracing::warn!(
                family,
                weight,
                "system font drops glyphs in fontdue; falling back to bundled Google Sans Flex"
            );
            crate::fonts::face("Google Sans Flex", weight)
                .and_then(|bytes| Font::from_bytes(bytes, FontSettings::default()).ok())
                .map(Arc::new)
                .or(Some(font))
        }
        other => other,
    };
    if loaded.is_none() {
        tracing::warn!(family, weight, "titlebar font not found");
    }
    cache.lock().unwrap().insert(key, loaded.clone());
    loaded
}

/// Variation axes `(tag, min, default, max)` the face resolved for
/// `(family, weight)` actually declares. Bundled static instances
/// declare none. Cached per (family, weight); parse failures and
/// missing faces yield an empty list (axes silently dropped).
fn supported_font_axes(family: &str, weight: u16) -> Arc<Vec<(String, f32, f32, f32)>> {
    static CACHE: OnceLock<
        Mutex<HashMap<(String, u16), Arc<Vec<(String, f32, f32, f32)>>>>,
    > = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (family.to_owned(), weight);
    if let Some(cached) = cache.lock().unwrap().get(&key) {
        return Arc::clone(cached);
    }
    let parse = |data: &[u8], index: u32| -> Vec<(String, f32, f32, f32)> {
        let Ok(face) = ttf_parser::Face::parse(data, index) else {
            return Vec::new();
        };
        face.variation_axes()
            .into_iter()
            .filter_map(|axis| {
                let tag = String::from_utf8_lossy(&axis.tag.to_bytes()).into_owned();
                if tag.len() == 4 {
                    Some((tag, axis.min_value, axis.def_value, axis.max_value))
                } else {
                    None
                }
            })
            .collect()
    };
    let axes: Vec<(String, f32, f32, f32)> =
        if let Some(bytes) = crate::fonts::face(family, weight) {
            parse(bytes, 0)
        } else {
            let database = fonts().lock().unwrap();
            match query_face_id(&database, family, weight) {
                Some(id) => database
                    .with_face_data(id, |data, index| parse(data, index))
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        };
    let axes = Arc::new(axes);
    cache.lock().unwrap().insert(key, Arc::clone(&axes));
    axes
}

/// Resolves the titlebar font for `style`: a `wght` axis request
/// overrides `font_weight` for face selection — clamped to the
/// face's own range when it declares the axis, otherwise to
/// 100..=1000 so static families (bundled instances and system
/// fonts alike) pick their nearest weight face. Every other
/// supported axis is validated and clamped here but silently
/// dropped by the rasterizer (fontdue draws the default instance).
/// Unsupported non-`wght` axes vanish without a trace.
pub(crate) fn titlebar_font(style: &Style) -> Option<Arc<Font>> {
    let mut weight = style.font_weight;
    if !style.font_axes.is_empty() {
        let supported = supported_font_axes(&style.font, style.font_weight);
        for (tag, value) in &style.font_axes {
            let range = supported
                .iter()
                .find(|(name, _, _, _)| name == tag)
                .map(|(_, min, _, max)| (*min, *max));
            if let Some((min, max)) = range {
                if tag == "wght" {
                    weight = value.clamp(min, max).round() as u16;
                }
                // Other supported axes: validated/clamped above,
                // dropped here (see `Style::font_axes` docs).
            } else if tag == "wght" {
                weight = value.clamp(100.0, 1000.0).round() as u16;
            }
        }
    }
    load_font(&style.font, weight)
}

// ── pixel painting ──────────────────────────────────────────────────────

fn clamped_bounds(
    pixels_len: usize,
    stride: usize,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
) -> (i32, i32, i32, i32) {
    if stride == 0 {
        return (0, 0, 0, 0);
    }
    let width = (stride / 4) as i64;
    let height = (pixels_len / stride) as i64;
    (
        i64::from(x0).clamp(0, width) as i32,
        i64::from(y0).clamp(0, height) as i32,
        i64::from(x1).clamp(0, width) as i32,
        i64::from(y1).clamp(0, height) as i32,
    )
}

/// Writes one fully-covered pixel: direct byte store over transparent
/// destination (the common interior case), exact float blend otherwise.
fn write_full_pixel(dst: &mut [u8], src: [f32; 4], bytes: [u8; 4]) {
    if dst == [0, 0, 0, 0] {
        dst.copy_from_slice(&bytes);
    } else {
        blend(dst, src);
    }
}

fn premultiplied_bytes(color: [f32; 4]) -> [u8; 4] {
    let p = premultiply(color, 1.0);
    [
        (p[0] * 255.0).round() as u8,
        (p[1] * 255.0).round() as u8,
        (p[2] * 255.0).round() as u8,
        (p[3] * 255.0).round() as u8,
    ]
}

/// Per-pixel distance-AA fill used only for hostile geometry that the
/// span fast path rejects (non-finite/negative/huge radii).
fn fill_rounded_slow(
    pixels: &mut [u8],
    stride: usize,
    origin_x: i32,
    origin_y: i32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    width: f32,
    height: f32,
    radii: [f32; 4],
    color: [f32; 4],
) {
    for py in y0..y1 {
        for px in x0..x1 {
            let cx = px as f32 - origin_x as f32 + 0.5;
            let cy = py as f32 - origin_y as f32 + 0.5;
            let sdf = rounded_sdf(cx, cy, width, height, radii);
            if !sdf.is_finite() {
                continue;
            }
            let coverage = fill_coverage(sdf);
            if coverage <= 0.0 {
                continue;
            }
            if let Some(index) = pixel_index(pixels.len(), stride, px, py) {
                blend(&mut pixels[index..index + 4], premultiply(color, coverage));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_aa_range(
    pixels: &mut [u8],
    stride: usize,
    origin_x: i32,
    by: f32,
    py: i32,
    lo: i32,
    hi: i32,
    width: f32,
    height: f32,
    radii: [f32; 4],
    color: [f32; 4],
) {
    if lo > hi {
        return;
    }
    let row = py as usize * stride;
    for px in lo..=hi {
        let cx = px as f32 - origin_x as f32 + 0.5;
        let sdf = rounded_sdf(cx, by, width, height, radii);
        if !sdf.is_finite() {
            continue;
        }
        let coverage = fill_coverage(sdf);
        if coverage <= 0.0 {
            continue;
        }
        let index = row + px as usize * 4;
        if let Some(dst) = pixels.get_mut(index..index + 4) {
            blend(dst, premultiply(color, coverage));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_aa_range(
    pixels: &mut [u8],
    stride: usize,
    origin_x: i32,
    by: f32,
    py: i32,
    lo: i32,
    hi: i32,
    width: f32,
    height: f32,
    radii: [f32; 4],
    half: f32,
    color: [f32; 4],
    full_src: [f32; 4],
    full_bytes: [u8; 4],
) {
    if lo > hi {
        return;
    }
    let row = py as usize * stride;
    for px in lo..=hi {
        let cx = px as f32 - origin_x as f32 + 0.5;
        let sdf = rounded_sdf(cx, by, width, height, radii);
        if !sdf.is_finite() {
            continue;
        }
        let coverage = stroke_coverage(sdf, half);
        if coverage <= 0.0 {
            continue;
        }
        let index = row + px as usize * 4;
        let Some(dst) = pixels.get_mut(index..index + 4) else {
            continue;
        };
        if coverage >= 1.0 {
            write_full_pixel(dst, full_src, full_bytes);
        } else {
            blend(dst, premultiply(color, coverage));
        }
    }
}

/// Paints one row segment of the exterior shadow band via the alpha
/// LUT. Segment-slice iteration keeps per-pixel bounds checks out of
/// the loop (they dominate in unoptimised builds).
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn paint_shadow_segment(
    seg: &mut [u8],
    start_px: i32,
    shadow_pad: i32,
    by: f32,
    width: f32,
    height: f32,
    radii: [f32; 4],
    blur: f32,
    alpha_scale: f32,
    attached: bool,
    lut: &[[u8; 4]; 256],
) {
    for (i, dst) in seg.chunks_exact_mut(4).enumerate() {
        let px = start_px + i as i32;
        let bx = px as f32 - shadow_pad as f32 + 0.5;
        let sdf = rounded_sdf(bx, by, width, height, radii);
        // Exterior only: interior shadow showed through the translucent
        // bar background as a dark vertical-center gradient (strongest
        // at the SDF minimum in the middle of the bar).
        if sdf <= 0.0 {
            continue;
        }
        // Attached bars fuse to the content: shadow inside the content
        // rect (below-bar rows, rounded bottom corner notches) would
        // paint a dark band over the window surface.
        if attached && bx >= 0.0 && bx <= width && by >= 0.0 && by <= height {
            continue;
        }
        // Blurred-edge profile: a gaussian-blurred shape sits at half
        // strength on its edge, so ramp 0.5 -> 0 over `blur` instead of
        // starting at full alpha, which read as a hard dark rim.
        let t = (sdf / blur).clamp(0.0, 1.0);
        let smooth = t * t * (3.0 - 2.0 * t);
        let alpha = alpha_scale * 0.5 * (1.0 - smooth);
        if alpha <= 0.001 {
            continue;
        }
        let byte = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        dst.copy_from_slice(&lut[byte as usize]);
    }
}

pub(crate) fn fill_rounded(
    pixels: &mut [u8],
    stride: usize,
    bounds: (i32, i32, i32, i32),
    width: f32,
    height: f32,
    radii: [f32; 4],
    color: [f32; 4],
) {
    let (origin_x, origin_y) = (bounds.0, bounds.1);
    let (x0, y0, x1, y1) =
        clamped_bounds(pixels.len(), stride, bounds.0, bounds.1, bounds.2, bounds.3);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let Some(rc) = clamped_radii(width, height, radii) else {
        if width.is_finite() && height.is_finite() {
            fill_rounded_slow(
                pixels, stride, origin_x, origin_y, x0, y0, x1, y1, width, height, radii, color,
            );
        }
        return;
    };
    let full_src = premultiply(color, 1.0);
    let full_bytes = premultiplied_bytes(color);
    // Repeating pattern for memcpy-fast fully-covered runs over a
    // transparent destination (interior of a fresh bar texture);
    // non-zero destinations fall back to per-pixel blending.
    let mut pattern = vec![0u8; (x1 - x0) as usize * 4];
    for chunk in pattern.chunks_exact_mut(4) {
        chunk.copy_from_slice(&full_bytes);
    }
    // One `memcmp` per row (via slice equality) decides whether the
    // run destination is fully transparent; a per-pixel probe loop
    // would cost more than the copy it enables in unoptimised builds.
    let zeros = vec![0u8; pattern.len()];
    for py in y0..y1 {
        let by = py as f32 - origin_y as f32 + 0.5;
        let Some((dlo, dhi)) = rounded_offset_row_span(by, width, height, rc, 0.5) else {
            continue;
        };
        if dhi < dlo {
            continue;
        }
        // Fully covered run: pixels inside the shape eroded by 0.5.
        let (mut flo, mut fhi) = match rounded_offset_row_span(by, width, height, rc, -0.5) {
            Some((elo, ehi)) if ehi >= elo => {
                let (lo, hi) = span_pixel_window(origin_x, elo, ehi, 0);
                (lo.max(x0), hi.min(x1 - 1))
            }
            _ => (1, 0),
        };
        // Verify run endpoints against the exact SDF (span arithmetic is
        // exact up to float rounding; this makes the run provably inside).
        while flo <= fhi {
            let sdf = rounded_sdf(flo as f32 - origin_x as f32 + 0.5, by, width, height, radii);
            if sdf <= -0.5 {
                break;
            }
            flo += 1;
        }
        while fhi >= flo {
            let sdf = rounded_sdf(fhi as f32 - origin_x as f32 + 0.5, by, width, height, radii);
            if sdf <= -0.5 {
                break;
            }
            fhi -= 1;
        }
        let (dpx_lo, dpx_hi) = span_pixel_window(origin_x, dlo, dhi, 1);
        let aa_lo = dpx_lo.max(x0);
        let aa_hi = dpx_hi.min(x1 - 1);
        if flo <= fhi {
            let row = py as usize * stride;
            let seg_start = row + flo as usize * 4;
            let seg_end = row + (fhi as usize + 1) * 4;
            if let Some(seg) = pixels.get_mut(seg_start..seg_end) {
                if seg.len() <= zeros.len() && &seg[..] == &zeros[..seg.len()] {
                    seg.copy_from_slice(&pattern[..seg.len()]);
                } else {
                    for dst in seg.chunks_exact_mut(4) {
                        write_full_pixel(dst, full_src, full_bytes);
                    }
                }
            }
            fill_aa_range(
                pixels,
                stride,
                origin_x,
                by,
                py,
                aa_lo,
                (flo - 1).min(aa_hi),
                width,
                height,
                radii,
                color,
            );
            fill_aa_range(
                pixels,
                stride,
                origin_x,
                by,
                py,
                (fhi + 1).max(aa_lo),
                aa_hi,
                width,
                height,
                radii,
                color,
            );
        } else {
            fill_aa_range(
                pixels, stride, origin_x, by, py, aa_lo, aa_hi, width, height, radii, color,
            );
        }
    }
}

pub(crate) fn stroke_rounded(
    pixels: &mut [u8],
    stride: usize,
    bounds: (i32, i32, i32, i32),
    width: f32,
    height: f32,
    radii: [f32; 4],
    thickness: f32,
    color: [f32; 4],
) {
    let (origin_x, origin_y) = (bounds.0, bounds.1);
    let (x0, y0, x1, y1) =
        clamped_bounds(pixels.len(), stride, bounds.0, bounds.1, bounds.2, bounds.3);
    if x1 <= x0 || y1 <= y0 || !thickness.is_finite() {
        return;
    }
    let half = thickness * 0.5;
    if half < 0.0 {
        return;
    }
    let Some(rc) = clamped_radii(width, height, radii) else {
        // Hostile geometry: per-pixel distance AA over the bounds.
        for py in y0..y1 {
            for px in x0..x1 {
                let cx = px as f32 - origin_x as f32 + 0.5;
                let cy = py as f32 - origin_y as f32 + 0.5;
                let sdf = rounded_sdf(cx, cy, width, height, radii);
                if !sdf.is_finite() {
                    continue;
                }
                let coverage = stroke_coverage(sdf, half);
                if coverage <= 0.0 {
                    continue;
                }
                if let Some(index) = pixel_index(pixels.len(), stride, px, py) {
                    blend(&mut pixels[index..index + 4], premultiply(color, coverage));
                }
            }
        }
        return;
    };
    let full_src = premultiply(color, 1.0);
    let full_bytes = premultiplied_bytes(color);
    let band = half + 0.5;
    for py in y0..y1 {
        let by = py as f32 - origin_y as f32 + 0.5;
        let Some((olo, ohi)) = rounded_offset_row_span(by, width, height, rc, band) else {
            continue;
        };
        if ohi < olo {
            continue;
        }
        let (win_lo, win_hi) = span_pixel_window(origin_x, olo, ohi, 1);
        let lo = win_lo.max(x0);
        let hi = win_hi.min(x1 - 1);
        // Hole: shape eroded by `band` (sdf <= −band ⇒ coverage 0). The
        // segments include the hole boundary pixels so any float error
        // in the span falls back to exact per-pixel coverage there.
        match rounded_offset_row_span(by, width, height, rc, -band) {
            Some((hlo, hhi)) if hhi >= hlo => {
                let (hole_lo, hole_hi) = span_pixel_window(origin_x, hlo, hhi, 0);
                stroke_aa_range(
                    pixels,
                    stride,
                    origin_x,
                    by,
                    py,
                    lo,
                    hole_lo.min(hi),
                    width,
                    height,
                    radii,
                    half,
                    color,
                    full_src,
                    full_bytes,
                );
                stroke_aa_range(
                    pixels,
                    stride,
                    origin_x,
                    by,
                    py,
                    hole_hi.max(lo),
                    hi,
                    width,
                    height,
                    radii,
                    half,
                    color,
                    full_src,
                    full_bytes,
                );
            }
            _ => {
                stroke_aa_range(
                    pixels, stride, origin_x, by, py, lo, hi, width, height, radii, half, color,
                    full_src, full_bytes,
                );
            }
        }
    }
}

fn bitmap_ink_bounds(
    bitmap: &[u8],
    width: usize,
    height: usize,
) -> Option<(usize, usize, usize, usize)> {
    let mut min_x = width;
    let mut max_x = 0;
    let mut min_y = height;
    let mut max_y = 0;
    let mut found = false;
    for y in 0..height {
        for x in 0..width {
            if bitmap[y * width + x] > 8 {
                found = true;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    found.then_some((min_x, max_x + 1, min_y, max_y + 1))
}

const HOVER_ENTER_MS: u64 = 220;
const HOVER_EXIT_MS: u64 = 170;
const GLYPH_REVEAL_ENTER_MS: u64 = 230;
const GLYPH_REVEAL_EXIT_MS: u64 = 170;
const GLYPH_STAGGER_MS: u64 = 22;
const GLYPH_DILATE_MAX: f32 = 0.38;
const GLYPH_REVEAL_MIN_SCALE: f32 = 0.80;

#[inline]
fn sample_bitmap_bilinear(bitmap: &[u8], width: usize, height: usize, x: f32, y: f32) -> f32 {
    if width == 0 || height == 0 || !x.is_finite() || !y.is_finite() {
        return 0.0;
    }
    let bx = x.floor();
    let by = y.floor();
    let fx = x - bx;
    let fy = y - by;
    let ix = bx as i32;
    let iy = by as i32;
    let tap = |px: i32, py: i32| -> f32 {
        if px < 0 || py < 0 || px as usize >= width || py as usize >= height {
            0.0
        } else {
            f32::from(bitmap[py as usize * width + px as usize]) / 255.0
        }
    };
    let c00 = tap(ix, iy);
    let c10 = tap(ix + 1, iy);
    let c01 = tap(ix, iy + 1);
    let c11 = tap(ix + 1, iy + 1);
    (c00 * (1.0 - fx) + c10 * fx) * (1.0 - fy) + (c01 * (1.0 - fx) + c11 * fx) * fy
}

/// Renders a cached glyph centered on its ink bounds with continuous
/// isotropic morphological dilation and optional uniform scaling.
/// Unlike multi-tap multiplicative compositing, radius 0 reproduces the
/// exact single-tap sample so frame 1 of a hover morph never spikes alpha.
#[allow(clippy::too_many_arguments)]
fn blit_glyph_morphed(
    pixels: &mut [u8],
    stride: usize,
    metrics: &fontdue::Metrics,
    bitmap: &[u8],
    ink: (usize, usize, usize, usize),
    center_x: f32,
    center_y: f32,
    scale: f32,
    weight: f32,
    color: [f32; 4],
) {
    let color = premultiply(color, 1.0);
    if metrics.width == 0 || metrics.height == 0 || color[3] <= 0.0 || !scale.is_finite() {
        return;
    }
    let scale = scale.max(0.05);
    let inv_scale = 1.0 / scale;
    let weight = weight.clamp(0.0, 1.0);
    // Dilation radius is stored in destination logical pixels and mapped
    // into source bitmap space so apparent stroke gain stays consistent.
    let r = (GLYPH_DILATE_MAX * weight) * inv_scale;
    let d = r * std::f32::consts::FRAC_1_SQRT_2;
    let dirs = [
        (r, 0.0),
        (-r, 0.0),
        (0.0, r),
        (0.0, -r),
        (d, d),
        (-d, d),
        (d, -d),
        (-d, -d),
    ];
    let (min_x, max_x, min_y, max_y) = ink;
    let ink_cx = (min_x + max_x) as f32 * 0.5;
    let ink_cy = (min_y + max_y) as f32 * 0.5;
    let pad = (GLYPH_DILATE_MAX * weight).ceil() + 2.0;
    let half_w = metrics.width as f32 * 0.5 * scale + pad;
    let half_h = metrics.height as f32 * 0.5 * scale + pad;
    let x0 = (center_x - half_w).floor().max(0.0) as i32;
    let y0 = (center_y - half_h).floor().max(0.0) as i32;
    let x1 = (center_x + half_w).ceil() as i32;
    let y1 = (center_y + half_h).ceil() as i32;
    let (x0, y0, x1, y1) = clamped_bounds(pixels.len(), stride, x0, y0, x1, y1);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    for py in y0..y1 {
        let sy = (py as f32 + 0.5 - center_y) * inv_scale + ink_cy - 0.5;
        for px in x0..x1 {
            let sx = (px as f32 + 0.5 - center_x) * inv_scale + ink_cx - 0.5;
            let base = sample_bitmap_bilinear(bitmap, metrics.width, metrics.height, sx, sy);
            let coverage = if r > 0.0001 {
                let mut peak = base;
                for &(dx, dy) in &dirs {
                    let s = sample_bitmap_bilinear(
                        bitmap,
                        metrics.width,
                        metrics.height,
                        sx - dx,
                        sy - dy,
                    );
                    if s > peak {
                        peak = s;
                    }
                }
                base + (peak - base) * 0.9
            } else {
                base
            };
            if coverage <= 0.001 {
                continue;
            }
            let Some(index) = pixel_index(pixels.len(), stride, px, py) else {
                continue;
            };
            blend(
                &mut pixels[index..index + 4],
                [
                    color[0] * coverage,
                    color[1] * coverage,
                    color[2] * coverage,
                    color[3] * coverage,
                ],
            );
        }
    }
}

/// Harmonizes glyph ink slightly toward the button fill so dark glyphs
/// read as refined charcoal instead of harsh pure black.
fn traffic_glyph_ink(fill: [f32; 4], background: [f32; 4], alpha: f32) -> [f32; 4] {
    let picked = glyph_contrast_color(fill, background, 1.0);
    let (base, mix) = if picked[0] < 0.5 {
        ([0.09, 0.09, 0.09], 0.10)
    } else {
        ([0.95, 0.95, 0.95], 0.08)
    };
    [
        base[0] * (1.0 - mix) + fill[0].clamp(0.0, 1.0) * mix,
        base[1] * (1.0 - mix) + fill[1].clamp(0.0, 1.0) * mix,
        base[2] * (1.0 - mix) + fill[2].clamp(0.0, 1.0) * mix,
        alpha.clamp(0.0, 1.0),
    ]
}

/// A rasterized symbol glyph plus its ink bounds, cached by
/// (face, size, codepoint): hover morphs and resizes redraw the same
/// three traffic glyphs every rebuild, and fontdue rasterization plus
/// the ink-bounds scan dominated that cost.
struct CachedSymbol {
    metrics: fontdue::Metrics,
    bitmap: Vec<u8>,
    ink: Option<(usize, usize, usize, usize)>,
}

fn cached_symbol(filled: bool, px: f32, code: char) -> Option<Arc<CachedSymbol>> {
    static CACHE: OnceLock<Mutex<HashMap<(bool, u32, char), Arc<CachedSymbol>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (filled, px.to_bits(), code);
    if let Some(hit) = cache.lock().unwrap().get(&key) {
        return Some(hit.clone());
    }
    let family = if filled {
        "Material Symbols Rounded Filled"
    } else {
        "Material Symbols Rounded Outlined"
    };
    let font = load_font(family, 500)?;
    let mut layout = layout_text(&font, &code.to_string(), px);
    if layout.glyphs.is_empty() {
        return None;
    }
    let (metrics, bitmap) = layout.glyphs.remove(0);
    let ink = bitmap_ink_bounds(&bitmap, metrics.width, metrics.height);
    let entry = Arc::new(CachedSymbol {
        metrics,
        bitmap,
        ink,
    });
    let mut cache = cache.lock().unwrap();
    if cache.len() > 128 {
        cache.clear();
    }
    cache.insert(key, entry.clone());
    Some(entry)
}

/// Draws a Material Symbols glyph centered by its actual rasterized ink.
///
/// The font's advance box has asymmetric top and side bearings; centering the
/// metrics box leaves the icon visibly high. The bitmap itself is the truth.
pub(crate) fn draw_centered_symbol(
    pixels: &mut [u8],
    stride: usize,
    center_x: f32,
    center_y: f32,
    px: f32,
    code: char,
    filled: bool,
    color: [f32; 4],
) {
    draw_centered_symbol_bold(
        pixels, stride, center_x, center_y, px, code, filled, false, color,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_centered_symbol_bold(
    pixels: &mut [u8],
    stride: usize,
    center_x: f32,
    center_y: f32,
    px: f32,
    code: char,
    filled: bool,
    bold: bool,
    color: [f32; 4],
) {
    draw_centered_symbol_weight(
        pixels,
        stride,
        center_x,
        center_y,
        px,
        code,
        filled,
        if bold { 1.0 } else { 0.0 },
        color,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_centered_symbol_weight(
    pixels: &mut [u8],
    stride: usize,
    center_x: f32,
    center_y: f32,
    px: f32,
    code: char,
    filled: bool,
    weight: f32,
    color: [f32; 4],
) {
    draw_centered_symbol_morph(
        pixels, stride, center_x, center_y, px, code, filled, weight, 1.0, color,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_centered_symbol_morph(
    pixels: &mut [u8],
    stride: usize,
    center_x: f32,
    center_y: f32,
    px: f32,
    code: char,
    filled: bool,
    weight: f32,
    scale: f32,
    color: [f32; 4],
) {
    let Some(glyph) = cached_symbol(filled, px, code) else {
        return;
    };
    let Some(ink) = glyph.ink else {
        return;
    };
    blit_glyph_morphed(
        pixels,
        stride,
        &glyph.metrics,
        &glyph.bitmap,
        ink,
        center_x,
        center_y,
        scale,
        weight,
        color,
    );
}

#[allow(clippy::too_many_arguments)]
#[allow(dead_code)] // Retained primitive for the alternate traffic-light renderer.
fn draw_traffic_symbol(
    pixels: &mut [u8],
    stride: usize,
    cx: f32,
    cy: f32,
    px: f32,
    code: char,
    filled: bool,
    bold: bool,
    color: [f32; 4],
) {
    draw_centered_symbol_bold(pixels, stride, cx, cy, px, code, filled, bold, color);
}

#[allow(clippy::too_many_arguments)]
fn draw_traffic_symbol_morph(
    pixels: &mut [u8],
    stride: usize,
    cx: f32,
    cy: f32,
    px: f32,
    code: char,
    filled: bool,
    weight: f32,
    scale: f32,
    color: [f32; 4],
) {
    draw_centered_symbol_morph(pixels, stride, cx, cy, px, code, filled, weight, scale, color);
}

/// Codepoints for the traffic lights: mango's defaults (`close`, `remove`,
/// `expand_content`). Maximize is `expand_content`, not `fullscreen`: the
/// fullscreen corners span 736/960 of the em and crowd a 14px circle.
fn traffic_glyph_code(index: usize) -> char {
    match index {
        CLOSE => '\u{e5cd}',
        MINIMIZE => '\u{e15b}',
        _ => '\u{f830}',
    }
}

/// Monotonic ease-out cubic transition with optional start delay.
fn hover_ease_delayed(
    from: f32,
    to: f32,
    started: std::time::Instant,
    now: std::time::Instant,
    delay_ms: u64,
    dur_ms: u64,
) -> f32 {
    if (to - from).abs() <= f32::EPSILON || dur_ms == 0 {
        return to;
    }
    let elapsed = now.saturating_duration_since(started).as_secs_f32() * 1000.0;
    let t = (elapsed - delay_ms as f32) / dur_ms as f32;
    if t <= 0.0 {
        return from;
    }
    if t >= 1.0 {
        return to;
    }
    let e = 1.0 - (1.0 - t).powi(3);
    from + (to - from) * e
}

fn hover_duration_ms(from: f32, to: f32) -> u64 {
    if to >= from {
        HOVER_ENTER_MS
    } else {
        HOVER_EXIT_MS
    }
}

fn reveal_duration_ms(from: f32, to: f32) -> u64 {
    if to >= from {
        GLYPH_REVEAL_ENTER_MS
    } else {
        GLYPH_REVEAL_EXIT_MS
    }
}

fn hover_ease(from: f32, to: f32, started: std::time::Instant, now: std::time::Instant) -> f32 {
    hover_ease_delayed(from, to, started, now, 0, hover_duration_ms(from, to))
}

fn fill_circle(pixels: &mut [u8], stride: usize, cx: f32, cy: f32, radius: f32, color: [f32; 4]) {
    let x0 = (cx - radius - 1.0).floor().max(0.0) as i32;
    let y0 = (cy - radius - 1.0).floor().max(0.0) as i32;
    let x1 = (cx + radius + 1.0).ceil() as i32;
    let y1 = (cy + radius + 1.0).ceil() as i32;
    let (x0, y0, x1, y1) = clamped_bounds(pixels.len(), stride, x0, y0, x1, y1);
    if x1 <= x0 || y1 <= y0 || !radius.is_finite() {
        return;
    }
    for py in y0..y1 {
        for px in x0..x1 {
            let pcx = px as f32 + 0.5;
            let pcy = py as f32 + 0.5;
            let dx = pcx - cx;
            let dy = pcy - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            // Distance-based AA: exact ramp for straight edges, first-order
            // on the arc; replaces a 16-tap supersample per edge pixel.
            let coverage = (radius + 0.5 - dist).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                continue;
            }
            if let Some(index) = pixel_index(pixels.len(), stride, px, py) {
                blend(&mut pixels[index..index + 4], premultiply(color, coverage));
            }
        }
    }
}

pub(crate) struct TextLayout {
    pub(crate) width: f32,
    pub(crate) glyphs: Vec<(fontdue::Metrics, Vec<u8>)>,
}

pub(crate) fn layout_text(font: &Font, text: &str, size: f32) -> TextLayout {
    layout_text_spaced(font, text, size, 0.0)
}

/// [`layout_text`] with letter tracking: `spacing` px are added to
/// every glyph advance except the last (so centred text stays
/// centred), baked into `advance_width` where pen layout reads it.
pub(crate) fn layout_text_spaced(
    font: &Font,
    text: &str,
    size: f32,
    spacing: f32,
) -> TextLayout {
    let spacing = if spacing.is_finite() { spacing } else { 0.0 };
    let count = text.chars().count();
    let mut width = 0.0;
    let mut glyphs = Vec::with_capacity(count);
    for (index, ch) in text.chars().enumerate() {
        let (mut metrics, bitmap) = font.rasterize(ch, size);
        if index + 1 < count {
            metrics.advance_width += spacing;
        }
        width += metrics.advance_width;
        glyphs.push((metrics, bitmap));
    }
    TextLayout { width, glyphs }
}

/// First letter for the fallback icon, capitalised, in priority
/// order: desktop-entry name, window title, first capital in the
/// class name, first letter of the class name.
pub(crate) fn fallback_letter(title: &str, app_id: &str) -> String {
    let first = |text: &str| {
        text.chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().to_string())
    };
    if let Some(name) = crate::appicon::desktop_display_name(app_id)
        && let Some(letter) = first(&name)
    {
        return letter;
    }
    if let Some(letter) = first(title) {
        return letter;
    }
    if let Some(c) = app_id.chars().find(|c| c.is_uppercase()) {
        return c.to_string();
    }
    first(app_id).unwrap_or_default()
}

/// [`layout_text`] memoised by (font allocation, size, text). Titlebar
/// rebuilds during window resizes re-rasterize the same title string on
/// every width change; fontdue rasterization per glyph dominates once
/// the background/shadow loops are span-based. Fonts come from
/// [`load_font`]'s permanent cache, so allocation addresses are stable.
pub(crate) fn cached_layout(font: &Arc<Font>, text: &str, size: f32) -> Arc<TextLayout> {
    cached_layout_spaced(font, text, size, 0.0)
}

/// [`cached_layout`] with letter tracking in the cache key.
pub(crate) fn cached_layout_spaced(
    font: &Arc<Font>,
    text: &str,
    size: f32,
    spacing: f32,
) -> Arc<TextLayout> {
    static CACHE: OnceLock<Mutex<HashMap<(usize, u32, u32, String), Arc<TextLayout>>>> =
        OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let spacing = if spacing.is_finite() { spacing } else { 0.0 };
    let key = (
        Arc::as_ptr(font) as usize,
        size.to_bits(),
        spacing.to_bits(),
        text.to_owned(),
    );
    if let Some(hit) = cache.lock().unwrap().get(&key) {
        return hit.clone();
    }
    let entry = Arc::new(layout_text_spaced(font, text, size, spacing));
    let mut cache = cache.lock().unwrap();
    if cache.len() > 128 {
        cache.clear();
    }
    cache.insert(key, entry.clone());
    entry
}

pub(crate) fn draw_text(
    pixels: &mut [u8],
    stride: usize,
    layout: &TextLayout,
    x: f32,
    baseline: f32,
    clip: (f32, f32),
    color: [f32; 4],
) {
    let color = premultiply(color, 1.0);
    let mut pen = x;
    for (metrics, bitmap) in &layout.glyphs {
        let left = pen + metrics.xmin as f32;
        let top = baseline - metrics.ymin as f32 - metrics.height as f32;
        for gy in 0..metrics.height {
            for gx in 0..metrics.width {
                let px = left + gx as f32;
                let py = top + gy as f32;
                if px < clip.0 || px >= clip.1 {
                    continue;
                }
                let coverage = f32::from(bitmap[gy * metrics.width + gx]) / 255.0;
                if coverage <= 0.0 {
                    continue;
                }
                let ix = px as i32;
                let iy = py as i32;
                if ix < 0 || iy < 0 {
                    continue;
                }
                let Some(index) = pixel_index(pixels.len(), stride, ix, iy) else {
                    continue;
                };
                let mut glyph = color;
                glyph[0] *= coverage;
                glyph[1] *= coverage;
                glyph[2] *= coverage;
                glyph[3] *= coverage;
                blend(&mut pixels[index..index + 4], glyph);
            }
        }
        pen += metrics.advance_width;
    }
}

/// Like [`draw_text`], with linear horizontal fade ramps of `fade_w` px at
/// both clip edges so scrolling marquee titles dissolve smoothly.
pub(crate) fn draw_text_faded(
    pixels: &mut [u8],
    stride: usize,
    layout: &TextLayout,
    x: f32,
    baseline: f32,
    clip: (f32, f32),
    fade_w: f32,
    color: [f32; 4],
) {
    let color = premultiply(color, 1.0);
    let fade_w = fade_w.max(0.0);
    let mut pen = x;
    for (metrics, bitmap) in &layout.glyphs {
        let left = pen + metrics.xmin as f32;
        let top = baseline - metrics.ymin as f32 - metrics.height as f32;
        for gy in 0..metrics.height {
            for gx in 0..metrics.width {
                let px = left + gx as f32;
                let py = top + gy as f32;
                if px < clip.0 || px >= clip.1 {
                    continue;
                }
                let mut coverage = f32::from(bitmap[gy * metrics.width + gx]) / 255.0;
                if coverage <= 0.0 {
                    continue;
                }
                if fade_w > 0.0 {
                    let dl = (px - clip.0) / fade_w;
                    let dr = (clip.1 - px) / fade_w;
                    let edge = dl.min(dr).clamp(0.0, 1.0);
                    coverage *= edge;
                    if coverage <= 0.001 {
                        continue;
                    }
                }
                let ix = px as i32;
                let iy = py as i32;
                if ix < 0 || iy < 0 {
                    continue;
                }
                let Some(index) = pixel_index(pixels.len(), stride, ix, iy) else {
                    continue;
                };
                let mut glyph = color;
                glyph[0] *= coverage;
                glyph[1] *= coverage;
                glyph[2] *= coverage;
                glyph[3] *= coverage;
                blend(&mut pixels[index..index + 4], glyph);
            }
        }
        pen += metrics.advance_width;
    }
}

fn titlebar_marquee_enabled() -> bool {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    if let Ok(mut guard) = CACHE.lock() {
        if let Some((at, enabled)) = *guard {
            if at.elapsed() < Duration::from_secs(1) {
                return enabled;
            }
        }
        let enabled = std::env::var_os("HOME")
            .map(|h| std::path::PathBuf::from(h).join(".config/bwliss/preferences.json"))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("titlebarMarquee").and_then(|b| b.as_bool()))
            .unwrap_or(true);
        *guard = Some((Instant::now(), enabled));
        return enabled;
    }
    true
}

/// Ink bounds of `layout` relative to its pen origin, as `(left, right)`
/// with `right` exclusive. `None` when no glyph paints any pixel (e.g. a
/// blank title), so callers can fall back to the advance width.
fn text_ink_bounds(layout: &TextLayout) -> Option<(f32, f32)> {
    let mut pen = 0.0;
    let mut bounds: Option<(f32, f32)> = None;
    for (metrics, bitmap) in &layout.glyphs {
        if metrics.width > 0 && metrics.height > 0 {
            if let Some((min_x, max_x, _, _)) =
                bitmap_ink_bounds(bitmap, metrics.width, metrics.height)
            {
                let left = pen + metrics.xmin as f32 + min_x as f32;
                let right = pen + metrics.xmin as f32 + max_x as f32;
                bounds = Some(match bounds {
                    None => (left, right),
                    Some((l, r)) => (l.min(left), r.max(right)),
                });
            }
        }
        pen += metrics.advance_width;
    }
    bounds
}

/// Pen x, in texture coordinates, at which the title glyphs are drawn.
///
/// Texture coordinates include the shadow pad: the bar starts at
/// `shadow_pad`, so the bar-local position must be shifted by it (the
/// clip bounds in `Bar::update` already are). Centred titles are centred
/// by their rasterized ink when available, so asymmetric side bearings
/// or a trailing space cannot push the visible text off centre; left
/// and right titles keep plain advance-width alignment.
fn title_draw_x(
    align: Align,
    area_x: f32,
    area_width: f32,
    layout: &TextLayout,
    shadow_pad: i32,
) -> f32 {
    let local = match align {
        Align::Left => area_x,
        Align::Right => area_x + (area_width - layout.width).max(0.0),
        Align::Center => match text_ink_bounds(layout) {
            Some((ink_left, ink_right)) => {
                let ink_width = ink_right - ink_left;
                area_x + (area_width - ink_width).max(0.0) * 0.5 - ink_left
            }
            None => area_x + (area_width - layout.width).max(0.0) * 0.5,
        },
    };
    shadow_pad as f32 + local
}

/// The title truncated with a trailing ellipsis to fit `max_width`
/// (logical px at `size`; output scale never enters because bar
/// textures are logical). Widths come from the already-laid-out
/// glyph advances of `full`, so measurement and drawing always
/// agree; the cut itself is the shared Glint
/// [`ellipsize_to_width`] (cluster-safe, trims trailing space,
/// empty when even the ellipsis cannot fit).
fn ellipsized_title(
    font: &Arc<Font>,
    title: &str,
    full: &TextLayout,
    size: f32,
    max_width: f32,
) -> String {
    if full.width <= max_width {
        return title.to_owned();
    }
    let advances: Vec<f32> = full
        .glyphs
        .iter()
        .map(|(metrics, _)| metrics.advance_width)
        .collect();
    let ellipsis_width = cached_layout(font, "\u{2026}", size).width;
    let measure = |candidate: &str| {
        let count = candidate.chars().count().min(advances.len());
        advances[..count].iter().sum::<f32>()
    };
    ellipsize_to_width(title, max_width, "\u{2026}", ellipsis_width, &measure)
}

/// [`ellipsized_title`] as a layout, reusing `full` when the title
/// already fits.
fn ellipsized_title_layout(
    font: &Arc<Font>,
    title: &str,
    full: &Arc<TextLayout>,
    size: f32,
    max_width: f32,
    spacing: f32,
) -> Arc<TextLayout> {
    let fitted = ellipsized_title(font, title, full, size, max_width);
    if fitted == title {
        full.clone()
    } else {
        cached_layout_spaced(font, &fitted, size, spacing)
    }
}

// ── cached bar ──────────────────────────────────────────────────────────

/// State for dragging a window by its titlebar.
#[derive(Clone, Debug)]
pub struct Drag {
    /// Window being moved.
    pub window: smithay::desktop::Window,
    /// Pointer position at the start.
    pub start_pointer: Point<f64, Logical>,
    /// Content position at the start.
    pub start_content: Point<i32, Logical>,
}

/// One client's cached titlebar texture.
#[derive(Clone, Debug)]
pub struct Bar {
    /// Shared-memory texture composited by the renderer.
    pub buffer: MemoryRenderBuffer,
    /// Logical bar width.
    pub width: i32,
    /// Logical bar height.
    pub height: i32,
    /// Shadow padding included around the texture.
    pub pad: i32,
    /// Cached title string.
    pub(crate) title: String,
    /// Cached app id.
    app_id: String,
    /// Cached focus state.
    focused: bool,
    /// Cached style generation marker (width, height, radius, shadow).
    style_key: (i32, i32, i32, i32, i32, i32),
    /// Traffic-light hit rectangles in bar-local coordinates.
    buttons: [Option<Rectangle<i32, Logical>>; 3],
    /// Hovered button index.
    pub hover: Option<usize>,
    /// Resolved app icon (protocol-supplied or desktop-file),
    /// drawn in the icon slot when present.
    pub icon: Option<std::sync::Arc<crate::appicon::DecodedIcon>>,
    /// App id the cached icon was resolved for.
    pub icon_app_id: String,
    /// Full texture size including shadow padding.
    texture_size: Size<i32, Buffer>,
    /// Hover state baked into the current texture.
    cached_hover: Option<usize>,
    /// Style revision baked into the current texture.
    style_revision: u64,
    /// When the texture was last rasterized (resize-drag hysteresis).
    last_raster_at: Option<std::time::Instant>,
    /// Width last passed to `update`.
    last_seen_width: i32,
    /// Updates since the width last changed (rebuild hysteresis).
    stale_frames: u32,
    /// Bar width the current texture was rasterized for.
    raster_width: i32,
    /// Per-button hover weight transitions (from, to, started).
    hover_trans: [(f32, f32, std::time::Instant); 3],
    /// Hover progress baked into the current texture.
    hover_progress_cached: [f32; 3],
    /// Cluster-wide glyph reveal transition (from, to, started) used when
    /// `glyph_always` is false.
    cluster_trans: (f32, f32, std::time::Instant),
    /// Per-visual-slot reveal progress baked into the current texture.
    cluster_progress_cached: [f32; 3],
    /// Visual slot most recently entered, origin of the reveal stagger.
    hover_anchor: usize,
    /// Last `glyph_always` mode applied, for `hover_animating`.
    last_glyph_always: bool,
    last_marquee_active: bool,
}

/// A copy of the titlebar style with every raster dimension scaled
/// by `s` (supersampling at fractional output scales). Only the
/// rasterizer consumes the result; callers keep using the logical
/// style for layout and hit testing.
fn scaled_titlebar_style(style: &Style, s: f64) -> Style {
    let mut scaled = style.clone();
    let si = |v: i32| (f64::from(v) * s).round() as i32;
    let sf = |v: f32| v * s as f32;
    scaled.height = si(scaled.height);
    scaled.radius = si(scaled.radius);
    scaled.bottom_radius = si(scaled.bottom_radius);
    scaled.gap = si(scaled.gap);
    scaled.padding_x = si(scaled.padding_x);
    scaled.padding_y = si(scaled.padding_y);
    scaled.traffic_radius = si(scaled.traffic_radius);
    scaled.traffic_gap = si(scaled.traffic_gap);
    scaled.traffic_padding = si(scaled.traffic_padding);
    scaled.icon_size = si(scaled.icon_size);
    scaled.icon_radius = si(scaled.icon_radius);
    scaled.shadow_size = si(scaled.shadow_size);
    scaled.shadow_blur = sf(scaled.shadow_blur);
    scaled.font_size = sf(scaled.font_size);
    scaled.font_letter_spacing = sf(scaled.font_letter_spacing);
    scaled.border_width = si(scaled.border_width);
    scaled.outline_width = si(scaled.outline_width);
    scaled.bottom_outline_width = si(scaled.bottom_outline_width);
    for button in &mut scaled.buttons {
        button.radius = si(button.radius);
    }
    scaled
}

impl Bar {
    /// Creates an empty bar for one client.
    #[must_use]
    pub fn new() -> Self {
        let now = std::time::Instant::now();
        Self {
            buffer: MemoryRenderBuffer::new(
                smithay::backend::allocator::Fourcc::Abgr8888,
                Size::from((1, 1)),
                1,
                smithay::utils::Transform::Normal,
                None,
            ),
            width: 0,
            height: 0,
            pad: 0,
            title: String::new(),
            app_id: String::new(),
            focused: false,
            style_key: (0, 0, 0, 0, 0, 0),
            icon: None,
            icon_app_id: String::new(),
            buttons: [None; 3],
            hover: None,
            texture_size: (1, 1).into(),
            cached_hover: None,
            style_revision: 0,
            last_raster_at: None,
            last_seen_width: 0,
            stale_frames: 0,
            raster_width: 0,
            hover_trans: [(0.0, 0.0, now); 3],
            hover_progress_cached: [0.0; 3],
            cluster_trans: (0.0, 0.0, now),
            cluster_progress_cached: [0.0; 3],
            hover_anchor: 0,
            last_glyph_always: false,
            last_marquee_active: false,
        }
    }

    fn current_hover_progress(&self, now: std::time::Instant) -> [f32; 3] {
        [0, 1, 2].map(|index| {
            let (from, to, started) = self.hover_trans[index];
            hover_ease(from, to, started, now)
        })
    }

    fn current_reveal_progress(&self, glyph_always: bool, now: std::time::Instant) -> [f32; 3] {
        if glyph_always {
            return [1.0; 3];
        }
        let (from, to, started) = self.cluster_trans;
        let dur = reveal_duration_ms(from, to);
        [0usize, 1, 2].map(|visual| {
            let delay = if to > from {
                visual.abs_diff(self.hover_anchor) as u64 * GLYPH_STAGGER_MS
            } else {
                0
            };
            hover_ease_delayed(from, to, started, now, delay, dur)
        })
    }

    /// Rebuilds the texture when its inputs changed (logical scale).
    pub fn update(
        &mut self,
        style: &Style,
        width: i32,
        title: &str,
        app_id: &str,
        focused: bool,
        style_revision: u64,
        frozen: bool,
    ) {
        self.update_inner(style, width, title, app_id, focused, style_revision, frozen, 1.0);
    }

    /// Rebuilds the texture rasterized at `scale`x the logical size
    /// (fractional output scales): the texture pixels are supersampled
    /// so title text stays sharp when the element is drawn stretched
    /// by the output scale, while hit rects, pad, and reported widths
    /// remain logical. `scale` 1.0 is identical to [`Bar::update`].
    pub fn update_scaled(
        &mut self,
        style: &Style,
        width: i32,
        title: &str,
        app_id: &str,
        focused: bool,
        style_revision: u64,
        frozen: bool,
        scale: f64,
    ) {
        self.update_inner(
            style,
            width,
            title,
            app_id,
            focused,
            style_revision,
            frozen,
            scale,
        );
    }

    /// Returns true when this titlebar's title overflowed on its last paint
    /// and scrolling marquee is enabled, so KitWM keeps scheduling frames.
    pub fn marquee_active(&self, _style: &Style) -> bool {
        self.last_marquee_active && titlebar_marquee_enabled()
    }

    #[allow(clippy::too_many_arguments)]
    fn update_inner(
        &mut self,
        style: &Style,
        width: i32,
        title: &str,
        app_id: &str,
        focused: bool,
        style_revision: u64,
        frozen: bool,
        scale: f64,
    ) {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let logical_width = width.clamp(1, 8192);
        let scaled_style;
        let (style, width) = if (scale - 1.0).abs() < 1e-6 {
            (style, width)
        } else {
            scaled_style = scaled_titlebar_style(style, scale);
            (
                &scaled_style,
                (f64::from(logical_width) * scale).round() as i32,
            )
        };
        let width = width.clamp(1, (8192.0 * scale) as i32);
        let now = std::time::Instant::now();
        self.last_glyph_always = style.glyph_always;
        for index in 0..3 {
            let target = if self.hover == Some(index) { 1.0 } else { 0.0 };
            let (from, to, started) = self.hover_trans[index];
            if to != target {
                let current = hover_ease(from, to, started, now);
                self.hover_trans[index] = (current, target, now);
            } else if from != to
                && now.saturating_duration_since(started)
                    >= std::time::Duration::from_millis(hover_duration_ms(from, to))
            {
                self.hover_trans[index] = (target, target, now);
            }
        }
        let cluster_target = if self.hover.is_some() { 1.0 } else { 0.0 };
        let (c_from, c_to, c_started) = self.cluster_trans;
        if c_to != cluster_target {
            if cluster_target > c_to {
                if let Some(hovered) = self.hover {
                    if let Some(visual) = style.traffic_order.iter().position(|&i| i == hovered) {
                        self.hover_anchor = visual;
                    }
                }
            }
            let current = hover_ease_delayed(
                c_from,
                c_to,
                c_started,
                now,
                0,
                reveal_duration_ms(c_from, c_to),
            );
            self.cluster_trans = (current, cluster_target, now);
        } else if c_from != c_to {
            let max_delay = if c_to > c_from { 2 * GLYPH_STAGGER_MS } else { 0 };
            let total_ms = reveal_duration_ms(c_from, c_to) + max_delay;
            if now.saturating_duration_since(c_started)
                >= std::time::Duration::from_millis(total_ms)
            {
                self.cluster_trans = (cluster_target, cluster_target, now);
            }
        }
        let hover_progress = self.current_hover_progress(now);
        let reveal_progress = self.current_reveal_progress(style.glyph_always, now);
        let hover_animating = self.hover_animating_at(now);
        let key = (
            width,
            style.height,
            style.radius,
            style.bottom_radius,
            if style.shadow {
                style.shadow_size.max(1)
            } else {
                0
            },
            if self.icon.is_some() { 1 } else { 0 }
                | if style.position.is_bottom() { 2 } else { 0 },
        );
        if self.style_key == key
            && self.title == title
            && self.app_id == app_id
            && self.focused == focused
            && self.cached_hover == self.hover
            && self.style_revision == style_revision
            && !hover_animating
            && !self.marquee_active(style)
            && (0..3).all(|i| (hover_progress[i] - self.hover_progress_cached[i]).abs() < 0.004)
            && (0..3).all(|i| (reveal_progress[i] - self.cluster_progress_cached[i]).abs() < 0.004)
        {
            return;
        }
        // Resize-drag hysteresis: a width-only change while dragging
        // re-rasterizes at most every ~120ms; the cached texture is
        // stretched to the bar in between and rebuilt once settled.
        let stable = self.last_seen_width == width;
        self.last_seen_width = width;
        if !stable {
            self.stale_frames = self.stale_frames.saturating_add(1);
        }
        let width_only = self.title == title
            && self.app_id == app_id
            && self.focused == focused
            && self.cached_hover == self.hover
            && self.style_revision == style_revision
            && self.style_key.1 == key.1
            && self.style_key.2 == key.2
            && self.style_key.3 == key.3
            && self.style_key.4 == key.4
            && self.style_key.5 == key.5;
        let recent = self
            .last_raster_at
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(32));
        // Realtime width tracking: rebuild whenever the bar moved by
        // more than a glyph width since the last raster, even frozen
        // mid-drag; the element is stretched to the current bar rect
        // between rebuilds, so only content placement lags (bounded
        // by the 16px jump threshold, not the hysteresis window).
        let width_jump = (width - self.raster_width).abs() > 16;
        // Width hysteresis exists only for frozen edge-resize drags.
        // Layout-driven width changes (tile, maximize) rebuild the same
        // frame: a stale-width raster drawn stretched (or cropped by
        // the element src rect) is exactly the maximized titlebar
        // cut-off-at-right bug.
        if width_only
            && self.width > 0
            && !width_jump
            && !hover_animating
            && frozen
            && (!stable && (recent || self.stale_frames < 2))
        {
            return;
        }
        self.style_revision = style_revision;
        self.cached_hover = self.hover;
        self.style_key = key;
        self.title.clear();
        self.title.push_str(title);
        self.app_id.clear();
        self.app_id.push_str(app_id);
        self.focused = focused;
        self.width = width;
        self.height = style.height.clamp(1, 256);

        let bottom = if style.attached {
            style.bottom_radius
        } else {
            style.radius
        };
        let shadow_pad = if style.shadow {
            ((style.shadow_blur * 1.5) as i32).clamp(0, 128) + 4
        } else {
            0
        };
        // The texture is always symmetric (pad on every side): every
        // draw site sizes its destination as bar + 2*pad, so an
        // asymmetric texture was stretched vertically, smearing the
        // bar and its shadow over the content below. Attached bars
        // instead clip the shadow paint itself (see
        // `paint_shadow_segment`), leaving the bottom pad transparent.
        let bottom_pad = shadow_pad;
        self.pad = shadow_pad;
        let texture_width = width + shadow_pad * 2;
        let texture_height = self.height + shadow_pad + bottom_pad;
        let stride = texture_width as usize * 4;
        let mut pixels = vec![0u8; stride * texture_height as usize];

        let radii = if style.position.is_bottom() {
            [
                bottom as f32,
                bottom as f32,
                style.radius as f32,
                style.radius as f32,
            ]
        } else {
            [
                style.radius as f32,
                style.radius as f32,
                bottom as f32,
                bottom as f32,
            ]
        };
        let bar_bounds = (
            shadow_pad,
            shadow_pad,
            shadow_pad + width,
            shadow_pad + self.height,
        );

        if style.shadow {
            let color = style.shadow_color;
            let blur = style.shadow_blur.max(1.0);
            // Exterior band only: iterate the dilated-by-`blur` row spans
            // minus the bar shape itself, instead of the whole padded
            // texture. Interior pixels can never receive shadow (below),
            // and pixels beyond `blur` from the edge have alpha ~0; the
            // exact per-pixel test inside the band is unchanged.
            let rc = if blur.is_finite() && blur <= 1.0e6 {
                clamped_radii(width as f32, self.height as f32, radii)
            } else {
                None
            };
            // Alpha-byte LUT: the shadow is painted first into a
            // zeroed buffer, each band pixel exactly once, so a direct
            // store replaces the per-pixel float blend (≤1 LSB from
            // alpha quantisation on a soft gradient).
            let mut shadow_lut = [[0u8; 4]; 256];
            for (byte, out) in shadow_lut.iter_mut().enumerate() {
                let p = premultiply([color[0], color[1], color[2], 1.0], byte as f32 / 255.0);
                *out = [
                    (p[0] * 255.0).round() as u8,
                    (p[1] * 255.0).round() as u8,
                    (p[2] * 255.0).round() as u8,
                    (p[3] * 255.0).round() as u8,
                ];
            }
            if let Some(rc) = rc {
                for py in 0..texture_height {
                    let by = py as f32 - shadow_pad as f32 + 0.5;
                    // Attached: nothing on the content side of the bar paints at all.
                    if style.attached
                        && ((!style.position.is_bottom() && by > self.height as f32)
                            || (style.position.is_bottom() && by < 0.0))
                    {
                        continue;
                    }
                    let Some((olo, ohi)) =
                        rounded_offset_row_span(by, width as f32, self.height as f32, rc, blur)
                    else {
                        continue;
                    };
                    if ohi < olo {
                        continue;
                    }
                    let (win_lo, win_hi) = span_pixel_window(shadow_pad, olo, ohi, 1);
                    let lo = win_lo.max(0);
                    let hi = win_hi.min(texture_width - 1);
                    if lo > hi {
                        continue;
                    }
                    let row_start = py as usize * stride;
                    let paint_segment = |pixels: &mut [u8], seg_lo: i32, seg_hi: i32| {
                        if seg_lo <= seg_hi {
                            let start = row_start + seg_lo.max(0) as usize * 4;
                            let end = row_start + (seg_hi as usize + 1) * 4;
                            if let Some(seg) = pixels.get_mut(start..end) {
                                paint_shadow_segment(
                                    seg,
                                    seg_lo.max(0),
                                    shadow_pad,
                                    by,
                                    width as f32,
                                    self.height as f32,
                                    radii,
                                    blur,
                                    color[3],
                                    style.attached,
                                    &shadow_lut,
                                );
                            }
                        }
                    };
                    match rounded_offset_row_span(by, width as f32, self.height as f32, rc, 0.0) {
                        Some((ilo, ihi)) if ihi >= ilo => {
                            let (hole_lo, hole_hi) = span_pixel_window(shadow_pad, ilo, ihi, 0);
                            paint_segment(&mut pixels, lo, hole_lo.min(hi));
                            paint_segment(&mut pixels, hole_hi.max(lo), hi);
                        }
                        _ => paint_segment(&mut pixels, lo, hi),
                    }
                }
            } else {
                for py in 0..texture_height {
                    let by = py as f32 - shadow_pad as f32 + 0.5;
                    let row_start = py as usize * stride;
                    if let Some(seg) = pixels.get_mut(row_start..row_start + stride) {
                        paint_shadow_segment(
                            seg,
                            0,
                            shadow_pad,
                            by,
                            width as f32,
                            self.height as f32,
                            radii,
                            blur,
                            color[3],
                            style.attached,
                            &shadow_lut,
                        );
                    }
                }
            }
        }

        let opacity = style.opacity;
        let dim = if style.dim_unfocused && !focused {
            0.55
        } else {
            1.0
        };
        let background = if focused {
            style.background
        } else {
            style.background_unfocused
        };
        // Bar opacity applies to the background fill ONLY; foreground
        // detail (title, glyphs, badge) always renders at full strength
        // so a focused bar never looks washed out.
        fill_rounded(
            &mut pixels,
            stride,
            bar_bounds,
            width as f32,
            self.height as f32,
            radii,
            [
                background[0],
                background[1],
                background[2],
                background[3] * opacity,
            ],
        );

        let outline_width = if style.border_wrap && style.border_width > 0 {
            style.border_width as f32
        } else {
            style.outline_width as f32
        };
        if outline_width > 0.0 {
            let color = if style.border_wrap {
                style.border_color
            } else {
                style.outline
            };
            stroke_rounded(
                &mut pixels,
                stride,
                bar_bounds,
                width as f32,
                self.height as f32,
                radii,
                outline_width,
                color,
            );
        }

        if style.bottom_outline && style.bottom_outline_width > 0 {
            let thickness = style.bottom_outline_width.min(self.height).max(1);
            let inset = if style.attached {
                bottom.max(0)
            } else {
                style.radius.max(0)
            }
            .min(width.saturating_sub(1) / 2);
            let x0 = (shadow_pad + inset) as f32;
            let x1 = (shadow_pad + width - inset) as f32;
            if x1 > x0 {
                let (y0, y1) = if style.position.is_bottom() {
                    (shadow_pad, shadow_pad + thickness)
                } else {
                    (shadow_pad + self.height - thickness, shadow_pad + self.height)
                };
                fill_rounded(
                    &mut pixels,
                    stride,
                    (x0 as i32, y0, x1.ceil() as i32, y1),
                    x1 - x0,
                    thickness as f32,
                    [thickness as f32 * 0.5; 4],
                    [
                        style.bottom_outline_color[0],
                        style.bottom_outline_color[1],
                        style.bottom_outline_color[2],
                        style.bottom_outline_opacity,
                    ],
                );
            }
        }

        // Traffic lights.
        self.buttons = [None; 3];
        let shown: Vec<usize> = style
            .traffic_order
            .iter()
            .copied()
            .filter(|&index| index < 3 && style.buttons[index].enabled)
            .collect();
        let count = shown.len() as i32;
        let radius = style.traffic_radius.max(1) as f32;
        // Cluster width/left edge from the shared Glint layout (same
        // integer math as the inline version: glyph size is the
        // traffic diameter, and `traffic_padding` is sanitized to
        // >= 0). Centres below keep the float midline so odd bar
        // heights keep their legacy half-pixel glyph placement.
        let bar_rect0 = crate::titlebar_frame::IRect::new(0, 0, width, self.height);
        let box_width = crate::titlebar_frame::traffic_cluster_width(
            shown.len(),
            2 * style.traffic_radius,
            style.traffic_gap,
        );
        let traffic_left = crate::titlebar_frame::traffic_left(
            bar_rect0,
            slot_of(style.slot_traffic),
            shown.len(),
            style.traffic_padding,
            style.traffic_gap,
            2 * style.traffic_radius,
        );
        let cy = shadow_pad as f32 + self.height as f32 * 0.5;
        for (visual, index) in shown.iter().enumerate() {
            let button = style.buttons[*index];
            let cx = shadow_pad as f32
                + traffic_left as f32
                + radius
                + visual as f32 * (2.0 * radius + style.traffic_gap as f32);
            let progress = hover_progress[*index];
            let clamped = progress.clamp(0.0, 1.0);
            // Unfocused lights desaturate toward a grey ramp instead of
            // fading alpha (which muddies the fill against the dark bar);
            // the glyph colour is then re-derived from the greyed fill.
            let unfocused_dimmed = !focused && style.dim_unfocused;
            let mut fill = button.background_color;
            let mut ink = button.color;
            if unfocused_dimmed {
                fill = desaturate(fill, 0.55);
                fill[3] *= 0.8;
                ink = desaturate(ink, 0.55);
                ink[3] *= 0.8;
            }
            if clamped > 0.001 {
                fill = brighten(fill, 0.15 * clamped);
            }
            if button.background {
                fill_circle(&mut pixels, stride, cx, cy, radius, fill);
            } else {
                stroke_rounded(
                    &mut pixels,
                    stride,
                    (
                        (cx - radius) as i32,
                        (cy - radius) as i32,
                        (cx + radius) as i32,
                        (cy + radius) as i32,
                    ),
                    radius * 2.0,
                    radius * 2.0,
                    [radius, radius, radius, radius],
                    1.5,
                    ink,
                );
            }
            if button.outline {
                let mut outline = button.outline_color;
                if unfocused_dimmed {
                    outline = desaturate(outline, 0.55);
                    outline[3] *= 0.8;
                }
                stroke_rounded(
                    &mut pixels,
                    stride,
                    (
                        (cx - radius) as i32,
                        (cy - radius) as i32,
                        (cx + radius) as i32,
                        (cy + radius) as i32,
                    ),
                    radius * 2.0,
                    radius * 2.0,
                    [radius, radius, radius, radius],
                    1.0,
                    outline,
                );
            }
            let reveal = reveal_progress[visual].clamp(0.0, 1.0);
            if style.glyph_always || reveal > 0.001 || clamped > 0.001 {
                let effective_reveal = if style.glyph_always { 1.0 } else { reveal };
                let glyph_scale = if style.glyph_always {
                    1.0
                } else {
                    GLYPH_REVEAL_MIN_SCALE + (1.0 - GLYPH_REVEAL_MIN_SCALE) * effective_reveal
                };
                // On a filled circle pick a harmonized contrast ink and
                // keep opacity comfortable instead of crushed black.
                let glyph_color = if button.background {
                    let mut alpha = (0.66 + 0.24 * clamped) * effective_reveal;
                    if unfocused_dimmed {
                        alpha *= 0.84;
                    }
                    traffic_glyph_ink(fill, background, alpha)
                } else {
                    let mut glyph = ink;
                    glyph[3] *= (0.68 + 0.24 * clamped) * effective_reveal;
                    glyph
                };
                draw_traffic_symbol_morph(
                    &mut pixels,
                    stride,
                    cx,
                    cy,
                    (radius * 1.85).max(9.0),
                    traffic_glyph_code(*index),
                    false,
                    clamped,
                    glyph_scale,
                    glyph_color,
                );
            }
            let left_gap = style.traffic_gap / 2;
            let right_gap = style.traffic_gap - left_gap;
            let hit_x = (cx - radius).round() as i32 - left_gap - shadow_pad;
            let hit_w = (radius * 2.0).round() as i32 + left_gap + right_gap;
            let raw_top = (cy - radius).round() as i32 - shadow_pad - 4;
            let raw_bottom = (cy + radius).round() as i32 - shadow_pad + 4;
            let hit_top = raw_top.max(0);
            let hit_bottom = raw_bottom.min(self.height).max(hit_top);
            let hit = Rectangle::<i32, Logical>::new(
                Point::from((hit_x, hit_top)),
                (hit_w, hit_bottom - hit_top).into(),
            );
            self.buttons[*index] = Some(hit);
        }

        // App badge: a rounded initial keeps the slot useful without a
        // desktop-entry lookup, and is tinted by the configured button colour.
        let icon_size = if style.icon {
            style.icon_size.max(1)
        } else {
            0
        };
        let icon_x = if icon_size > 0 {
            Some(match style.slot_icon {
                Align::Left => style.padding_x,
                Align::Center => (width - icon_size) / 2,
                Align::Right => width - style.padding_x - icon_size,
            })
        } else {
            None
        };
        if let Some(icon_x) = icon_x {
            let icon_y = shadow_pad + (self.height - icon_size) / 2;
            if let Some(icon_arc) = &self.icon {
                // Resolved app icon, rendered supersampled into the
                // icon box (fit-inside, centered) under the rounded
                // clip. Sampling a 256px raster at ~18px skips texels
                // and styles the nonlinear monochrome mask per final
                // pixel, which leaves jagged white fringes on detailed
                // glyphs. Pre-filter to a
                // supersampled grid, evaluate colour/alpha and the
                // monochrome mask per subpixel, then box-average into
                // the slot pixel so the mask edges stay smooth.
                const SS: u32 = 4;
                let slot = icon_size.max(1) as u32;
                let hi_edge = slot.saturating_mul(SS).max(1);
                let filtered = if icon_arc.w > hi_edge || icon_arc.h > hi_edge {
                    crate::appicon::downscale_for_slot(icon_arc, hi_edge)
                } else {
                    None
                };
                let icon: &crate::appicon::DecodedIcon =
                    filtered.as_deref().unwrap_or_else(|| icon_arc.as_ref());
                // The accent chip is only for the coloured-icon mode;
                // under monochrome the chip read as a black square and
                // hid the tinted glyph.
                if !style.icon_monochrome {
                    let tint = style.buttons[MAXIMIZE].color;
                    fill_rounded(
                        &mut pixels,
                        stride,
                        (
                            shadow_pad + icon_x,
                            icon_y,
                            shadow_pad + icon_x + icon_size,
                            icon_y + icon_size,
                        ),
                        icon_size as f32,
                        icon_size as f32,
                        [style.icon_radius as f32; 4],
                        [tint[0], tint[1], tint[2], 0.18 * dim],
                    );
                }
                let iw = icon.w.max(1) as f32;
                let ih = icon.h.max(1) as f32;
                let dst = icon_size as f32;
                let fit = (dst / iw).min(dst / ih);
                let drawn_w = iw * fit;
                let drawn_h = ih * fit;
                let off_x = (dst - drawn_w) * 0.5;
                let off_y = (dst - drawn_h) * 0.5;
                let radii = [style.icon_radius as f32; 4];
                let sample = |fx: f32, fy: f32| -> [f32; 4] {
                    let x0 = fx.floor() as i32;
                    let y0 = fy.floor() as i32;
                    let tx = fx - x0 as f32;
                    let ty = fy - y0 as f32;
                    let tap = |x: i32, y: i32| -> [f32; 4] {
                        let x = x.clamp(0, icon.w as i32 - 1) as usize;
                        let y = y.clamp(0, icon.h as i32 - 1) as usize;
                        let i = (y * icon.w as usize + x) * 4;
                        [
                            icon.rgba[i] as f32,
                            icon.rgba[i + 1] as f32,
                            icon.rgba[i + 2] as f32,
                            icon.rgba[i + 3] as f32,
                        ]
                    };
                    let (c00, c10, c01, c11) = (tap(x0, y0), tap(x0 + 1, y0), tap(x0, y0 + 1), tap(x0 + 1, y0 + 1));
                    let mut out = [0.0f32; 4];
                    for c in 0..4 {
                        out[c] = (c00[c] * (1.0 - tx) + c10[c] * tx) * (1.0 - ty)
                            + (c01[c] * (1.0 - tx) + c11[c] * tx) * ty;
                    }
                    out
                };
                // Monochrome basis, decided once from the
                // full-resolution source icon (not the prefiltered
                // slot image, whose softened ring texels
                // misclassify rounded tiles): a symbolic glyph is
                // tinted as a solid accent silhouette, while
                // full-bleed art keeps its alpha and internal
                // shading under a luminance tint (the dock model),
                // so margined tiles do not flatten to a solid fill.
                let symbolic = icon_is_symbolic(
                    &icon_arc.rgba,
                    icon_arc.w as usize,
                    icon_arc.h as usize,
                );
                let mut accent = style.buttons[MAXIMIZE].color;
                if accent[0] + accent[1] + accent[2] < 0.08 {
                    accent = style.foreground;
                }
                let inv_ss = 1.0 / SS as f32;
                let inv_samples = 1.0 / (SS * SS) as f32;
                for py in 0..icon_size {
                    for px in 0..icon_size {
                        // The rounded slot clip keeps its analytic
                        // pixel-centre AA; supersampling only feeds
                        // the icon's own alpha/colour and glyph mask.
                        let cov = fill_coverage(rounded_sdf(
                            px as f32 + 0.5,
                            py as f32 + 0.5,
                            dst,
                            dst,
                            radii,
                        ));
                        if cov <= 0.0 {
                            continue;
                        }
                        let mut sum_rgb = [0.0f32; 3];
                        let mut sum_a = 0.0f32;
                        for sy in 0..SS {
                            let y_dst = py as f32 + (sy as f32 + 0.5) * inv_ss;
                            for sx in 0..SS {
                                let x_dst = px as f32 + (sx as f32 + 0.5) * inv_ss;
                                let fx = ((x_dst - off_x) / fit - 0.5)
                                    .clamp(0.0, iw - 1.0);
                                let fy = ((y_dst - off_y) / fit - 0.5)
                                    .clamp(0.0, ih - 1.0);
                                let src = sample(fx, fy);
                                let fa = src[3] / 255.0;
                                if fa <= 0.0 {
                                    continue;
                                }
                                let alpha = fa;
                                if alpha <= 0.0 {
                                    continue;
                                }
                                if style.icon_monochrome && symbolic {
                                    // Symbolic glyph: solid accent
                                    // silhouette in the alpha shape.
                                    for c in 0..3 {
                                        sum_rgb[c] += accent[c] * alpha;
                                    }
                                } else if style.icon_monochrome {
                                    // Full-bleed art: luminance tint
                                    // (dock model). Source alpha and
                                    // internal shading survive; only
                                    // hue moves to the accent.
                                    let tinted = tint_by_luminance(
                                        [src[0] / 255.0, src[1] / 255.0, src[2] / 255.0],
                                        [accent[0], accent[1], accent[2]],
                                        1.0,
                                    );
                                    for c in 0..3 {
                                        sum_rgb[c] += tinted[c] * alpha;
                                    }
                                } else {
                                    for c in 0..3 {
                                        sum_rgb[c] += (src[c] / 255.0) * fa;
                                    }
                                }
                                sum_a += alpha;
                            }
                        }
                        let a = (sum_a * inv_samples * cov).clamp(0.0, 1.0);
                        if a <= 0.0 {
                            continue;
                        }
                        if let Some(index) = pixel_index(
                            pixels.len(),
                            stride,
                            shadow_pad + icon_x + px,
                            icon_y + py,
                        ) {
                            for c in 0..3 {
                                let contribution = sum_rgb[c] * inv_samples * cov * 255.0;
                                let dst_v = pixels[index + c] as f32;
                                pixels[index + c] = (contribution
                                    + dst_v * (1.0 - a))
                                    .round()
                                    .clamp(0.0, 255.0) as u8;
                            }
                            let dst_a = pixels[index + 3] as f32;
                            pixels[index + 3] = (a * 255.0 + dst_a * (1.0 - a))
                                .round()
                                .clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            } else {
                let tint = style.buttons[MAXIMIZE].color;
                fill_rounded(
                    &mut pixels,
                    stride,
                    (
                        shadow_pad + icon_x,
                        icon_y,
                        shadow_pad + icon_x + icon_size,
                        icon_y + icon_size,
                    ),
                    icon_size as f32,
                    icon_size as f32,
                    [style.icon_radius as f32; 4],
                    [tint[0], tint[1], tint[2], 0.18 * dim],
                );
                let fallback_family = if style.fallback_font.is_empty() {
                    style.font.clone()
                } else {
                    style.fallback_font.clone()
                };
                let fallback_weight = if style.fallback_font_weight == 0 {
                    style.font_weight
                } else {
                    style.fallback_font_weight
                };
                if let Some(font) = load_font(&fallback_family, fallback_weight) {
                    let letter = fallback_letter(&title, &app_id);
                    let size = icon_size as f32 * 0.58;
                    let layout = cached_layout(&font, &letter, size);
                    let mut color = tint;
                    color[3] *= dim;
                    // Ink-box centring: the glyph bitmap's own bounds,
                    // not the line box, keep the letter optically
                    // proportional in the slot regardless of font.
                    let (ink_w, ink_h, ink_ymin, ink_xmin) = layout
                        .glyphs
                        .first()
                        .map_or((layout.width, 0.0, 0.0, 0.0), |(m, _)| {
                            (
                                m.width as f32,
                                m.height as f32,
                                m.ymin as f32,
                                m.xmin as f32,
                            )
                        });
                    let cx = icon_size as f32 * 0.5;
                    let cy = icon_size as f32 * 0.5;
                    let pen_x = shadow_pad as f32 + icon_x as f32 + cx - ink_xmin - ink_w * 0.5;
                    let baseline = icon_y as f32 + cy + ink_ymin + ink_h * 0.5;
                    draw_text(
                        &mut pixels,
                        stride,
                        &layout,
                        pen_x,
                        baseline,
                        (0.0, texture_width as f32),
                        color,
                    );
                }
            }
        }

        // Title, clipped away from the lights and badge like mango does.
        // Limits stay computed here (integral values, including the
        // no-buttons traffic-padding edge); the slot area itself —
        // notably the centred symmetric-reserve rule — is the shared
        // Glint `title_rect`.
        let traffic_w = if count == 0 {
            0
        } else {
            box_width + style.traffic_gap
        };
        let mut left_limit = style.padding_x;
        let mut right_limit = width - style.padding_x;
        if style.slot_traffic == Align::Left {
            left_limit = left_limit.max(traffic_left + traffic_w);
        }
        if style.slot_traffic == Align::Right {
            right_limit = right_limit.min(traffic_left - style.traffic_gap);
        }
        if let Some(icon_x) = icon_x {
            if style.slot_icon == Align::Left {
                left_limit = left_limit.max(icon_x + icon_size + style.traffic_gap);
            }
            if style.slot_icon == Align::Right {
                right_limit = right_limit.min(icon_x - style.traffic_gap);
            }
        }
        right_limit = right_limit.max(left_limit);
        let title_rect = crate::titlebar_frame::title_rect(
            bar_rect0,
            slot_of(style.slot_title),
            left_limit,
            right_limit,
        );
        let (title_x, title_width) = (title_rect.x as f32, title_rect.w as f32);
        if title_width > 0.0 {
            if let Some(font) = titlebar_font(style) {
                let full_layout =
                    cached_layout_spaced(&font, &self.title, style.font_size, style.font_letter_spacing);
                let mut color = if focused {
                    style.foreground
                } else {
                    style.foreground_unfocused
                };
                color[3] *= dim;
                let baseline =
                    shadow_pad as f32 + self.height as f32 * 0.5 + style.font_size * 0.35;
                let clip = (
                    title_x + shadow_pad as f32,
                    title_x + title_width + shadow_pad as f32,
                );
                let overflows = full_layout.width > title_width + 1.0;
                self.last_marquee_active = overflows;
                if titlebar_marquee_enabled() && overflows {
                    static START: std::sync::OnceLock<std::time::Instant> =
                        std::sync::OnceLock::new();
                    let elapsed = START
                        .get_or_init(std::time::Instant::now)
                        .elapsed()
                        .as_secs_f32();
                    let loop_text = format!("{}     \u{2022}     ", self.title);
                    let loop_layout = cached_layout_spaced(
                        &font,
                        &loop_text,
                        style.font_size,
                        style.font_letter_spacing,
                    );
                    let segment = loop_layout.width.max(title_width + 1.0);
                    let hold = 0.9_f32;
                    let speed = 1.0 / 0.035;
                    let offset = if elapsed <= hold {
                        0.0
                    } else {
                        ((elapsed - hold) * speed).rem_euclid(segment)
                    };
                    let fade_w = (14.0_f32).min(title_width * 0.2);
                    let start_x = title_x + shadow_pad as f32 - offset;
                    draw_text_faded(
                        &mut pixels,
                        stride,
                        &loop_layout,
                        start_x,
                        baseline,
                        clip,
                        fade_w,
                        color,
                    );
                    draw_text_faded(
                        &mut pixels,
                        stride,
                        &loop_layout,
                        start_x + segment,
                        baseline,
                        clip,
                        fade_w,
                        color,
                    );
                } else {
                    let layout = ellipsized_title_layout(
                        &font,
                        &self.title,
                        &full_layout,
                        style.font_size,
                        title_width,
                        style.font_letter_spacing,
                    );
                    let x =
                        title_draw_x(style.slot_title, title_x, title_width, &layout, shadow_pad);
                    draw_text(&mut pixels, stride, &layout, x, baseline, clip, color);
                }
            }
        }

        // Bar opacity was applied to the background fill only above;
        // foreground pixels keep their own alpha (no global multiply).

        let size = Size::<i32, Buffer>::from((texture_width, texture_height));
        self.texture_size = size;
        tracing::debug!(width, "titlebar raster rebuild");
        self.last_raster_at = Some(std::time::Instant::now());
        self.raster_width = width;
        self.hover_progress_cached = hover_progress;
        self.cluster_progress_cached = reveal_progress;
        self.stale_frames = 0;
        let mut context = self.buffer.render();
        context.resize(size);
        let _ = context.draw(|memory| {
            memory.copy_from_slice(&pixels);
            Ok::<_, std::convert::Infallible>(vec![Rectangle::from_size(size)])
        });
        // Supersampled raster: restore the logical-facing fields the
        // body just wrote in scaled units (hit rects, pad, widths).
        // The texture itself stays scaled (`texture_size` is the
        // raster size the draw sites use as the source rect).
        if (scale - 1.0).abs() >= 1e-6 {
            self.pad = (f64::from(self.pad) / scale).round() as i32;
            self.width = logical_width;
            self.height = ((f64::from(self.height) / scale).round() as i32).clamp(1, 256);
            self.raster_width = logical_width;
            for hit in &mut self.buttons {
                if let Some(rect) = hit {
                    rect.loc = Point::from((
                        (f64::from(rect.loc.x) / scale).round() as i32,
                        (f64::from(rect.loc.y) / scale).round() as i32,
                    ));
                    rect.size = Size::from((
                        ((f64::from(rect.size.w) / scale).round() as i32).max(1),
                        ((f64::from(rect.size.h) / scale).round() as i32).max(1),
                    ));
                }
            }
        }
    }

    fn hover_animating_at(&self, now: std::time::Instant) -> bool {
        let hover_live = self.hover_trans.iter().enumerate().any(|(i, &(from, to, started))| {
            let in_flight = from != to
                && now.saturating_duration_since(started)
                    < std::time::Duration::from_millis(hover_duration_ms(from, to));
            let unsettled = (hover_ease(from, to, started, now) - self.hover_progress_cached[i])
                .abs()
                >= 0.004;
            in_flight || unsettled
        });
        if hover_live || self.last_glyph_always {
            return hover_live;
        }
        let (c_from, c_to, c_started) = self.cluster_trans;
        let max_delay = if c_to > c_from { 2 * GLYPH_STAGGER_MS } else { 0 };
        let total_ms = reveal_duration_ms(c_from, c_to) + max_delay;
        let reveal_in_flight = c_from != c_to
            && now.saturating_duration_since(c_started)
                < std::time::Duration::from_millis(total_ms);
        let reveal_now = self.current_reveal_progress(false, now);
        let reveal_unsettled = (0..3)
            .any(|i| (reveal_now[i] - self.cluster_progress_cached[i]).abs() >= 0.004);
        reveal_in_flight || reveal_unsettled
    }

    /// Whether any traffic-light hover or reveal transition is running
    /// or waiting to paint its final settled frame.
    #[must_use]
    pub fn hover_animating(&self) -> bool {
        self.hover_animating_at(std::time::Instant::now())
    }

    /// Forces a re-raster on the next update (interactive resize release).
    pub fn force_raster(&mut self) {
        self.last_raster_at = None;
        self.last_seen_width = -1;
        self.raster_width = 0;
        // The width-only hysteresis in `update` would otherwise swallow
        // the first post-force update (`!stable` with `stale_frames < 4`).
        // Pinning the counter high makes that first update rasterize.
        self.stale_frames = u32::MAX;
    }

    /// Hit-tests a traffic light; the point is in bar-local logical pixels.
    #[must_use]
    pub fn button_at(&self, point: Point<f64, Logical>) -> Option<usize> {
        self.buttons.iter().enumerate().find_map(|(index, rect)| {
            rect.filter(|rect| {
                f64::from(rect.loc.x) <= point.x
                    && point.x < f64::from(rect.loc.x + rect.size.w)
                    && f64::from(rect.loc.y) <= point.y
                    && point.y < f64::from(rect.loc.y + rect.size.h)
            })
            .map(|_| index)
        })
    }

    /// Texture position for a bar whose top-left is `location`.
    #[must_use]
    pub fn texture_location(&self, location: Point<i32, Logical>) -> Point<i32, Logical> {
        Point::from((location.x - self.pad, location.y - self.pad))
    }

    /// Texture size including shadow padding.
    #[must_use]
    pub fn texture_size(&self) -> Size<i32, Buffer> {
        self.texture_size
    }

    /// Bar width the current texture was rasterized for.
    #[must_use]
    pub fn raster_width(&self) -> i32 {
        self.raster_width
    }
}

impl Default for Bar {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)] // Retained raster helper for line-shaped glyph paths.
fn stroke_line(
    pixels: &mut [u8],
    stride: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    width: f32,
    color: [f32; 4],
) {
    let min_x = (x0.min(x1) - width).floor().max(0.0) as i32;
    let min_y = (y0.min(y1) - width).floor().max(0.0) as i32;
    let max_x = (x0.max(x1) + width).ceil() as i32;
    let max_y = (y0.max(y1) + width).ceil() as i32;
    let (min_x, min_y, max_x, max_y) =
        clamped_bounds(pixels.len(), stride, min_x, min_y, max_x, max_y);
    if max_x <= min_x || max_y <= min_y {
        return;
    }
    let dx = x1 - x0;
    let dy = y1 - y0;
    let length = (dx * dx + dy * dy).sqrt().max(0.001);
    for py in min_y..max_y {
        for px in min_x..max_x {
            let qx = px as f32 + 0.5 - x0;
            let qy = py as f32 + 0.5 - y0;
            let t = ((qx * dx + qy * dy) / (length * length)).clamp(0.0, 1.0);
            let ex = qx - dx * t;
            let ey = qy - dy * t;
            let coverage = (width * 0.5 + 0.5 - (ex * ex + ey * ey).sqrt()).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                continue;
            }
            if let Some(index) = pixel_index(pixels.len(), stride, px, py) {
                blend(&mut pixels[index..index + 4], premultiply(color, coverage));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letter_spacing_adds_between_glyphs_only() {
        let font = load_font("Google Sans Flex", 600).expect("bundled font");
        let plain = layout_text(&font, "abc", 15.0);
        let spaced = layout_text_spaced(&font, "abc", 15.0, 2.0);
        assert!((spaced.width - plain.width - 4.0).abs() < 0.01);
        // Single glyph: no trailing tracking.
        let single_plain = layout_text(&font, "a", 15.0);
        let single_spaced = layout_text_spaced(&font, "a", 15.0, 3.0);
        assert!((single_spaced.width - single_plain.width).abs() < 0.01);
        // Negative tracking tightens.
        let tight = layout_text_spaced(&font, "abc", 15.0, -1.0);
        assert!((tight.width - plain.width + 2.0).abs() < 0.01);
    }

    #[test]
    fn sanitize_clamps_spacing_and_filters_axes() {
        let mut style = Style::default();
        style.font_letter_spacing = f32::NAN;
        style.font_axes = vec![
            ("wght".into(), 700.0),
            ("TOOLONG".into(), 1.0),
            ("ab".into(), 1.0),
            ("ROND".into(), f32::INFINITY),
            ("opsz".into(), 20.0),
            ("opsz".into(), 30.0),
        ];
        style.sanitize();
        assert_eq!(style.font_letter_spacing, 0.0);
        assert_eq!(
            style.font_axes,
            vec![("wght".to_owned(), 700.0), ("opsz".to_owned(), 30.0)]
        );
        style.font_letter_spacing = 999.0;
        style.sanitize();
        assert_eq!(style.font_letter_spacing, 32.0);
    }

    #[test]
    fn sanitize_trims_font_family_and_defaults_empty() {
        let mut style = Style::default();
        style.font = "  Inter  ".into();
        style.fallback_font = "  Roboto Flex ".into();
        style.sanitize();
        assert_eq!(style.font, "Inter");
        assert_eq!(style.fallback_font, "Roboto Flex");
        // Empty/whitespace falls back to the bundled default instead
        // of the query's generic-sans substitution.
        style.font = "   ".into();
        style.sanitize();
        assert_eq!(style.font, "Google Sans Flex");
        // Overlong names truncate on a char boundary (no panic).
        style.font = "é".repeat(200);
        style.sanitize();
        assert!(style.font.len() <= 256);
        assert!(titlebar_font(&style).is_some());
    }

    #[test]
    fn wght_axis_selects_weight_for_system_fonts_too() {
        // The Settings wght slider must reach system families, not
        // just bundled buckets: both weights load with real coverage.
        for wght in [400.0f32, 900.0] {
            let mut style = Style::default();
            style.font = "sans-serif".into();
            style.font_axes = vec![("wght".into(), wght)];
            let font = titlebar_font(&style).expect("system font at wght");
            let layout = layout_text(&font, "wev", 15.0);
            assert!(layout.width > 5.0, "wght {wght} width {}", layout.width);
        }
    }

    #[test]
    fn axes_on_static_font_drop_silently_and_wght_selects_bucket() {
        // Bundled Google Sans Flex instances are static: ROND/opsz
        // must not error or change the loaded face, while a wght
        // request picks the heavier static bucket.
        let mut style = Style::default();
        style.font_axes = vec![
            ("ROND".into(), 100.0),
            ("XXXX".into(), 12.0),
            ("wght".into(), 850.0),
        ];
        let heavy = titlebar_font(&style).expect("bundled heavy");
        style.font_axes = vec![("wght".into(), 400.0)];
        let light = titlebar_font(&style).expect("bundled light");
        let heavy_ink: u32 = layout_text(&heavy, "M", 15.0).glyphs[0]
            .1
            .iter()
            .map(|v| u32::from(*v))
            .sum();
        let light_ink: u32 = layout_text(&light, "M", 15.0).glyphs[0]
            .1
            .iter()
            .map(|v| u32::from(*v))
            .sum();
        assert!(heavy_ink > light_ink, "heavy {heavy_ink} vs light {light_ink}");
        // No axes at all: plain load still works.
        let mut plain = Style::default();
        plain.font_axes.clear();
        assert!(titlebar_font(&plain).is_some());
    }

    #[test]
    fn system_font_rasterizes_glyphs() {
        let font = load_font("sans-serif", 700).expect("a system sans font");
        let layout = layout_text(&font, "wev", 15.0);
        assert!(layout.width > 5.0, "width {}", layout.width);
        let ink: u32 = layout
            .glyphs
            .iter()
            .map(|(_, bitmap)| bitmap.iter().map(|v| u32::from(*v)).sum::<u32>())
            .sum();
        assert!(ink > 0, "no glyph coverage");
    }

    #[test]
    fn centered_title_is_centered_on_full_bar_including_shadow_pad() {
        // Default-style reserves on an 800px bar: traffic lights on the
        // left push left_limit to 80, the badge on the right pulls
        // right_limit to 758. The centred area must still be centred on
        // the full bar (400), not on the 80..758 gap (419).
        let area_rect = crate::titlebar_frame::centered_title_rect(
            crate::titlebar_frame::IRect::new(0, 0, 800, 38),
            80,
            758,
        );
        let (area_x, area_width) = (area_rect.x as f32, area_rect.w as f32);
        assert_eq!((area_x, area_width), (80.0, 640.0));
        assert_eq!(area_x + area_width * 0.5, 400.0);

        // One glyph whose ink (2..10) is narrower than, and offset
        // within, its 10px advance box, as real side bearings do. The
        // default shadow pad is 28, included in texture coordinates.
        let glyph = fontdue::Metrics {
            xmin: 2,
            width: 8,
            height: 1,
            advance_width: 10.0,
            ..Default::default()
        };
        let layout = TextLayout {
            width: 10.0,
            glyphs: vec![(glyph, vec![255; 8])],
        };
        let shadow_pad = 28;
        let x = title_draw_x(Align::Center, area_x, area_width, &layout, shadow_pad);
        let (ink_left, ink_right) = text_ink_bounds(&layout).expect("ink bounds");
        // Ink centre in texture coords == bar centre in texture coords.
        assert_eq!(x + (ink_left + ink_right) * 0.5, 428.0);

        // Explicit non-centre alignments are honoured, not centred:
        // left pen at the area edge (+ pad), right layout edge flush
        // with the area end (+ pad).
        assert_eq!(
            title_draw_x(Align::Left, area_x, area_width, &layout, shadow_pad),
            108.0
        );
        assert_eq!(
            title_draw_x(Align::Right, area_x, area_width, &layout, shadow_pad),
            738.0
        );

        // Too narrow for symmetric reserves: fall back to the gap.
        assert_eq!(
            crate::titlebar_frame::centered_title_rect(
                crate::titlebar_frame::IRect::new(0, 0, 200, 38),
                80,
                158,
            ),
            crate::titlebar_frame::IRect::new(80, 0, 78, 38)
        );
    }

    #[test]
    fn long_title_ellipsizes_by_measured_advance() {
        let font = load_font("Google Sans Flex", 700).expect("bundled font");
        let title = "A Very Long Window Title That Should Overflow";
        let full = cached_layout(&font, title, 15.0);
        assert!(full.width > 80.0, "fixture title must overflow: {}", full.width);

        // Short title is returned untouched.
        let short = cached_layout(&font, "Hi", 15.0);
        assert_eq!(ellipsized_title(&font, "Hi", &short, 15.0, 80.0), "Hi");

        let fitted = ellipsized_title(&font, title, &full, 15.0, 80.0);
        assert!(fitted.ends_with('\u{2026}'), "{fitted:?}");
        assert!(title.starts_with(fitted.trim_end_matches('\u{2026}')));
        let fitted_layout = ellipsized_title_layout(&font, title, &full, 15.0, 80.0, 0.0);
        assert!(fitted_layout.width <= 80.0, "{}", fitted_layout.width);
        // Maximality: the next title char would not have fitted.
        let prefix_chars = fitted.chars().count() - 1;
        let next_advance = full.glyphs[prefix_chars].0.advance_width;
        assert!(
            fitted_layout.width + next_advance > 80.0,
            "not maximal: fitted {} + next {next_advance}",
            fitted_layout.width
        );

        // Tiny widths: ellipsis alone if it fits, else empty.
        let tiny = ellipsized_title(&font, title, &full, 15.0, 4.0);
        assert_eq!(tiny, "");
        assert_eq!(ellipsized_title_layout(&font, title, &full, 15.0, 4.0, 0.0).width, 0.0);

        // Unicode: combining marks are never orphaned at the cut.
        let accented = "e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}";
        let accented_full = cached_layout(&font, accented, 15.0);
        let fitted_accented = ellipsized_title(&font, accented, &accented_full, 15.0, 30.0);
        assert!(fitted_accented.ends_with("\u{301}\u{2026}"), "{fitted_accented:?}");

        // Larger size (the scale direction widths move in) cuts earlier.
        let big_full = cached_layout(&font, title, 30.0);
        let fitted_big = ellipsized_title(&font, title, &big_full, 30.0, 80.0);
        assert!(
            fitted_big.chars().count() < fitted.chars().count(),
            "30px fitted {fitted_big:?} not shorter than 15px {fitted:?}"
        );
    }

    #[test]
    fn rounded_bar_has_antialiased_corners() {
        let mut pixels = vec![0u8; 40 * 20 * 4];
        fill_rounded(
            &mut pixels,
            40 * 4,
            (0, 0, 40, 20),
            40.0,
            20.0,
            [10.0; 4],
            [1.0, 0.0, 0.0, 1.0],
        );
        // The corner is transparent and the middle opaque.
        assert_eq!(pixels[3], 0);
        let middle = (10 * 40 + 20) * 4;
        assert_eq!(pixels[middle + 3], 255);
        let edge = (2 * 40 + 3) * 4;
        assert!(
            pixels[edge + 3] > 0 && pixels[edge + 3] < 255,
            "{}",
            pixels[edge + 3]
        );
    }

    /// Brute-force per-pixel distance-AA reference the span fast paths
    /// must reproduce byte-for-byte.
    fn reference_fill(
        pixels: &mut [u8],
        stride: usize,
        bounds: (i32, i32, i32, i32),
        width: f32,
        height: f32,
        radii: [f32; 4],
        color: [f32; 4],
    ) {
        let (x0, y0, x1, y1) =
            clamped_bounds(pixels.len(), stride, bounds.0, bounds.1, bounds.2, bounds.3);
        for py in y0..y1 {
            for px in x0..x1 {
                let sdf = rounded_sdf(
                    px as f32 - bounds.0 as f32 + 0.5,
                    py as f32 - bounds.1 as f32 + 0.5,
                    width,
                    height,
                    radii,
                );
                let coverage = fill_coverage(sdf);
                if coverage <= 0.0 {
                    continue;
                }
                let index = py as usize * stride + px as usize * 4;
                blend(&mut pixels[index..index + 4], premultiply(color, coverage));
            }
        }
    }

    fn reference_stroke(
        pixels: &mut [u8],
        stride: usize,
        bounds: (i32, i32, i32, i32),
        width: f32,
        height: f32,
        radii: [f32; 4],
        thickness: f32,
        color: [f32; 4],
    ) {
        let (x0, y0, x1, y1) =
            clamped_bounds(pixels.len(), stride, bounds.0, bounds.1, bounds.2, bounds.3);
        for py in y0..y1 {
            for px in x0..x1 {
                let sdf = rounded_sdf(
                    px as f32 - bounds.0 as f32 + 0.5,
                    py as f32 - bounds.1 as f32 + 0.5,
                    width,
                    height,
                    radii,
                );
                let coverage = stroke_coverage(sdf, thickness * 0.5);
                if coverage <= 0.0 {
                    continue;
                }
                let index = py as usize * stride + px as usize * 4;
                blend(&mut pixels[index..index + 4], premultiply(color, coverage));
            }
        }
    }

    #[test]
    fn span_fill_and_stroke_match_per_pixel_reference() {
        // (buffer w,h, bounds, shape w,h, radii)
        let fill_cases: [(usize, usize, (i32, i32, i32, i32), f32, f32, [f32; 4]); 8] = [
            (60, 40, (0, 0, 40, 20), 40.0, 20.0, [10.0; 4]),
            (60, 40, (5, 7, 45, 27), 40.0, 20.0, [10.0; 4]),
            (56, 30, (0, 0, 56, 30), 56.0, 30.0, [13.0, 13.0, 0.0, 0.0]),
            (56, 30, (2, 3, 50, 25), 48.0, 22.0, [0.0, 9.0, 11.0, 3.0]),
            (30, 18, (0, 0, 30, 18), 30.0, 18.0, [0.0; 4]),
            (30, 20, (0, 0, 30, 20), 30.0, 20.0, [24.0; 4]),
            (6, 5, (0, 0, 6, 5), 6.0, 5.0, [2.0; 4]),
            (3, 3, (0, 0, 3, 3), 3.0, 3.0, [3.0; 4]),
        ];
        for (bw, bh, bounds, w, h, radii) in fill_cases {
            for preset in [false, true] {
                let stride = bw * 4;
                let mut got = vec![0u8; stride * bh];
                let mut want = vec![0u8; stride * bh];
                if preset {
                    // Non-zero destination exercises blend-over-existing
                    // on the fully-covered fast path.
                    for (i, b) in got.iter_mut().enumerate() {
                        *b = ((i * 37 + 11) % 251) as u8;
                    }
                    want.copy_from_slice(&got);
                }
                let color = [0.9, 0.3, 0.5, 0.85];
                fill_rounded(&mut got, stride, bounds, w, h, radii, color);
                reference_fill(&mut want, stride, bounds, w, h, radii, color);
                assert_eq!(
                    got, want,
                    "fill {bounds:?} {w}x{h} r{radii:?} preset={preset}"
                );
            }
        }
        let stroke_cases: [(usize, usize, (i32, i32, i32, i32), f32, f32, [f32; 4], f32); 6] = [
            (60, 40, (0, 0, 40, 20), 40.0, 20.0, [10.0; 4], 1.0),
            (60, 40, (4, 6, 44, 26), 40.0, 20.0, [10.0; 4], 3.0),
            (
                56,
                30,
                (0, 0, 56, 30),
                56.0,
                30.0,
                [13.0, 13.0, 0.0, 0.0],
                2.0,
            ),
            (30, 18, (0, 0, 30, 18), 30.0, 18.0, [0.0; 4], 1.5),
            (6, 5, (0, 0, 6, 5), 6.0, 5.0, [2.0; 4], 1.0),
            (
                20,
                20,
                (0, 0, 20, 20),
                20.0,
                20.0,
                [9.0, 0.0, 9.0, 0.0],
                4.0,
            ),
        ];
        for (bw, bh, bounds, w, h, radii, thickness) in stroke_cases {
            let stride = bw * 4;
            let mut got = vec![0u8; stride * bh];
            let mut want = vec![0u8; stride * bh];
            let color = [0.9, 0.3, 0.5, 0.85];
            stroke_rounded(&mut got, stride, bounds, w, h, radii, thickness, color);
            reference_stroke(&mut want, stride, bounds, w, h, radii, thickness, color);
            assert_eq!(
                got, want,
                "stroke {bounds:?} {w}x{h} r{radii:?} t={thickness}"
            );
        }
    }
}

#[cfg(test)]
mod safety_tests {
    use super::*;

    #[test]
    fn painting_ignores_out_of_bounds_geometry() {
        let mut pixels = vec![0u8; 8 * 8 * 4];
        let stride = 8 * 4;
        fill_rounded(
            &mut pixels,
            stride,
            (-1000, -1000, 1000, 1000),
            f32::MAX,
            f32::MAX,
            [f32::MAX; 4],
            [1.0, 0.0, 0.0, 1.0],
        );
        stroke_rounded(
            &mut pixels,
            stride,
            (i32::MIN, i32::MIN, i32::MAX, i32::MAX),
            f32::NAN,
            f32::INFINITY,
            [f32::NAN; 4],
            f32::MAX,
            [0.0, 1.0, 0.0, 1.0],
        );
        fill_circle(
            &mut pixels,
            stride,
            f32::MAX,
            f32::MIN,
            f32::MAX,
            [0.0, 0.0, 1.0, 1.0],
        );
        stroke_line(
            &mut pixels,
            stride,
            f32::NAN,
            f32::INFINITY,
            f32::MAX,
            f32::MIN,
            f32::MAX,
            [1.0, 1.0, 1.0, 1.0],
        );
        assert_eq!(pixels.len(), 8 * 8 * 4);
    }

    #[test]
    fn bar_clamps_hostile_style() {
        let mut style = Style::default();
        style.height = i32::MAX;
        style.radius = i32::MAX;
        style.bottom_radius = i32::MIN;
        style.shadow_blur = f32::MAX;
        style.shadow_size = i32::MAX;
        style.font_size = f32::MAX;
        style.icon_size = i32::MAX;
        style.traffic_radius = i32::MAX;
        style.buttons[0].radius = i32::MAX;
        style.sanitize();
        let mut bar = Bar::new();
        bar.update(&style, i32::MAX, "hostile", "test", true, 1, false);
        let size = bar.texture_size();
        assert!(size.w <= 8192 + 2 * 132);
        assert!(size.h <= 256 + 132 + 132);
    }

    #[test]
    fn malformed_button_array_is_rejected_without_panicking() {
        let json = r#"{"height":"not-a-number"}"#;
        assert!(serde_json::from_str::<Style>(json).is_err());
    }
}

#[cfg(test)]
mod outline_tests {
    use super::*;

    #[test]
    fn parses_bottom_outline_fields() {
        let style: Style = serde_json::from_str(
            r#"{"bottom_outline":true,"bottom_outline_width":3,"bottom_outline_color":[1.0,0.0,1.0],"bottom_outline_opacity":1.0}"#,
        )
        .expect("bottom outline fields parse");
        assert!(style.bottom_outline);
        assert_eq!(style.bottom_outline_width, 3);
        assert_eq!(style.bottom_outline_color, [1.0, 0.0, 1.0]);
    }
}

#[cfg(test)]
mod symbol_centering_tests {
    use super::*;

    #[test]
    fn filled_lock_is_centered_by_its_ink() {
        let width = 160;
        let height = 160;
        let stride = width * 4;
        let mut pixels = vec![0u8; stride * height];
        draw_centered_symbol(
            &mut pixels,
            stride,
            80.0,
            80.0,
            64.0,
            '\u{e88d}',
            true,
            [1.0, 1.0, 1.0, 1.0],
        );
        let mut min_x = width;
        let mut max_x = 0;
        let mut min_y = height;
        let mut max_y = 0;
        for y in 0..height {
            for x in 0..width {
                if pixels[y * stride + x * 4 + 3] > 8 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        let centre_x = (min_x + max_x + 1) as f32 * 0.5;
        let centre_y = (min_y + max_y + 1) as f32 * 0.5;
        assert!((centre_x - 80.0).abs() <= 1.5, "x {centre_x}");
        assert!((centre_y - 80.0).abs() <= 1.5, "y {centre_y}");
    }
}

#[cfg(test)]
mod traffic_light_tests {
    use super::*;
    use glint::titlebar::{contrast_ratio, relative_luminance};

    /// Ink bounds and coverage-count of a rendered glyph on transparency.
    fn glyph_ink(
        pixels: &[u8],
        stride: usize,
        width: usize,
        height: usize,
    ) -> (f32, f32, usize, usize, usize) {
        let (mut min_x, mut max_x, mut min_y, mut max_y, mut count) =
            (width, 0usize, height, 0usize, 0usize);
        for y in 0..height {
            for x in 0..width {
                if pixels[y * stride + x * 4 + 3] > 16 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                    count += 1;
                }
            }
        }
        assert!(count > 0, "glyph painted no ink");
        (
            (min_x + max_x + 1) as f32 * 0.5,
            (min_y + max_y + 1) as f32 * 0.5,
            max_x + 1 - min_x,
            max_y + 1 - min_y,
            count,
        )
    }

    fn render_traffic_glyph(index: usize, filled: bool, bold: bool, cx: f32, cy: f32) -> Vec<u8> {
        let (width, height) = (64usize, 64usize);
        let stride = width * 4;
        let mut pixels = vec![0u8; stride * height];
        draw_traffic_symbol(
            &mut pixels,
            stride,
            cx,
            cy,
            12.95,
            traffic_glyph_code(index),
            filled,
            bold,
            [0.08, 0.08, 0.08, 1.0],
        );
        pixels
    }

    #[test]
    fn traffic_glyphs_exist_in_both_bundled_faces() {
        // Maximize is mango's `expand_content`, not `fullscreen`.
        assert_eq!(traffic_glyph_code(MAXIMIZE), '\u{f830}');
        for index in [CLOSE, MINIMIZE, MAXIMIZE] {
            let code = traffic_glyph_code(index);
            for family in [
                "Material Symbols Rounded Outlined",
                "Material Symbols Rounded Filled",
            ] {
                let font = load_font(family, 500).expect("bundled symbol face");
                assert_ne!(
                    font.lookup_glyph_index(code),
                    0,
                    "{family} missing U+{:04X}",
                    code as u32
                );
            }
        }
    }

    #[test]
    fn traffic_glyph_ink_is_centered_for_all_buttons_and_states() {
        for index in [CLOSE, MINIMIZE, MAXIMIZE] {
            let mut centres = Vec::new();
            for (filled, bold) in [(false, false), (true, true)] {
                // Fractional centre exercises subpixel placement.
                let pixels = render_traffic_glyph(index, filled, bold, 32.3, 31.7);
                let (cx, cy, _, _, _) = glyph_ink(&pixels, 64 * 4, 64, 64);
                assert!(
                    (cx - 32.3).abs() <= 1.0,
                    "button {index} filled={filled} centre_x {cx}"
                );
                assert!(
                    (cy - 31.7).abs() <= 1.0,
                    "button {index} filled={filled} centre_y {cy}"
                );
                centres.push((cx, cy));
            }
            // Same centre and (nearly) same nominal size across states:
            // hover emboldens, it must not jump.
            assert!(
                (centres[0].0 - centres[1].0).abs() <= 1.0
                    && (centres[0].1 - centres[1].1).abs() <= 1.0,
                "button {index} centre moved on hover: {centres:?}"
            );
        }
    }

    #[test]
    fn hover_glyph_is_bolder_than_rest_without_size_jump() {
        let ink_sum = |pixels: &[u8]| -> u32 {
            pixels.iter().skip(3).step_by(4).map(|&v| u32::from(v)).sum()
        };
        for index in [CLOSE, MINIMIZE, MAXIMIZE] {
            let rest = render_traffic_glyph(index, false, false, 32.0, 32.0);
            let (_, _, rw, rh, _) = glyph_ink(&rest, 64 * 4, 64, 64);
            let rsum = ink_sum(&rest);
            let hover = render_traffic_glyph(index, true, true, 32.0, 32.0);
            let (_, _, hw, hh, _) = glyph_ink(&hover, 64 * 4, 64, 64);
            let hsum = ink_sum(&hover);
            assert!(
                hsum > rsum,
                "button {index}: hover ink sum {hsum} <= rest {rsum}"
            );
            assert!(
                hw <= rw + 2 && hh <= rh + 2,
                "button {index}: hover bbox {hw}x{hh} vs rest {rw}x{rh}"
            );
        }
    }

    #[test]
    fn glyph_contrast_color_reads_on_user_and_default_fills() {
        let bar_bg = [0.13, 0.13, 0.13, 1.0];
        // Migrated/user fills: one sage for all, plus matugen's trio.
        let mut fills: Vec<[f32; 4]> = vec![
            [0.741, 0.792, 0.725, 1.0], // #bdcab9
            [1.0, 0.706, 0.671, 1.0],   // matugen error
            [0.631, 0.808, 0.843, 1.0], // matugen tertiary
            [0.722, 0.8, 0.714, 1.0],   // matugen secondary
            [0.05, 0.1, 0.3, 1.0],      // a genuinely dark fill
        ];
        // Shipped defaults (red/yellow/green).
        fills.extend(Style::default().buttons.iter().map(|b| b.background_color));
        for fill in fills {
            let glyph = glyph_contrast_color(fill, bar_bg, 1.0);
            let ratio = contrast_ratio([glyph[0], glyph[1], glyph[2]], [fill[0], fill[1], fill[2]]);
            assert!(
                ratio >= 4.5,
                "fill {fill:?} glyph {glyph:?} ratio {ratio:.2}"
            );
        }
        // Pastel and default fills take the dark ink; a dark fill the light.
        let pastel = glyph_contrast_color([0.741, 0.792, 0.725, 1.0], bar_bg, 1.0);
        assert!(relative_luminance([pastel[0], pastel[1], pastel[2]]) < 0.05);
        let dark_fill = glyph_contrast_color([0.05, 0.1, 0.3, 1.0], bar_bg, 1.0);
        assert!(relative_luminance([dark_fill[0], dark_fill[1], dark_fill[2]]) > 0.7);
    }

    #[test]
    fn unfocused_desaturation_moves_fill_toward_grey() {
        let red = [1.0, 0.373, 0.341, 1.0];
        let greyed = desaturate(red, 0.55);
        let spread = |c: [f32; 4]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
        assert!(spread(greyed) < spread(red) * 0.6, "{greyed:?}");
        let lifted = brighten(greyed, 0.15);
        assert!(lifted[0] > greyed[0] && lifted[3] == greyed[3]);
    }

    fn read_bar_pixels(bar: &mut Bar) -> Vec<u8> {
        let mut out = Vec::new();
        let mut context = bar.buffer.render();
        let _ = context.draw(|memory| {
            out.extend_from_slice(memory);
            Ok::<_, std::convert::Infallible>(vec![])
        });
        out
    }

    fn icon_test_style() -> Style {
        let mut style = Style::default();
        style.height = 16;
        style.shadow = false;
        style.icon = true;
        style.icon_size = 8;
        style.icon_radius = 0;
        style.icon_monochrome = true;
        style.padding_x = 4;
        style.slot_icon = Align::Left;
        style.background = [0.1, 0.1, 0.1, 1.0];
        style.opacity = 0.5;
        style.border_wrap = false;
        style.outline_width = 0;
        style.border_width = 0;
        style.bottom_outline = false;
        for button in &mut style.buttons {
            button.enabled = false;
        }
        style.buttons[MAXIMIZE].color = [0.73, 0.78, 0.82, 1.0];
        style
    }

    #[test]
    fn monochrome_icon_preserves_dark_tile_and_light_glyph() {
        let mut rgba = vec![50u8; 8 * 8 * 4];
        for y in 0..8 {
            for x in 0..8 {
                let i = (y * 8 + x) * 4;
                rgba[i] = 50;
                rgba[i + 1] = 50;
                rgba[i + 2] = 50;
                rgba[i + 3] = 255;
            }
        }
        for y in 2..6 {
            for x in 2..6 {
                let i = (y * 8 + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[245, 245, 245, 255]);
            }
        }
        let mut style = icon_test_style();
        style.icon_size = 8;
        let mut bar = Bar::new();
        bar.icon = Some(Arc::new(crate::appicon::DecodedIcon { w: 8, h: 8, rgba }));
        bar.update(&style, 40, "", "test", true, 1, false);
        let pixels = read_bar_pixels(&mut bar);
        let px = |x: usize, y: usize| {
            let i = (y * 40 + x) * 4;
            [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
        };
        let tile = px(4, 4);
        let glyph = px(8, 8);
        // Dock model: source alpha (opaque tile) and internal
        // contrast survive the tint — the dark tile stays an opaque
        // dark shade, the light glyph a bright accent shade.
        assert_eq!(tile[3], 255, "dark tile must stay opaque: {tile:?}");
        assert_eq!(glyph[3], 255, "accent glyph must be opaque: {glyph:?}");
        assert!(
            tile[0] < glyph[0] && tile[1] < glyph[1] && tile[2] < glyph[2],
            "tile/glyph contrast flattened: tile {tile:?} glyph {glyph:?}"
        );
        assert!(
            glyph[0] > 170 && glyph[1] > 180 && glyph[2] > 190,
            "glyph tint is not the accent: {glyph:?}"
        );
    }

    #[test]
    fn monochrome_icon_tints_light_tile_and_keeps_logo_shading() {
        let mut rgba = vec![245u8; 8 * 8 * 4];
        for i in rgba.iter_mut().skip(3).step_by(4) {
            *i = 255;
        }
        for y in 3..5 {
            for x in 3..5 {
                let i = (y * 8 + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[100, 60, 40, 255]);
            }
        }
        let mut style = icon_test_style();
        style.icon_size = 8;
        let mut bar = Bar::new();
        bar.icon = Some(Arc::new(crate::appicon::DecodedIcon { w: 8, h: 8, rgba }));
        bar.update(&style, 40, "", "test", true, 1, false);
        let pixels = read_bar_pixels(&mut bar);
        let px = |x: usize, y: usize| {
            let i = (y * 40 + x) * 4;
            [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
        };
        let tile = px(4, 4);
        assert_eq!(tile[3], 255, "light tile must be opaque accent: {tile:?}");
        assert!(
            tile[0] > 170 && tile[1] > 180 && tile[2] > 190,
            "light tile tint is not the accent: {tile:?}"
        );
        let logo = px(8, 8);
        assert_eq!(
            logo[3], 255,
            "logo shading must stay opaque like the tile: {logo:?}"
        );
        assert!(
            logo[0] < tile[0] && logo[1] < tile[1] && logo[2] < tile[2],
            "logo should read darker than the tile: {logo:?} vs {tile:?}"
        );
    }

    #[test]
    fn monochrome_margined_tile_keeps_detail_and_transparent_margin() {
        // Regression for the flattened titlebar icon: a light tile
        // with a transparent margin and dark internal arcs was
        // classified symbolic (sparse ring) and filled solid accent.
        // It must classify full-bleed: margin transparent, tile
        // opaque, arcs darker than the tile.
        let mut rgba = vec![0u8; 16 * 16 * 4];
        for y in 2..14 {
            for x in 2..14 {
                let i = (y * 16 + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[240, 240, 240, 255]);
            }
        }
        for y in 6..10 {
            for x in 6..10 {
                let i = (y * 16 + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[70, 70, 70, 255]);
            }
        }
        let mut style = icon_test_style();
        style.icon_size = 16;
        let mut bar = Bar::new();
        bar.icon = Some(Arc::new(crate::appicon::DecodedIcon { w: 16, h: 16, rgba }));
        bar.update(&style, 40, "", "test", true, 1, false);
        let pixels = read_bar_pixels(&mut bar);
        let px = |x: usize, y: usize| {
            let i = (y * 40 + x) * 4;
            [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
        };
        // (4, 8) is inside the bar (CSS-fitted 13px radius on a 16px
        // bar) and inside the icon's transparent source margin, two
        // pixels clear of the tile edge so bilinear sampling cannot
        // leak tile ink into it.
        let margin = px(4, 8);
        let bg = px(35, 4);
        // Bilinear edge sampling may leak a couple of alpha LSBs from
        // the tile; the margin must otherwise match the bare bar.
        assert!(
            margin[..3] == bg[..3] && margin[3] < bg[3] + 8,
            "transparent margin filled: margin {margin:?} bg {bg:?}"
        );
        let tile = px(8, 4);
        let arcs = px(12, 8);
        assert_eq!(tile[3], 255, "tile must be opaque: {tile:?}");
        assert_eq!(arcs[3], 255, "arcs must be opaque: {arcs:?}");
        assert!(
            arcs[0] < tile[0] && arcs[1] < tile[1] && arcs[2] < tile[2],
            "internal detail flattened: tile {tile:?} arcs {arcs:?}"
        );
    }

    #[test]
    fn monochrome_translucent_icon_keeps_source_alpha() {
        let mut rgba = vec![0u8; 8 * 8 * 4];
        for i in rgba.chunks_exact_mut(4) {
            i.copy_from_slice(&[240, 240, 240, 128]);
        }
        let mut style = icon_test_style();
        style.icon_size = 8;
        let mut bar = Bar::new();
        bar.icon = Some(Arc::new(crate::appicon::DecodedIcon { w: 8, h: 8, rgba }));
        bar.update(&style, 40, "", "test", true, 1, false);
        let pixels = read_bar_pixels(&mut bar);
        let px = |x: usize, y: usize| {
            let i = (y * 40 + x) * 4;
            [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
        };
        let tile = px(8, 8);
        let bg = px(35, 4);
        assert!(
            tile[3] > bg[3] && tile[3] < 255,
            "translucent source alpha flattened: tile {tile:?} bg {bg:?}"
        );
    }

    #[test]
    fn long_title_ink_reaches_clip_edge_with_ellipsis() {
        // 90px bar, icon at left: title area is 20..70 (centered
        // symmetric reserve). A long title must ellipsize and fill
        // the area to the clip edge; a short title stays centred
        // well inside it.
        let style = icon_test_style();
        let rightmost_ink = |title: &str| {
            let mut bar = Bar::new();
            bar.update(&style, 90, title, "test", true, 1, false);
            let pixels = read_bar_pixels(&mut bar);
            let mut rightmost = 0usize;
            for y in 0..16 {
                for x in 20..90 {
                    let i = (y * 90 + x) * 4;
                    if pixels[i] > 120 {
                        rightmost = rightmost.max(x);
                    }
                }
            }
            rightmost
        };
        let long_right = rightmost_ink("A Very Long Window Title That Should Overflow");
        assert!(
            (58..=70).contains(&long_right),
            "ellipsized title should reach the clip edge, ink to {long_right}"
        );
        let short_right = rightmost_ink("Hi");
        assert!(
            short_right < 58,
            "short title should stay centred inside, ink to {short_right}"
        );
    }

    #[test]
    fn hover_repaints_next_update_even_frozen_during_resize() {
        let mut style = Style::default();
        style.glyph_always = true;
        let mut bar = Bar::new();
        bar.update(&style, 400, "title", "app", true, 1, false);
        assert_eq!(bar.width, 400);

        // Small width-only change while frozen: hysteresis swallows it.
        bar.update(&style, 408, "title", "app", true, 1, true);
        assert_eq!(
            bar.width, 400,
            "small width-only frozen update should be swallowed"
        );

        // A large width jump rebuilds even while frozen (realtime width).
        bar.update(&style, 500, "title", "app", true, 1, true);
        assert_eq!(
            bar.width, 500,
            "large width jump should rebuild even frozen"
        );

        // A hover change in the same situation must rasterize now.
        bar.hover = Some(CLOSE);
        bar.update(&style, 500, "title", "app", true, 1, true);
        assert_eq!(bar.cached_hover, Some(CLOSE));
        assert_eq!(bar.width, 500, "hover change was swallowed by hysteresis");
        // Settle the hover transition, then re-raster at full weight.
        bar.hover_trans[CLOSE] = (
            0.0,
            1.0,
            std::time::Instant::now() - std::time::Duration::from_millis(300),
        );
        bar.update(&style, 500, "title", "app", true, 1, true);
        let hovered_pixels = read_bar_pixels(&mut bar);

        // Clearing hover at the same width repaints too, and only the
        // hovered button's pixels change.
        bar.hover = None;
        bar.update(&style, 500, "title", "app", true, 1, true);
        bar.hover_trans[CLOSE] = (
            1.0,
            0.0,
            std::time::Instant::now() - std::time::Duration::from_millis(300),
        );
        bar.update(&style, 500, "title", "app", true, 1, true);
        assert_eq!(bar.cached_hover, None);
        let rest_pixels = read_bar_pixels(&mut bar);
        assert_ne!(hovered_pixels, rest_pixels);
        let tex_w = bar.texture_size().w as usize;
        let pad = bar.pad;
        let diff_in = |rect: Rectangle<i32, Logical>| {
            let mut diffs = 0;
            for y in (pad + rect.loc.y)..(pad + rect.loc.y + rect.size.h) {
                for x in (pad + rect.loc.x)..(pad + rect.loc.x + rect.size.w) {
                    let i = (y as usize * tex_w + x as usize) * 4;
                    if hovered_pixels[i..i + 4] != rest_pixels[i..i + 4] {
                        diffs += 1;
                    }
                }
            }
            diffs
        };
        assert!(
            diff_in(bar.buttons[CLOSE].unwrap()) > 0,
            "close button unchanged on hover"
        );
        assert_eq!(
            diff_in(bar.buttons[MINIMIZE].unwrap()),
            0,
            "unhovered button changed"
        );
    }

    #[test]
    fn traffic_order_is_sanitized_to_valid_permutation() {
        let mut style = Style::default();
        style.traffic_order = [99, 2, 2];
        style.sanitize();
        let mut sorted = style.traffic_order;
        sorted.sort_unstable();
        assert_eq!(sorted, [0, 1, 2]);
        assert_eq!(style.traffic_order[0], 2);

        // Bar::update also stays safe even when sanitize() was skipped.
        let mut raw = Style::default();
        raw.traffic_order = [1, 42, 0];
        let mut bar = Bar::new();
        bar.update(&raw, 400, "title", "app", true, 1, false);
        assert_eq!(bar.width, 400);
    }

    #[test]
    fn weight_morph_has_no_frame_one_alpha_spike() {
        let ink_sum = |index: usize, weight: f32| -> f32 {
            let (width, height) = (64usize, 64usize);
            let stride = width * 4;
            let mut pixels = vec![0u8; stride * height];
            draw_traffic_symbol_morph(
                &mut pixels,
                stride,
                32.0,
                32.0,
                12.95,
                traffic_glyph_code(index),
                false,
                weight,
                1.0,
                [0.12, 0.12, 0.12, 0.90],
            );
            pixels.iter().skip(3).step_by(4).map(|&a| f32::from(a)).sum()
        };
        for index in [CLOSE, MINIMIZE, MAXIMIZE] {
            let rest = ink_sum(index, 0.0);
            let first = ink_sum(index, 0.01);
            let mid = ink_sum(index, 0.5);
            let full = ink_sum(index, 1.0);
            assert!(
                first <= rest * 1.05,
                "button {index}: frame-1 jump rest={rest:.1} first={first:.1}"
            );
            assert!(mid >= rest && mid <= full, "button {index}: non-monotonic {rest:.1} {mid:.1} {full:.1}");
            assert!(full > rest * 1.15, "button {index}: hover barely changed {rest:.1} -> {full:.1}");
        }
    }

    #[test]
    fn hidden_glyphs_reveal_on_cluster_hover_and_stay_steady_across_buttons() {
        let mut style = Style::default();
        style.glyph_always = false;
        style.shadow = false;
        style.buttons[0].background_color = [0.804, 0.780, 0.675, 1.0];
        style.buttons[1].background_color = [0.804, 0.780, 0.675, 1.0];
        style.buttons[2].background_color = [0.804, 0.780, 0.675, 1.0];
        let mut bar = Bar::new();
        bar.update(&style, 400, "title", "app", true, 1, false);
        let hidden = read_bar_pixels(&mut bar);

        // Hover close -> cluster reveals all three glyphs once settled.
        bar.hover = Some(CLOSE);
        bar.update(&style, 400, "title", "app", true, 1, false);
        let past = std::time::Instant::now() - std::time::Duration::from_millis(400);
        bar.hover_trans[CLOSE] = (0.0, 1.0, past);
        bar.cluster_trans = (0.0, 1.0, past);
        bar.update(&style, 400, "title", "app", true, 1, false);
        let revealed = read_bar_pixels(&mut bar);
        let tex_w = bar.texture_size().w as usize;
        let diff_in = |a: &[u8], b: &[u8], rect: Rectangle<i32, Logical>| {
            let mut diffs = 0;
            for y in rect.loc.y..(rect.loc.y + rect.size.h) {
                for x in rect.loc.x..(rect.loc.x + rect.size.w) {
                    let i = (y as usize * tex_w + x as usize) * 4;
                    if a[i..i + 4] != b[i..i + 4] {
                        diffs += 1;
                    }
                }
            }
            diffs
        };
        for index in [CLOSE, MINIMIZE, MAXIMIZE] {
            assert!(
                diff_in(&hidden, &revealed, bar.buttons[index].unwrap()) > 0,
                "button {index} did not reveal on cluster hover"
            );
        }

        // Switching to minimize keeps cluster_trans settled at 1.0.
        bar.hover = Some(MINIMIZE);
        bar.update(&style, 400, "title", "app", true, 1, false);
        assert_eq!(bar.cluster_trans.1, 1.0);
        assert_eq!(bar.cluster_progress_cached, [1.0; 3]);
    }

    #[test]
    fn hover_animating_stays_true_until_settled_after_hitch() {
        let mut style = Style::default();
        style.glyph_always = false;
        let mut bar = Bar::new();
        bar.update(&style, 400, "title", "app", true, 1, false);
        bar.hover = Some(CLOSE);
        bar.update(&style, 400, "title", "app", true, 1, false);
        // Simulate a frame hitch past the full animation duration before
        // the final settled frame was rasterized.
        let past = std::time::Instant::now() - std::time::Duration::from_millis(500);
        bar.hover_trans[CLOSE] = (0.0, 1.0, past);
        bar.cluster_trans = (0.0, 1.0, past);
        assert!(
            bar.hover_animating(),
            "hitch past deadline must still schedule one settled repaint"
        );
        bar.update(&style, 400, "title", "app", true, 1, false);
        assert!(
            !bar.hover_animating(),
            "bar stayed animating after final settled repaint"
        );
    }

    #[test]
    fn traffic_hit_rects_round_and_have_no_dead_gap_for_odd_spacing() {
        let mut style = Style::default();
        style.height = 35;
        style.shadow = false;
        style.traffic_gap = 7;
        style.traffic_order = [MINIMIZE, MAXIMIZE, CLOSE];
        let mut bar = Bar::new();
        bar.update(&style, 400, "title", "app", true, 1, false);
        let min_r = bar.buttons[MINIMIZE].unwrap();
        let max_r = bar.buttons[MAXIMIZE].unwrap();
        let close_r = bar.buttons[CLOSE].unwrap();
        assert_eq!(min_r.loc.x + min_r.size.w, max_r.loc.x);
        assert_eq!(max_r.loc.x + max_r.size.w, close_r.loc.x);
        assert!(min_r.size.h >= style.traffic_radius * 2);
        assert!(min_r.loc.y >= 0 && min_r.loc.y + min_r.size.h <= style.height);
    }

    #[test]
    fn shadow_is_exterior_only_with_band_spans() {
        // Regression guard for the band-limited shadow loop: no shadow
        // may leak into the bar interior (it showed through the
        // translucent background as a centre gradient), while the
        // exterior band just outside the edge still paints.
        let style = Style::default();
        assert!(style.shadow);
        let mut bar = Bar::new();
        bar.update(&style, 400, "title", "app", true, 1, false);
        let pixels = read_bar_pixels(&mut bar);
        let tex_w = bar.texture_size().w as usize;
        let pad = bar.pad.max(1);
        let px = |x: i32, y: i32| -> [u8; 4] {
            let i = (y as usize * tex_w + x as usize) * 4;
            pixels[i..i + 4].try_into().unwrap()
        };
        // Bar interior (centre and just inside the top edge): pure
        // background alpha, untouched by shadow.
        let bg_alpha = (style.background[3] * style.opacity * 255.0).round() as u8;
        assert_eq!(px(pad + 200, pad + 19)[3], bg_alpha, "bar centre shadowed");
        assert_eq!(
            px(pad + 200, pad + 1)[3],
            bg_alpha,
            "top-edge interior shadowed"
        );
        // Just outside the top edge: shadow present.
        let above = px(pad + 200, pad - 1);
        assert!(above[3] > 0 && above[3] < bg_alpha, "above-edge {above:?}");
        // Far corner of the padded texture: fully transparent.
        assert_eq!(px(0, 0), [0, 0, 0, 0]);
    }

    #[test]
    fn attached_bar_shadow_never_paints_over_content() {
        // Regression guard for the funky attached-bar band: the
        // texture is symmetric (height + 2*pad, the size every draw
        // site computes) and an attached bar's shadow is clipped to
        // outside the content rect, so nothing paints below the bar
        // or into its rounded bottom corners over the window surface.
        for bottom_radius in [0, 4] {
            let mut style = Style::default();
            style.attached = true;
            style.bottom_radius = bottom_radius;
            let mut bar = Bar::new();
            bar.update(&style, 400, "title", "app", true, 1, false);
            let pad = bar.pad.max(1);
            assert_eq!(
                bar.texture_size().h,
                style.height + pad * 2,
                "attached bottom_radius={bottom_radius} texture must be symmetric"
            );
            let pixels = read_bar_pixels(&mut bar);
            let tex_w = bar.texture_size().w as usize;
            let px = |x: i32, y: i32| -> [u8; 4] {
                let i = (y as usize * tex_w + x as usize) * 4;
                pixels[i..i + 4].try_into().unwrap()
            };
            // Below-bar rows (over window content when attached): clear.
            for y in pad + style.height..pad + style.height + pad {
                assert_eq!(px(pad + 200, y), [0, 0, 0, 0], "below bar y={y}");
                assert_eq!(px(pad + 2, y), [0, 0, 0, 0], "below bar corner y={y}");
            }
            // Bottom corner notch inside the content rect (rounded
            // bottom only): no shadow paint; the 1px outline's AA
            // tail there stays faint.
            if bottom_radius > 0 {
                let notch = px(pad, pad + style.height - 1);
                assert!(notch[3] < 32, "corner notch shadowed {notch:?}");
            }
            // Above the bar the exterior shadow still paints, softened
            // at the edge (no hard max-alpha rim).
            let above = px(pad + 200, pad - 1);
            assert!(above[3] > 0, "above-edge shadow missing {above:?}");
            assert!(
                above[3] <= (style.shadow_color[3] * 0.55 * 255.0) as u8 + 1,
                "above-edge rim too hard {above:?}"
            );
        }
        // Detached bars keep their full exterior shadow, below included.
        let mut style = Style::default();
        style.attached = false;
        let mut bar = Bar::new();
        bar.update(&style, 400, "title", "app", true, 1, false);
        let pad = bar.pad.max(1);
        assert_eq!(bar.texture_size().h, style.height + pad * 2);
        let pixels = read_bar_pixels(&mut bar);
        let tex_w = bar.texture_size().w as usize;
        let below = pixels[((pad + style.height) as usize * tex_w + (pad + 200) as usize) * 4 + 3];
        assert!(below > 0, "detached below-bar shadow missing");
    }

    #[test]
    fn force_raster_repaints_on_next_update() {
        let style = Style::default();
        let mut bar = Bar::new();
        bar.update(&style, 400, "title", "app", true, 1, false);
        // Small resize while frozen: stretched, not re-rasterized.
        bar.update(&style, 408, "title", "app", true, 1, true);
        assert_eq!(bar.width, 400);
        // Resize release forces the deferred raster; it must land on
        // the very next update, not be swallowed by the hysteresis
        // (`!stable` with `stale_frames < 4`).
        bar.force_raster();
        bar.update(&style, 500, "title", "app", true, 1, false);
        assert_eq!(bar.width, 500);
        assert!(bar.last_raster_at.is_some());
        assert_eq!(bar.stale_frames, 0);
    }
}

#[cfg(test)]
mod bench_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    #[ignore = "timing bench: cargo test -p kitwm bench_ -- --ignored --nocapture"]
    fn bench_bar_update_1700() {
        let style = Style::default();
        let mut bar = Bar::new();
        bar.update(
            &style,
            1700,
            "Some Window Title - App",
            "gtk4-demo",
            true,
            1,
            false,
        );
        let n = 30;
        let start = Instant::now();
        for i in 0..n {
            let w = if i % 2 == 0 { 1700 } else { 1701 };
            bar.update(
                &style,
                w,
                "Some Window Title - App",
                "gtk4-demo",
                true,
                1,
                false,
            );
        }
        eprintln!(
            "Bar::update rebuild avg: {:.3} ms",
            start.elapsed().as_secs_f64() * 1000.0 / n as f64
        );
    }

    #[test]
    #[ignore = "timing bench: cargo test -p kitwm bench_ -- --ignored --nocapture"]
    fn bench_bar_update_noshadow() {
        let mut style = Style::default();
        style.shadow = false;
        let mut bar = Bar::new();
        bar.update(
            &style,
            1700,
            "Some Window Title - App",
            "gtk4-demo",
            true,
            1,
            false,
        );
        let n = 30;
        let start = Instant::now();
        for i in 0..n {
            let w = if i % 2 == 0 { 1700 } else { 1701 };
            bar.update(
                &style,
                w,
                "Some Window Title - App",
                "gtk4-demo",
                true,
                1,
                false,
            );
        }
        eprintln!(
            "Bar::update (no shadow) avg: {:.3} ms",
            start.elapsed().as_secs_f64() * 1000.0 / n as f64
        );
    }

    #[test]
    #[ignore = "timing bench: cargo test -p kitwm bench_ -- --ignored --nocapture"]
    fn bench_fill_1700() {
        let (width, height) = (1756usize, 94usize);
        let stride = width * 4;
        let n = 30;
        let start = Instant::now();
        for _ in 0..n {
            let mut pixels = vec![0u8; stride * height];
            fill_rounded(
                &mut pixels,
                stride,
                (28, 28, 28 + 1700, 28 + 38),
                1700.0,
                38.0,
                [13.0, 13.0, 0.0, 0.0],
                [0.106, 0.11, 0.125, 0.94],
            );
            std::hint::black_box(&pixels);
        }
        eprintln!(
            "fill_rounded 1700x38 avg: {:.3} ms",
            start.elapsed().as_secs_f64() * 1000.0 / n as f64
        );
    }

    #[test]
    #[ignore = "timing bench: cargo test -p kitwm bench_ -- --ignored --nocapture"]
    fn bench_glyph_draw() {
        if let Some(g) = cached_symbol(false, 12.95, traffic_glyph_code(CLOSE)) {
            eprintln!(
                "glyph metrics: {}x{} ink={:?}",
                g.metrics.width, g.metrics.height, g.ink
            );
        }
        let (width, height) = (64usize, 64usize);
        let stride = width * 4;
        let n = 300;
        let start = Instant::now();
        for _ in 0..n {
            let mut pixels = vec![0u8; stride * height];
            draw_traffic_symbol_morph(
                &mut pixels,
                stride,
                32.0,
                32.0,
                12.95,
                traffic_glyph_code(CLOSE),
                false,
                1.0,
                1.0,
                [0.12, 0.12, 0.12, 0.90],
            );
        }
        eprintln!(
            "traffic glyph (bold x5) avg: {:.4} ms",
            start.elapsed().as_secs_f64() * 1000.0 / n as f64
        );
    }

    #[test]
    fn scaled_raster_supersamples_texture_but_keeps_logical_geometry() {
        let style = Style::default();
        let mut bar = Bar::new();
        bar.update_scaled(&style, 400, "Title", "app", true, 1, false, 1.25);
        let logical = bar.texture_size();
        // Raster is 1.25x: wider than the logical bar plus pads.
        assert!(logical.w > 400, "texture {logical:?} should supersample");
        // Reported geometry stays logical for hit-testing/layout.
        assert_eq!(bar.raster_width(), 400);
        assert_eq!(bar.width, 400);
        assert_eq!(bar.height, style.height);
        for hit in bar.buttons.iter().flatten() {
            assert!(
                hit.loc.x >= 0 && hit.loc.x + hit.size.w <= 400,
                "hit rect {hit:?} escaped the logical bar"
            );
        }
        // Scale 1.0 path is unchanged.
        let mut plain = Bar::new();
        plain.update(&style, 400, "Title", "app", true, 1, false);
        assert!(plain.texture_size().w < logical.w);
    }

    #[test]
    fn bar_radius_above_half_height_keeps_css_arc() {
        // Regression: a 22px top radius on a 35px bar (4px junction)
        // used to clamp to 17.5px in the raster while border/shadow
        // consumers kept 22px, drawing a second offset outline at
        // the top corners. The raster must now follow the full CSS
        // arc: top row inset ~17px, smooth monotone approach to the
        // straight left edge, square bottom-left corner.
        let (w, h) = (220usize, 35usize);
        let stride = w * 4;
        for r in [22.0f32, 30.0] {
            let mut pixels = vec![0u8; stride * h];
            fill_rounded(
                &mut pixels,
                stride,
                (0, 0, w as i32, h as i32),
                w as f32,
                h as f32,
                [r, r, 4.0, 4.0],
                [0.25, 0.27, 0.3, 1.0],
            );
            let leftmost: Vec<i32> = (0..h)
                .map(|y| {
                    (0..w)
                        .find(|&x| pixels[y * stride + x * 4 + 3] > 128)
                        .map(|x| x as i32)
                        .unwrap_or(-1)
                })
                .collect();
            assert!(
                leftmost[0] >= 15,
                "r={r}: top row leftmost {} should follow the unclamped arc",
                leftmost[0]
            );
            // Top arc: monotone approach to the straight edge. The
            // last 4px are the small bottom arc, allowed to inset.
            for (y, pair) in leftmost.windows(2).enumerate() {
                let ok = if y + 1 < h - 4 {
                    pair[1] <= pair[0] && pair[0] - pair[1] <= 5
                } else {
                    (pair[1] - pair[0]).abs() <= 1
                };
                assert!(ok, "r={r}: left edge not smooth at row {y}: {leftmost:?}");
            }
            assert!(
                leftmost[h - 1] <= 2 && leftmost[h - 3] <= 1,
                "r={r}: bottom-left corner must stay near-square: {leftmost:?}"
            );
        }
    }
}
