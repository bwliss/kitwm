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
        if self.fallback_font_weight > 0 {
            self.fallback_font_weight = self.fallback_font_weight.clamp(100, 900);
        }
        self.padding_x = self.padding_x.clamp(0, 512);
        self.padding_y = self.padding_y.clamp(0, 256);
        self.outline_width = self.outline_width.clamp(0, 32);
        self.traffic_radius = self.traffic_radius.clamp(0, 64);
        self.traffic_gap = self.traffic_gap.clamp(0, 128);
        self.traffic_padding = self.traffic_padding.clamp(0, 512);
        self.icon_size = self.icon_size.clamp(0, 128);
        self.icon_radius = self.icon_radius.clamp(0, 64);
        self.font.truncate(256);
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
        // `load_system_fonts` consults fontconfig when available. Minimal
        // images often ship fonts without a fontconfig file, so scan the
        // standard directories as well.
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
        Mutex::new(database)
    })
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
        let wanted = fontdb::Weight(weight);
        let mut ids = Vec::new();
        ids.extend(database.query(&fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            weight: wanted,
            ..fontdb::Query::default()
        }));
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
        let id = ids.first().copied()?;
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
    if loaded.is_none() {
        tracing::warn!(family, weight, "titlebar font not found");
    }
    cache.lock().unwrap().insert(key, loaded.clone());
    loaded
}

// ── pixel painting ──────────────────────────────────────────────────────

pub(crate) fn premultiply(color: [f32; 4], opacity: f32) -> [f32; 4] {
    let alpha = (color[3] * opacity).clamp(0.0, 1.0);
    [
        color[0].clamp(0.0, 1.0) * alpha,
        color[1].clamp(0.0, 1.0) * alpha,
        color[2].clamp(0.0, 1.0) * alpha,
        alpha,
    ]
}

pub(crate) fn blend(dst: &mut [u8], src: [f32; 4]) {
    let inv = 1.0 - src[3];
    dst[0] = ((src[0] * 255.0) + f32::from(dst[0]) * inv).round() as u8;
    dst[1] = ((src[1] * 255.0) + f32::from(dst[1]) * inv).round() as u8;
    dst[2] = ((src[2] * 255.0) + f32::from(dst[2]) * inv).round() as u8;
    dst[3] = ((src[3] * 255.0) + f32::from(dst[3]) * inv).round() as u8;
}

/// Bounds-safe index for one RGBA pixel in a tightly packed buffer.
pub(crate) fn pixel_index(len: usize, stride: usize, x: i32, y: i32) -> Option<usize> {
    if x < 0 || y < 0 || stride == 0 {
        return None;
    }
    let index = (y as usize)
        .checked_mul(stride)?
        .checked_add((x as usize).checked_mul(4)?)?;
    (index.checked_add(4)? <= len).then_some(index)
}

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

fn rounded_sdf(x: f32, y: f32, width: f32, height: f32, radii: [f32; 4]) -> f32 {
    let cx = width * 0.5;
    let cy = height * 0.5;
    let (rx, ry) = if x < cx {
        (radii[0], radii[3])
    } else {
        (radii[1], radii[2])
    };
    let radius = if y < cy { rx } else { ry }
        .min(width * 0.5)
        .min(height * 0.5);
    let qx = (x - cx).abs() - (cx - radius);
    let qy = (y - cy).abs() - (cy - radius);
    // The sqrt term is only needed in the corner squares (both q > 0);
    // elsewhere the SDF reduces to a single-axis distance. Identical
    // results, no libm call for the overwhelming majority of pixels.
    if qx <= 0.0 && qy <= 0.0 {
        qx.max(qy) - radius
    } else if qx <= 0.0 {
        qy - radius
    } else if qy <= 0.0 {
        qx - radius
    } else {
        (qx * qx + qy * qy).sqrt() - radius
    }
}

