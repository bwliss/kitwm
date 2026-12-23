//! Shared Material 3 Expressive drawing for compositor-owned surfaces.
//!
//! Kit's configuration card and emergency lock prompt are not client windows;
//! they are painted directly into shared-memory textures. This module keeps the
//! palette, the cookie contour used by Material 3 Expressive accents, and the
//! small icon primitives in one place so the two surfaces stay coherent.

use fontdue::Font;

use crate::titlebar::{blend, pixel_index, premultiply};

/// Material 3 dark surface roles used by the built-in cards.
pub const SURFACE: [f32; 3] = [0.114, 0.106, 0.125];
/// Slightly raised surface container.
pub const SURFACE_CONTAINER: [f32; 3] = [0.16, 0.15, 0.18];
/// Highest surface container, used for text fields.
pub const SURFACE_CONTAINER_HIGH: [f32; 3] = [0.21, 0.20, 0.24];
/// Primary content colour.
pub const ON_SURFACE: [f32; 3] = [0.91, 0.89, 0.93];
/// Secondary content colour.
pub const ON_SURFACE_VARIANT: [f32; 3] = [0.79, 0.77, 0.83];
/// Outlines and separators.
pub const OUTLINE: [f32; 3] = [0.58, 0.56, 0.62];
/// Primary accent.
pub const PRIMARY: [f32; 3] = [0.82, 0.74, 1.0];
/// Primary container.
pub const PRIMARY_CONTAINER: [f32; 3] = [0.31, 0.22, 0.55];
/// Content on the primary container.
pub const ON_PRIMARY_CONTAINER: [f32; 3] = [0.94, 0.89, 1.0];
/// Error accent.
pub const ERROR: [f32; 3] = [1.0, 0.70, 0.67];
/// Error container.
pub const ERROR_CONTAINER: [f32; 3] = [0.42, 0.06, 0.08];
/// Content on the error container.
pub const ON_ERROR_CONTAINER: [f32; 3] = [1.0, 0.87, 0.84];

/// The configurable Material 3 role palette used by compositor-owned cards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Window/card surface.
    pub surface: [f32; 3],
    /// Raised card surface.
    pub surface_container: [f32; 3],
    /// Text-field surface.
    pub surface_container_high: [f32; 3],
    /// Primary text and icons.
    pub on_surface: [f32; 3],
    /// Supporting text.
    pub on_surface_variant: [f32; 3],
    /// Outlines.
    pub outline: [f32; 3],
    /// Primary accent.
    pub primary: [f32; 3],
    /// Primary container.
    pub primary_container: [f32; 3],
    /// Content on the primary container.
    pub on_primary_container: [f32; 3],
    /// Error accent.
    pub error: [f32; 3],
    /// Error container.
    pub error_container: [f32; 3],
    /// Content on the error container.
    pub on_error_container: [f32; 3],
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            surface: SURFACE,
            surface_container: SURFACE_CONTAINER,
            surface_container_high: SURFACE_CONTAINER_HIGH,
            on_surface: ON_SURFACE,
            on_surface_variant: ON_SURFACE_VARIANT,
            outline: OUTLINE,
            primary: PRIMARY,
            primary_container: PRIMARY_CONTAINER,
            on_primary_container: ON_PRIMARY_CONTAINER,
            error: ERROR,
            error_container: ERROR_CONTAINER,
            on_error_container: ON_ERROR_CONTAINER,
        }
    }
}

impl Palette {
    /// Builds a palette from the live configuration.
    #[must_use]
    pub fn from_settings(ui: &crate::settings::Ui) -> Self {
        Self {
            surface: ui.surface,
            surface_container: ui.surface_container,
            surface_container_high: ui.surface_container_high,
            on_surface: ui.on_surface,
            on_surface_variant: ui.on_surface_variant,
            outline: ui.outline,
            primary: ui.primary,
            primary_container: ui.primary_container,
            on_primary_container: ui.on_primary_container,
            error: ui.error,
            error_container: ui.error_container,
            on_error_container: ui.on_error_container,
        }
    }
}

/// Number of shallow lobes on the Material 3 Expressive cookie.
const COOKIE_LOBES: f32 = 12.0;
/// Peak-to-peak radial variation as a fraction of the badge size.
const COOKIE_AMPLITUDE: f32 = 0.025;

/// Returns the cookie contour in pixels, relative to its centre.
#[must_use]
pub fn cookie_points(size: f32, rotation: f32) -> Vec<(f32, f32)> {
    let samples = 120;
    let mut points = Vec::with_capacity(samples);
    for index in 0..samples {
        let theta = index as f32 / samples as f32 * std::f32::consts::TAU;
        let angle = theta - std::f32::consts::FRAC_PI_2 + rotation;
        let radius = size * (0.435 + COOKIE_AMPLITUDE * (COOKIE_LOBES * theta).cos());
        points.push((angle.cos() * radius, angle.sin() * radius));
    }
    points
}

fn point_in_polygon(x: f32, y: f32, points: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut previous = points.len() - 1;
    for current in 0..points.len() {
        let (xi, yi) = points[current];
        let (xj, yj) = points[previous];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        previous = current;
    }
    inside
}

fn distance_to_polygon(x: f32, y: f32, points: &[(f32, f32)]) -> f32 {
    let mut best = f32::MAX;
    let mut previous = points.len() - 1;
    for current in 0..points.len() {
        let (ax, ay) = points[previous];
        let (bx, by) = points[current];
        let (dx, dy) = (bx - ax, by - ay);
        let length_squared = dx * dx + dy * dy;
        let t = if length_squared > 0.0 {
            (((x - ax) * dx + (y - ay) * dy) / length_squared).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (px, py) = (ax + t * dx, ay + t * dy);
        best = best.min(((x - px).powi(2) + (y - py).powi(2)).sqrt());
        previous = current;
    }
    best
}

/// Password-bead shape kinds (polar/sampled M3 shapes for CPU paint).
pub const SHAPE_COOKIE4: u8 = 0;
pub const SHAPE_COOKIE9: u8 = 1;
pub const SHAPE_COOKIE12: u8 = 2;
pub const SHAPE_SUNNY: u8 = 3;
pub const SHAPE_SOFT_BURST: u8 = 4;
pub const SHAPE_PENTAGON: u8 = 5;
pub const SHAPE_DIAMOND: u8 = 6;
pub const SHAPE_OVAL: u8 = 7;
/// The bead deck dealt to typed password characters.
#[allow(dead_code)] // Preset order used by the optional bead-deck UI.
pub const BEAD_DECK: [u8; 8] = [
    SHAPE_COOKIE9,
    SHAPE_SOFT_BURST,
    SHAPE_PENTAGON,
    SHAPE_SUNNY,
    SHAPE_COOKIE4,
    SHAPE_DIAMOND,
    SHAPE_OVAL,
    SHAPE_COOKIE12,
];

fn polygon_radius(relative: f32, sides: f32, theta: f32) -> f32 {
    let seg = std::f32::consts::TAU / sides;
    let local = theta.rem_euclid(seg) - seg * 0.5;
    relative * (std::f32::consts::FRAC_PI_2 / sides).cos() / local.cos().max(0.2)
}

/// Polar contour for a bead shape kind, morphed toward a circle by
/// `melt` (0 = dealt shape, 1 = circle). Points are size-relative.
#[must_use]
pub fn shape_points(kind: u8, size: f32, rotation: f32, melt: f32) -> Vec<(f32, f32)> {
    let samples = 64;
    let mut points = Vec::with_capacity(samples);
    for index in 0..samples {
        let theta = index as f32 / samples as f32 * std::f32::consts::TAU;
        let rel = match kind {
            SHAPE_COOKIE4 => 0.435 + 0.045 * (4.0 * theta).cos(),
            SHAPE_COOKIE9 => 0.435 + 0.030 * (9.0 * theta).cos(),
            SHAPE_COOKIE12 => 0.435 + COOKIE_AMPLITUDE * (COOKIE_LOBES * theta).cos(),
            SHAPE_SUNNY => 0.43 + 0.070 * (8.0 * theta).cos(),
            SHAPE_SOFT_BURST => 0.43 + 0.110 * (12.0 * theta).cos(),
            SHAPE_PENTAGON => polygon_radius(0.44, 5.0, theta),
            SHAPE_DIAMOND => polygon_radius(0.44, 4.0, theta),
            SHAPE_OVAL => {
                let (a, b) = (0.47f32, 0.33f32);
                (a * b) / ((b * theta.cos()).powi(2) + (a * theta.sin()).powi(2)).sqrt()
            }
            _ => 0.44,
        };
        let radius = size * (rel + (0.44 - rel) * melt.clamp(0.0, 1.0));
        let angle = theta - std::f32::consts::FRAC_PI_2 + rotation;
        points.push((angle.cos() * radius, angle.sin() * radius));
    }
    points
}

/// Fills a polygon (centre-relative points) with distance-based
/// anti-aliased coverage.
pub fn fill_polygon(
    pixels: &mut [u8],
    stride: usize,
    center_x: f32,
    center_y: f32,
    points: &[(f32, f32)],
    half: f32,
    color: [f32; 4],
) {
    let x0 = (center_x - half).floor() as i32;
    let y0 = (center_y - half).floor() as i32;
    let x1 = (center_x + half).ceil() as i32;
    let y1 = (center_y + half).ceil() as i32;
    for y in y0..y1 {
        for x in x0..x1 {
            let local_x = x as f32 + 0.5 - center_x;
            let local_y = y as f32 + 0.5 - center_y;
            if local_x.abs() > half || local_y.abs() > half {
                continue;
            }
            let inside = point_in_polygon(local_x, local_y, &points);
            let distance = distance_to_polygon(local_x, local_y, &points);
            let coverage = (0.5 + if inside { distance } else { -distance }).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                continue;
            }
            if let Some(index) = pixel_index(pixels.len(), stride, x, y) {
                blend(&mut pixels[index..index + 4], premultiply(color, coverage));
            }
        }
    }
}