/// Radii clamped the way [`rounded_sdf`] clamps them, or `None` when the
/// geometry is hostile (non-finite, negative, or huge) and callers must
/// fall back to per-pixel evaluation.
fn clamped_radii(width: f32, height: f32, radii: [f32; 4]) -> Option<[f32; 4]> {
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
        || width > 1.0e6
        || height > 1.0e6
    {
        return None;
    }
    let mut out = [0.0f32; 4];
    for (dst, r) in out.iter_mut().zip(radii) {
        if !r.is_finite() || r < 0.0 || r > 1.0e6 {
            return None;
        }
        *dst = r.min(width * 0.5).min(height * 0.5);
    }
    Some(out)
}

/// Horizontal span of the `sdf <= c` region of a rounded rect at bar-local
/// row `y` (pixel-centre coordinates). `radii` are `[tl, tr, br, bl]`
/// (already clamped by [`clamped_radii`]); `c > 0` dilates, `c < 0`
/// erodes. `None` when the row lies outside the offset region vertically.
///
/// The offset region is the rounded rect expanded/eroded by `c`: bounds
/// `[−c, w+c] × [−c, h+c]`, corner radii `r + c` (clamped at 0, where the
/// corner becomes sharp) around the original corner centres. This is the
/// Minkowski offset of the distance field, exact for [`rounded_sdf`].
pub(crate) fn rounded_offset_row_span(
    y: f32,
    width: f32,
    height: f32,
    radii: [f32; 4],
    c: f32,
) -> Option<(f32, f32)> {
    if y < -c || y > height + c {
        return None;
    }
    let arc_left = |r: f32, centre_y: f32| -> f32 {
        let off = r + c;
        if off <= 0.0 {
            -c
        } else {
            let dy = y - centre_y;
            r - (off * off - dy * dy).max(0.0).sqrt()
        }
    };
    let arc_right = |r: f32, centre_y: f32| -> f32 {
        let off = r + c;
        if off <= 0.0 {
            width + c
        } else {
            let dy = y - centre_y;
            (width - r) + (off * off - dy * dy).max(0.0).sqrt()
        }
    };
    let left = if y < radii[0] {
        arc_left(radii[0], radii[0])
    } else if y > height - radii[3] {
        arc_left(radii[3], height - radii[3])
    } else {
        -c
    };
    let right = if y < radii[1] {
        arc_right(radii[1], radii[1])
    } else if y > height - radii[2] {
        arc_right(radii[2], height - radii[2])
    } else {
        width + c
    };
    Some((left, right))
}

/// Pixel-index window covering bar-local x span `[lo, hi]` (pixel centres
/// at `px − origin + 0.5`), widened by `margin` pixels on both sides.
pub(crate) fn span_pixel_window(origin: i32, lo: f32, hi: f32, margin: i32) -> (i32, i32) {
    let start = (origin as f32 + lo - 0.5).ceil() as i32 - margin;
    let end = (origin as f32 + hi - 0.5).floor() as i32 + margin;
    (start, end)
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

/// Anti-aliased fill coverage from signed distance.
///
/// `clamp(0.5 − sdf)` is the exact pixel-area coverage for a straight
/// edge (the SDF gradient has magnitude 1) and a first-order-exact ramp
/// on curves; the previous 4×4 supersample only quantised that ramp to
/// sixteenths at 16 SDF evaluations per edge pixel.
fn fill_coverage(sdf: f32) -> f32 {
    (0.5 - sdf).clamp(0.0, 1.0)
}

/// Stroke coverage: fraction of the pixel covered by the band
/// `|sdf| <= half`, linear in `|sdf|` (exact for straight bands).
fn stroke_coverage(sdf: f32, half: f32) -> f32 {
    (half + 0.5 - sdf.abs()).clamp(0.0, 1.0)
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

/// Blits one rasterized glyph at a fractional position.
///
/// `draw_text` truncates glyph positions to integer pixels, which is fine
/// for body text but shifts a 13px traffic-light glyph by up to a pixel
/// depending on where its centre falls. Splatting each bitmap pixel over
/// the four destination pixels it straddles keeps the ink centre where the
/// caller asked for it, at any size. Multiple `shifts` draw the same glyph
/// offset by fractions of a pixel; sequential blending thickens the stroke
/// (a faux-bold "filled" weight for the hover state) without moving its
/// centre or changing its nominal size.
#[allow(clippy::too_many_arguments)]
fn blit_glyph_subpixel(
    pixels: &mut [u8],
    stride: usize,
    metrics: &fontdue::Metrics,
    bitmap: &[u8],
    left: f32,
    top: f32,
    shifts: &[(f32, f32)],
    color: [f32; 4],
) {
    let color = premultiply(color, 1.0);
    if metrics.width == 0 || metrics.height == 0 || shifts.is_empty() {
        return;
    }
    // Accumulate remaining transparency over the glyph's destination
    // box, then blend once per pixel. Sequential blending of the same
    // colour telescopes: result = colour·(1 − ∏(1 − aᵢ)) +
    // dst·∏(1 − aᵢ), so the ×5 bold shifts cost one blend pass instead
    // of five (≤1 LSB rounding difference vs per-shift u8 blends).
    let min_dx = shifts.iter().map(|s| s.0).fold(f32::INFINITY, f32::min);
    let max_dx = shifts.iter().map(|s| s.0).fold(f32::NEG_INFINITY, f32::max);
    let min_dy = shifts.iter().map(|s| s.1).fold(f32::INFINITY, f32::min);
    let max_dy = shifts.iter().map(|s| s.1).fold(f32::NEG_INFINITY, f32::max);
    let origin_x = (left + min_dx).floor() as i32;
    let origin_y = (top + min_dy).floor() as i32;
    let grid_w =
        ((left + max_dx + metrics.width as f32).ceil() as i32 - origin_x + 2).max(0) as usize;
    let grid_h =
        ((top + max_dy + metrics.height as f32).ceil() as i32 - origin_y + 2).max(0) as usize;
    if grid_w == 0 || grid_h == 0 || grid_w > 4096 || grid_h > 4096 {
        return;
    }
    let mut remaining = vec![1.0f32; grid_w * grid_h];
    for &(dx, dy) in shifts {
        for gy in 0..metrics.height {
            for gx in 0..metrics.width {
                let coverage = f32::from(bitmap[gy * metrics.width + gx]) / 255.0;
                if coverage <= 0.0 {
                    continue;
                }
                let fx = left + dx + gx as f32;
                let fy = top + dy + gy as f32;
                let base_x = fx.floor();
                let base_y = fy.floor();
                let frac_x = fx - base_x;
                let frac_y = fy - base_y;
                for (sx, wx) in [(base_x, 1.0 - frac_x), (base_x + 1.0, frac_x)] {
                    if wx <= 0.0 {
                        continue;
                    }
                    for (sy, wy) in [(base_y, 1.0 - frac_y), (base_y + 1.0, frac_y)] {
                        if wy <= 0.0 {
                            continue;
                        }
                        let alpha = coverage * wx * wy;
                        if alpha <= 0.0 {
                            continue;
                        }
                        let lx = sx as i32 - origin_x;
                        let ly = sy as i32 - origin_y;
                        if lx < 0 || ly < 0 || lx as usize >= grid_w || ly as usize >= grid_h {
                            continue;
                        }
                        remaining[ly as usize * grid_w + lx as usize] *= 1.0 - alpha;
                    }
                }
            }
        }
    }
    for ly in 0..grid_h {
        for lx in 0..grid_w {
            let coverage = 1.0 - remaining[ly * grid_w + lx];
            if coverage <= 0.0 {
                continue;
            }
            let ix = origin_x + lx as i32;
            let iy = origin_y + ly as i32;
            if ix < 0 || iy < 0 {
                continue;
            }
            let Some(index) = pixel_index(pixels.len(), stride, ix, iy) else {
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
    let Some(glyph) = cached_symbol(filled, px, code) else {
        return;
    };
    let (metrics, bitmap) = (&glyph.metrics, &glyph.bitmap);
    let Some((min_x, max_x, min_y, max_y)) = glyph.ink else {
        return;
    };
    // Bitmap origin whose ink centre lands on (center_x, center_y); the
    // metrics bearings cancel out of both expressions.
    let left = center_x - (min_x + max_x) as f32 * 0.5;
    let top = center_y - (min_y + max_y) as f32 * 0.5;
    let w = (weight * 0.5).clamp(0.0, 0.625);
    let bold_shifts = [(0.0, 0.0), (w, 0.0), (-w, 0.0), (0.0, w), (0.0, -w)];
    let shifts: &[(f32, f32)] = if w > 0.001 {
        &bold_shifts
    } else {
        &[(0.0, 0.0)]
    };
    blit_glyph_subpixel(pixels, stride, metrics, bitmap, left, top, shifts, color);
}

#[allow(clippy::too_many_arguments)]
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
fn draw_traffic_symbol_weight(
    pixels: &mut [u8],
    stride: usize,
    cx: f32,
    cy: f32,
    px: f32,
    code: char,
    filled: bool,
    weight: f32,
    color: [f32; 4],
) {
    draw_centered_symbol_weight(pixels, stride, cx, cy, px, code, filled, weight, color);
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

fn relative_luminance(rgb: [f32; 3]) -> f32 {
    let linear = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
}

fn contrast_ratio(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (hi, lo) = {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        if la >= lb { (la, lb) } else { (lb, la) }
    };
    (hi + 0.05) / (lo + 0.05)
}

/// Hover weight easing: smooth ease-out cubic over 220ms. Monotonic
/// by construction — the previous elastic curve overshot past 1.0 and
/// oscillated around the target, which read as flicker on a 13px glyph
/// (weight, fill brightness and face all oscillated out of phase).
fn hover_ease(from: f32, to: f32, started: std::time::Instant, now: std::time::Instant) -> f32 {
    let t = now.duration_since(started).as_secs_f32() / 0.22;
    if t >= 1.0 {
        return to;
    }
    if t <= 0.0 {
        return from;
    }
    let e = 1.0 - (1.0 - t).powi(3);
    from + (to - from) * e
}

/// Glyph colour that reads on a traffic-light fill: mango's near-black or
/// near-white ink, whichever contrasts more with the fill as composited
/// over the bar background. Drawing the button's own `color` as the glyph
/// made it invisible whenever `color == background_color` (the defaults
/// and most migrated configs set them equal).
fn glyph_contrast_color(fill: [f32; 4], over: [f32; 4], alpha: f32) -> [f32; 4] {
    let effective = [
        fill[0].clamp(0.0, 1.0) * fill[3] + over[0].clamp(0.0, 1.0) * (1.0 - fill[3]),
        fill[1].clamp(0.0, 1.0) * fill[3] + over[1].clamp(0.0, 1.0) * (1.0 - fill[3]),
        fill[2].clamp(0.0, 1.0) * fill[3] + over[2].clamp(0.0, 1.0) * (1.0 - fill[3]),
    ];
    let dark = [0.08, 0.08, 0.08];
    let light = [0.96, 0.96, 0.96];
    let ink = if contrast_ratio(effective, dark) >= contrast_ratio(effective, light) {
        dark
    } else {
        light
    };
    [ink[0], ink[1], ink[2], alpha.clamp(0.0, 1.0)]
}

/// Moves a colour toward its luminance grey. `amount` 1 is fully grey.
fn desaturate(color: [f32; 4], amount: f32) -> [f32; 4] {
    let amount = amount.clamp(0.0, 1.0);
    let grey = 0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2];
    [
        color[0] + (grey - color[0]) * amount,
        color[1] + (grey - color[1]) * amount,
        color[2] + (grey - color[2]) * amount,
        color[3],
    ]
}

/// Moves a colour's RGB toward white by `amount` (hover brightening).
fn brighten(color: [f32; 4], amount: f32) -> [f32; 4] {
    let amount = amount.clamp(0.0, 1.0);
    [
        color[0] + (1.0 - color[0]) * amount,
        color[1] + (1.0 - color[1]) * amount,
        color[2] + (1.0 - color[2]) * amount,
        color[3],
    ]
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
    let mut width = 0.0;
    let mut glyphs = Vec::new();
    for ch in text.chars() {
        let (metrics, bitmap) = font.rasterize(ch, size);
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
    static CACHE: OnceLock<Mutex<HashMap<(usize, u32, String), Arc<TextLayout>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (Arc::as_ptr(font) as usize, size.to_bits(), text.to_owned());
    if let Some(hit) = cache.lock().unwrap().get(&key) {
        return hit.clone();
    }
    let entry = Arc::new(layout_text(font, text, size));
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

/// Bar-local title area for `Align::Center`.
///
/// The area is inset symmetrically by the larger of the two side reserves
/// (distance from each bar edge to the nearest side slot), so its centre
/// is the centre of the full bar even when the traffic lights and the
/// badge reserve different widths. When symmetric reserves would leave
/// under 35% of the bar, fall back to the available area between the
/// slots: exact centring is impossible there without overlapping them.
fn centered_title_area(bar_width: f32, left_limit: f32, right_limit: f32) -> (f32, f32) {
    let symmetric = left_limit.max(bar_width - right_limit);
    let width = (bar_width - symmetric * 2.0).max(0.0);
    if width >= bar_width * 0.35 {
        (symmetric, width)
    } else {
        (left_limit, (right_limit - left_limit).max(0.0))
    }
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
    title: String,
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
    /// Per-button hover weight transitions (from, to, started) for the
    /// elastic glyph-weight morph.
    hover_trans: [(f32, f32, std::time::Instant); 3],
    /// Hover progress baked into the current texture.
    hover_progress_cached: [f32; 3],
}

impl Bar {
    /// Creates an empty bar for one client.
    #[must_use]
    pub fn new() -> Self {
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
            hover_trans: [(0.0, 0.0, std::time::Instant::now()); 3],
            hover_progress_cached: [0.0; 3],
        }
    }

    /// Rebuilds the texture when its inputs changed.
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
        let width = width.clamp(1, 8192);
        // Advance elastic hover-weight transitions first so the cache
        // checks below see in-flight morphs.
        let now = std::time::Instant::now();
        for index in 0..3 {
            let target = if self.hover == Some(index) { 1.0 } else { 0.0 };
            let (from, to, started) = self.hover_trans[index];
            if to != target {
                let current = hover_ease(from, to, started, now);
                self.hover_trans[index] = (current, target, now);
            }
        }
        let hover_progress = [0, 1, 2].map(|index| {
            let (from, to, started) = self.hover_trans[index];
            hover_ease(from, to, started, now)
        });
        let hover_animating = (0..3).any(|index| {
            let (from, to, started) = self.hover_trans[index];
            from != to && now.duration_since(started) < std::time::Duration::from_millis(220)
        });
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
            if self.icon.is_some() { 1 } else { 0 },
        );
        if self.style_key == key
            && self.title == title
            && self.app_id == app_id
            && self.focused == focused
            && self.cached_hover == self.hover
            && self.style_revision == style_revision
            && !hover_animating
            && (0..3).all(|i| (hover_progress[i] - self.hover_progress_cached[i]).abs() < 0.004)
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

        let radii = [
            style.radius as f32,
            style.radius as f32,
            bottom as f32,
            bottom as f32,
        ];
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
                    // Attached: nothing below the bar paints at all.
                    if style.attached && by > self.height as f32 {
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
                fill_rounded(
                    &mut pixels,
                    stride,
                    (
                        x0 as i32,
                        shadow_pad + self.height - thickness,
                        x1.ceil() as i32,
                        shadow_pad + self.height,
                    ),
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
            .filter(|index| style.buttons[*index].enabled)
            .collect();
        let count = shown.len() as i32;
        let radius = style.traffic_radius.max(1) as f32;
        let box_width = if count == 0 {
            0
        } else {
            count * 2 * style.traffic_radius + (count - 1) * style.traffic_gap
        };
        let traffic_left = match style.slot_traffic {
            Align::Left => style.traffic_padding,
            Align::Center => (width - box_width) / 2,
            Align::Right => width - style.traffic_padding - box_width,
        };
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
            if style.glyph_always || progress > 0.001 {
                // On a filled circle the glyph must contrast with the
                // fill, not match it. Resting glyphs are the outlined
                // face at reduced alpha; hover switches to the filled
                // face, emboldened, at full alpha on a brightened fill.
                // (For close/remove/expand_content the bundled filled
                // and outlined statics have identical outlines, so the
                // emboldening is what makes hover read as "filled".)
                // Bare buttons keep the configured colour.
                let glyph_color = if button.background {
                    let mut alpha = 0.92 + 0.08 * clamped;
                    if unfocused_dimmed {
                        alpha *= 0.85;
                    }
                    glyph_contrast_color(fill, background, alpha)
                } else {
                    let mut glyph = ink;
                    glyph[3] *= 0.88 + 0.12 * clamped;
                    glyph
                };
                draw_traffic_symbol_weight(
                    &mut pixels,
                    stride,
                    cx,
                    cy,
                    (radius * 1.85).max(9.0),
                    traffic_glyph_code(*index),
                    false,
                    clamped,
                    glyph_color,
                );
            }
            let hit = Rectangle::<i32, Logical>::new(
                Point::from((
                    (cx - radius) as i32 - style.traffic_gap / 2 - shadow_pad,
                    (cy - radius) as i32 - shadow_pad,
                )),
                (
                    (radius * 2.0) as i32 + style.traffic_gap,
                    (radius * 2.0) as i32,
                )
                    .into(),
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
                // Resolved app icon: bilinear-sampled into the icon
                // box (fit-inside, centered) under the rounded clip.
                // Large sources are filtered down to about twice the
                // slot first (see appicon::downscale_for_slot):
                // sampling a 256px raster at ~26px skips texels and
                // the artwork's own edges come out jagged. The bar
                // raster is cached, so this runs once per style.
                // Prefilter to exactly the slot size: the blit then
                // samples ~1:1 (no spaced bilinear taps aliasing the
                // glyph edges), and the triangle kernel is the AA.
                let slot = icon_size.max(1) as u32;
                let filtered = if icon_arc.w > slot || icon_arc.h > slot {
                    crate::appicon::downscale_for_slot(icon_arc, slot)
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
                // Monochrome basis from a ring just inside the
                // icon, decided once: mostly-transparent ring =
                // symbolic (alpha is the glyph); otherwise
                // full-bleed art, whose glyph is whatever differs
                // from the tile background color sampled on the
                // ring. (Exact-edge samples miss rounded tiles,
                // whose corners and margins are transparent.)
                // Classify from the full-resolution source icon, not the
                // prefiltered slot image: downscaling to ~18px leaves ring
                // edge texels semi-transparent (<200), which misclassified
                // every rounded-tile app icon as symbolic and drew it as a
                // solid accent fill.
                let (bg_rgb, symbolic) = {
                    let px = |x: usize, y: usize| -> [f32; 4] {
                        let i = (y * icon_arc.w as usize + x) * 4;
                        [
                            icon_arc.rgba[i] as f32,
                            icon_arc.rgba[i + 1] as f32,
                            icon_arc.rgba[i + 2] as f32,
                            icon_arc.rgba[i + 3] as f32,
                        ]
                    };
                    let iw = icon_arc.w as usize;
                    let ih = icon_arc.h as usize;
                    let inset = (iw.min(ih) / 10).max(1);
                    let ring = [
                        px(inset, inset),
                        px(iw / 2, inset),
                        px(iw - 1 - inset, inset),
                        px(inset, ih / 2),
                        px(iw - 1 - inset, ih / 2),
                        px(inset, ih - 1 - inset),
                        px(iw / 2, ih - 1 - inset),
                        px(iw - 1 - inset, ih - 1 - inset),
                    ];
                    let opaque: Vec<[f32; 4]> =
                        ring.iter().filter(|p| p[3] > 200.0).copied().collect();
                    let bg = if opaque.is_empty() {
                        [0, 1, 2].map(|c| ring.iter().map(|p| p[c]).sum::<f32>() / 8.0)
                    } else {
                        [0, 1, 2].map(|c| {
                            opaque.iter().map(|p| p[c]).sum::<f32>() / opaque.len() as f32
                        })
                    };
                    (bg, opaque.len() <= 2)
                };
                let bg_luma = (0.299 * bg_rgb[0] + 0.587 * bg_rgb[1] + 0.114 * bg_rgb[2]) / 255.0;
                for py in 0..icon_size {
                    for px in 0..icon_size {
                        let sdf = rounded_sdf(
                            px as f32 + 0.5,
                            py as f32 + 0.5,
                            dst,
                            dst,
                            radii,
                        );
                        let cov = fill_coverage(sdf);
                        if cov <= 0.0 {
                            continue;
                        }
                        let fx = ((px as f32 + 0.5 - off_x) / fit - 0.5)
                            .clamp(0.0, iw - 1.0);
                        let fy = ((py as f32 + 0.5 - off_y) / fit - 0.5)
                            .clamp(0.0, ih - 1.0);
                        let src = sample(fx, fy);
                        let fa = (src[3] / 255.0) * cov;
                        if fa <= 0.0 {
                            continue;
                        }
                        if let Some(index) = pixel_index(
                            pixels.len(),
                            stride,
                            shadow_pad + icon_x + px,
                            icon_y + py,
                        ) {
                            // Monochrome: symbolic icons (transparent
                            // background) use their alpha as the mask;
                            // full-bleed art uses luminance so the logo
                            // survives. The result is then tinted with
                            // the accent. With the option off the
                            // artwork keeps its colours.
                            let mut accent = style.buttons[MAXIMIZE].color;
                            if accent[0] + accent[1] + accent[2] < 0.08 {
                                accent = style.foreground;
                            }
                            let blend_alpha = if style.icon_monochrome {
                                let mask = if symbolic {
                                    1.0
                                } else {
                                    let luma = (0.299 * src[0]
                                        + 0.587 * src[1]
                                        + 0.114 * src[2])
                                        / 255.0;
                                    if bg_luma > 0.5 {
                                        // Light tile: tint the tile itself
                                        // and let darker logo shapes shade
                                        // through, matching the dock's
                                        // grayscale-then-accent pass.
                                        (luma / bg_luma.max(0.001))
                                            .clamp(0.0, 1.0)
                                            .powi(2)
                                    } else {
                                        // Dark tile: drop the backdrop and
                                        // keep contrasting ink as the accent
                                        // silhouette; threshold kills tile
                                        // gradients so no dark/outlined box
                                        // shows around the glyph.
                                        let d = (((src[0] - bg_rgb[0]).powi(2)
                                            + (src[1] - bg_rgb[1]).powi(2)
                                            + (src[2] - bg_rgb[2]).powi(2))
                                            / 3.0)
                                            .sqrt()
                                            / 255.0;
                                        let n = (d * 1.8).clamp(0.0, 1.0);
                                        let t = ((n - 0.15) / 0.6).clamp(0.0, 1.0);
                                        t * t * (3.0 - 2.0 * t)
                                    }
                                };
                                let alpha = fa * mask;
                                for c in 0..3 {
                                    let contribution = accent[c] * 255.0 * alpha;
                                    let dst_v = pixels[index + c] as f32;
                                    pixels[index + c] = (contribution
                                        + dst_v * (1.0 - alpha))
                                        .round()
                                        .clamp(0.0, 255.0) as u8;
                                }
                                alpha
                            } else {
                                for c in 0..3 {
                                    let contribution = src[c] * fa;
                                    let dst_v = pixels[index + c] as f32;
                                    pixels[index + c] = (contribution
                                        + dst_v * (1.0 - fa))
                                        .round()
                                        .clamp(0.0, 255.0) as u8;
                                }
                                fa
                            };
                            let dst_a = pixels[index + 3] as f32;
                            pixels[index + 3] = (blend_alpha * 255.0
                                + dst_a * (1.0 - blend_alpha))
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
        let traffic_w = if count == 0 {
            0
        } else {
            box_width + style.traffic_gap
        };
        let mut left_limit = style.padding_x as f32;
        let mut right_limit = (width - style.padding_x) as f32;
        if style.slot_traffic == Align::Left {
            left_limit = left_limit.max((traffic_left + traffic_w) as f32);
        }
        if style.slot_traffic == Align::Right {
            right_limit = right_limit.min(traffic_left as f32 - style.traffic_gap as f32);
        }
        if let Some(icon_x) = icon_x {
            if style.slot_icon == Align::Left {
                left_limit = left_limit.max((icon_x + icon_size + style.traffic_gap) as f32);
            }
            if style.slot_icon == Align::Right {
                right_limit = right_limit.min((icon_x - style.traffic_gap) as f32);
            }
        }
        right_limit = right_limit.max(left_limit);
        let (title_x, title_width) = match style.slot_title {
            Align::Left => (left_limit, right_limit - left_limit),
            Align::Right => {
                let width = right_limit - left_limit;
                (left_limit, width)
            }
            Align::Center => centered_title_area(width as f32, left_limit, right_limit),
        };
        if title_width > 0.0 {
            if let Some(font) = load_font(&style.font, style.font_weight) {
                let layout = cached_layout(&font, &self.title, style.font_size);
                let x = title_draw_x(style.slot_title, title_x, title_width, &layout, shadow_pad);
                let mut color = if focused {
                    style.foreground
                } else {
                    style.foreground_unfocused
                };
                color[3] *= dim;
                draw_text(
                    &mut pixels,
                    stride,
                    &layout,
                    x,
                    shadow_pad as f32 + self.height as f32 * 0.5 + style.font_size * 0.35,
                    (
                        title_x + shadow_pad as f32,
                        title_x + title_width + shadow_pad as f32,
                    ),
                    color,
                );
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
        self.stale_frames = 0;
        let mut context = self.buffer.render();
        context.resize(size);
        let _ = context.draw(|memory| {
            memory.copy_from_slice(&pixels);
            Ok::<_, std::convert::Infallible>(vec![Rectangle::from_size(size)])
        });
    }

    /// Whether any traffic-light hover weight transition is running.
    #[must_use]
    pub fn hover_animating(&self) -> bool {
        if self.hover_trans.iter().all(|(from, to, _)| from == to) {
            return false;
        }
        let now = std::time::Instant::now();
        self.hover_trans.iter().any(|(from, to, started)| {
            from != to && now.duration_since(*started) < std::time::Duration::from_millis(220)
        })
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
        let (area_x, area_width) = centered_title_area(800.0, 80.0, 758.0);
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
        assert_eq!(centered_title_area(200.0, 80.0, 158.0), (80.0, 78.0));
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
        for index in [CLOSE, MINIMIZE, MAXIMIZE] {
            let rest = render_traffic_glyph(index, false, false, 32.0, 32.0);
            let (_, _, rw, rh, rcount) = glyph_ink(&rest, 64 * 4, 64, 64);
            let hover = render_traffic_glyph(index, true, true, 32.0, 32.0);
            let (_, _, hw, hh, hcount) = glyph_ink(&hover, 64 * 4, 64, 64);
            assert!(
                hcount > rcount,
                "button {index}: hover ink {hcount} <= rest {rcount}"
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
    fn monochrome_icon_does_not_promote_transparent_tile_to_dark_alpha() {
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
        let bg = px(35, 4);
        assert_eq!(tile, bg, "dark tile backdrop must stay transparent");
        assert!(tile[3] < 200, "tile alpha leaked: {tile:?}");
        let glyph = px(8, 8);
        assert_eq!(glyph[3], 255, "accent glyph must be opaque: {glyph:?}");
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
        assert!(
            logo[3] > 5 && logo[3] < tile[3],
            "logo shading should stay visible: {logo:?}"
        );
        assert!(
            logo[0] < tile[0] && logo[1] < tile[1] && logo[2] < tile[2],
            "logo should read darker than the tile: {logo:?} vs {tile:?}"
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
        // Settle the elastic transition, then re-raster at full weight.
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
            draw_traffic_symbol_weight(
                &mut pixels,
                stride,
                32.0,
                32.0,
                12.95,
                traffic_glyph_code(CLOSE),
                false,
                1.0,
                [0.08, 0.08, 0.08, 1.0],
            );
        }
        eprintln!(
            "traffic glyph (bold x5) avg: {:.4} ms",
            start.elapsed().as_secs_f64() * 1000.0 / n as f64
        );
    }
}