/// Fills a Material 3 Expressive cookie centered in a square.
pub fn fill_cookie(
    pixels: &mut [u8],
    stride: usize,
    center_x: f32,
    center_y: f32,
    size: f32,
    rotation: f32,
    color: [f32; 4],
) {
    let points = cookie_points(size, rotation);
    fill_polygon(
        pixels, stride, center_x, center_y, &points, size * 0.48 + 2.0, color,
    );
}

/// Fills one password-bead shape, morphed toward a circle by `melt`.
pub fn fill_shape(
    pixels: &mut [u8],
    stride: usize,
    center_x: f32,
    center_y: f32,
    size: f32,
    rotation: f32,
    kind: u8,
    melt: f32,
    color: [f32; 4],
) {
    let points = shape_points(kind, size, rotation, melt);
    fill_polygon(
        pixels, stride, center_x, center_y, &points, size * 0.55 + 2.0, color,
    );
}

/// Draws a Material Symbols Rounded glyph centered in a square.
pub fn draw_symbol(
    pixels: &mut [u8],
    stride: usize,
    center_x: f32,
    center_y: f32,
    px: f32,
    code: char,
    filled: bool,
    color: [f32; 4],
) {
    crate::titlebar::draw_centered_symbol(
        pixels, stride, center_x, center_y, px, code, filled, color,
    );
}

/// Draws the configuration error icon from the Material Symbols face.
pub fn draw_error_glyph(
    pixels: &mut [u8],
    stride: usize,
    center_x: f32,
    center_y: f32,
    _font: Option<&Font>,
    color: [f32; 4],
) {
    draw_symbol(
        pixels, stride, center_x, center_y, 34.0, '\u{e000}', true, color,
    );
}

/// Draws a filled lock, switching to `lock_open` while authentication runs.
pub fn draw_lock_glyph(
    pixels: &mut [u8],
    stride: usize,
    center_x: f32,
    center_y: f32,
    size: f32,
    checking: bool,
    color: [f32; 4],
) {
    draw_symbol(
        pixels,
        stride,
        center_x,
        center_y,
        size * 0.62,
        if checking { '\u{e898}' } else { '\u{e88d}' },
        true,
        color,
    );
}

/// Places a cookie badge and returns its centre and size.
#[must_use]
pub fn badge_center(left: f32, top: f32, size: f32) -> (f32, f32) {
    (left + size * 0.5, top + size * 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_contour_has_the_reference_lobe_depth() {
        let points = cookie_points(100.0, 0.0);
        assert_eq!(points.len(), 120);
        let mut min = f32::MAX;
        let mut max = 0.0_f32;
        for (x, y) in points {
            let radius = (x * x + y * y).sqrt();
            min = min.min(radius);
            max = max.max(radius);
        }
        // Reference: 41.0 / 100 radius with 2.5 amplitude.
        assert!((max - min - 5.0).abs() < 1.0, "{min}..{max}");
    }

    #[test]
    fn cookie_fill_covers_the_centre_and_leaves_corners_clear() {
        let width = 96;
        let height = 96;
        let stride = width * 4;
        let mut pixels = vec![0u8; stride * height];
        fill_cookie(
            &mut pixels,
            stride,
            48.0,
            48.0,
            88.0,
            0.0,
            [1.0, 0.0, 0.0, 1.0],
        );
        let centre = (48 * stride + 48 * 4) as usize;
        assert_eq!(pixels[centre + 3], 255);
        let corner = (1 * stride + 1 * 4) as usize;
        assert_eq!(pixels[corner + 3], 0);
    }
}
