//! Window borders, shadows and rounded-corner masks.
//!
//! Borders and shadows are cached shared-memory textures. A window only
//! rebuilds them when its geometry or effective decoration changes, so moving
//! and animating windows stays cheap. The rounded mask is generated with the
//! same signed-distance math as the GPU shaders and is used by tests and by the
//! content clip.

use copland::ShadowMask;
use copland::style::{CornerRadius, ShadowStyle};

use crate::titlebar::{rounded_offset_row_span, span_pixel_window};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::utils::{Buffer, Logical, Point, Rectangle, Size, Transform};

use crate::settings::{Settings, WindowStyle};
use crate::view::ClientEntry;

/// A cached decoration texture positioned relative to the window content.
#[derive(Clone, Debug)]
pub struct Decoration {
    /// Shared-memory texture.
    pub buffer: MemoryRenderBuffer,
    /// Texture size in pixels.
    pub size: Size<i32, Buffer>,
    /// Offset from the content rectangle's top-left.
    pub offset: Point<i32, smithay::utils::Logical>,
    /// Content size the texture was built for. Draw sites stretch the
    /// cached texture by the content-size delta while a rebuild is
    /// deferred (interactive resize), keeping it attached to the window.
    pub built_content: Size<i32, smithay::utils::Logical>,
}

/// Effective decoration values after base, maximized and event overrides.
#[derive(Clone, Debug, PartialEq)]
pub struct Effective {
    /// Corner radius in pixels.
    pub radius: i32,
    /// Whether a border is drawn.
    pub border_enabled: bool,
    /// Border width in pixels.
    pub border_width: i32,
    /// Focused border colour and opacity.
    pub border_color: [f32; 3],
    /// Focused border opacity.
    pub border_opacity: f32,
    /// Unfocused border colour and opacity.
    pub border_color_unfocused: [f32; 3],
    /// Unfocused border opacity.
    pub border_opacity_unfocused: f32,
    /// Focused border gradient stops.
    pub border_gradient: Vec<[f32; 3]>,
    /// Unfocused border gradient stops.
    pub border_gradient_unfocused: Vec<[f32; 3]>,
    /// Gradient angle in degrees.
    pub border_angle: f32,
    /// Whether the border surrounds the titlebar too.
    pub border_include_titlebar: bool,
    /// Whether a shadow is drawn.
    pub shadow_enabled: bool,
    /// Shadow blur in pixels.
    pub shadow_blur: f32,
    /// Shadow horizontal offset.
    pub shadow_offset_x: f32,
    /// Shadow vertical offset.
    pub shadow_offset_y: f32,
    /// Shadow colour.
    pub shadow_color: [f32; 3],
    /// Shadow opacity.
    pub shadow_opacity: f32,
    /// Window opacity multiplier.
    pub opacity: f32,
    /// Game mode resolved from style layers or the runtime toggle.
    pub game_mode: bool,
}

impl Effective {
    fn key(&self, width: i32, height: i32, focused: bool, resolved: &WindowStyle) -> u64 {
        // FNV-1a over the values that affect the generated pixels.
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut byte = |value: u8| {
            hash ^= u64::from(value);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        };
        for value in [
            width.to_le_bytes(),
            height.to_le_bytes(),
            self.radius.to_le_bytes(),
            self.border_width.to_le_bytes(),
        ]
        .into_iter()
        .flatten()
        {
            byte(value);
        }
        for value in self
            .border_color
            .into_iter()
            .chain(self.border_color_unfocused)
            .chain(self.shadow_color)
            .chain(self.border_gradient.iter().flatten().copied())
            .chain(self.border_gradient_unfocused.iter().flatten().copied())
        {
            for part in value.to_bits().to_le_bytes() {
                byte(part);
            }
        }
        for value in [
            self.border_opacity,
            self.border_opacity_unfocused,
            self.border_angle,
            self.shadow_blur,
            self.shadow_offset_x,
            self.shadow_offset_y,
            self.shadow_opacity,
            self.opacity,
        ] {
            for part in value.to_bits().to_le_bytes() {
                byte(part);
            }
        }
        for flag in [
            focused,
            self.border_enabled,
            self.shadow_enabled,
            self.border_include_titlebar,
            resolved.titlebar.is_some(),
        ] {
            byte(u8::from(flag));
        }
        hash
    }
}

/// Resolves the decoration values for one client.
#[must_use]
pub fn effective(settings: &Settings, client: &ClientEntry, _focused: bool) -> Effective {
    let appearance = &settings.appearance;
    let mut resolved = client.style.clone();
    if client.maximized {
        resolved.merge_style(&client.maximized_style);
    }
    if client.fullscreen {
        resolved.merge_style(&client.fullscreen_style);
    }
    resolved.merge_style(&client.hover_style);
    resolved.merge_style(&client.transient_style);

    let maximized = client.maximized;
    let mut effective = Effective {
        radius: appearance.border_radius,
        border_enabled: appearance.border_enabled,
        border_width: appearance.border_width,
        border_color: appearance.border_color,
        border_opacity: appearance.border_opacity,
        border_color_unfocused: appearance.border_color_unfocused,
        border_opacity_unfocused: appearance.border_opacity_unfocused,
        border_gradient: appearance.border_gradient.clone(),
        border_gradient_unfocused: appearance.border_gradient_unfocused.clone(),
        border_angle: appearance.border_angle,
        border_include_titlebar: appearance.border_include_titlebar,
        shadow_enabled: appearance.shadow.enabled,
        shadow_blur: appearance.shadow.blur,
        shadow_offset_x: appearance.shadow.offset_x,
        shadow_offset_y: appearance.shadow.offset_y,
        shadow_color: appearance.shadow.color,
        shadow_opacity: appearance.shadow.opacity,
        opacity: 1.0,
        game_mode: false,
    };
    {
        let (_, app_id) = crate::state::window_title(&client.window);
        if let Some(v) = appearance.window_opacity.get(&app_id) {
            effective.opacity = effective.opacity.min(v.clamp(0.0, 1.0));
        }
    }

    if maximized {
        if appearance.maximized.radius_enabled {
            effective.radius = appearance.maximized.radius;
        }
        if appearance.maximized.border_enabled {
            effective.border_width = appearance.maximized.border_width;
            effective.border_color = appearance.maximized.border_color;
            effective.border_opacity = appearance.maximized.border_opacity;
            effective.border_color_unfocused = appearance.maximized.border_color_unfocused;
            effective.border_opacity_unfocused = appearance.maximized.border_opacity_unfocused;
            effective.border_gradient = appearance.maximized.border_gradient.clone();
            effective.border_gradient_unfocused =
                appearance.maximized.border_gradient_unfocused.clone();
            effective.border_angle = appearance.maximized.border_angle;
            effective.border_include_titlebar = appearance.maximized.border_include_titlebar;
        }
        if appearance.maximized.shadow_enabled {
            effective.shadow_enabled = true;
            effective.shadow_blur = appearance.maximized.shadow_blur;
            effective.shadow_offset_x = appearance.maximized.shadow_offset_x;
            effective.shadow_offset_y = appearance.maximized.shadow_offset_y;
            effective.shadow_color = appearance.maximized.shadow_color;
            effective.shadow_opacity = appearance.maximized.shadow_opacity;
        }
    }

    if let Some(radius) = resolved.border_radius {
        effective.radius = radius;
    }
    if let Some(enabled) = resolved.border_enabled {
        effective.border_enabled = enabled;
    }
    if let Some(width) = resolved.border_width {
        effective.border_width = width;
    }
    if let Some(color) = resolved.border_color {
        effective.border_color = color;
    }
    if let Some(opacity) = resolved.border_opacity {
        effective.border_opacity = opacity;
    }
    if let Some(gradient) = &resolved.border_gradient {
        effective.border_gradient.clone_from(gradient);
    }
    if let Some(gradient) = &resolved.border_gradient_unfocused {
        effective.border_gradient_unfocused.clone_from(gradient);
    }
    if let Some(angle) = resolved.border_angle {
        effective.border_angle = angle;
    }
    if let Some(include) = resolved.border_include_titlebar {
        effective.border_include_titlebar = include;
    }
    if let Some(enabled) = resolved.shadow_enabled {
        effective.shadow_enabled = enabled;
    }
    if let Some(blur) = resolved.shadow_blur {
        effective.shadow_blur = blur;
    }
    if let Some(offset) = resolved.shadow_offset_x {
        effective.shadow_offset_x = offset;
    }
    if let Some(offset) = resolved.shadow_offset_y {
        effective.shadow_offset_y = offset;
    }
    if let Some(color) = resolved.shadow_color {
        effective.shadow_color = color;
    }
    if let Some(opacity) = resolved.shadow_opacity {
        effective.shadow_opacity = opacity;
    }
    if let Some(opacity) = resolved.opacity {
        effective.opacity = opacity;
    }
    let game_mode = client.game_mode || resolved.game_mode.unwrap_or(false);
    effective.game_mode = game_mode;
    if game_mode {
        // Game mode strips all eyecandy for this window only.
        effective.radius = 0;
        effective.border_enabled = false;
        effective.shadow_enabled = false;
    }
    if client.fullscreen || client.fake_fullscreen {
        // Fullscreen is edge-to-edge: no border, shadow or corner cut-out.
        effective.radius = 0;
        effective.border_enabled = false;
        effective.shadow_enabled = false;
    }
    effective
}

/// Game-mode resolution shared rule: the last layer that sets the
/// flag wins, and the runtime toggle ORs on top of it (matching
/// `effective`, which ORs `client.game_mode` with the merged style).
/// The previous `effective_light` let an explicit `Some(false)` in
/// any layer clear the runtime toggle, so the content clip could
/// keep a corner radius while `effective` stripped border/shadow
/// (or vice versa) for the same window.
fn resolve_game_mode(runtime: bool, layers: &[Option<bool>]) -> bool {
    let resolved = layers.iter().rev().find_map(|g| *g).unwrap_or(false);
    runtime || resolved
}

/// Lightweight (radius, opacity, game_mode) resolution for per-frame
/// draw paths: same merge order as `effective`, no style/gradient clones.
pub fn effective_light(settings: &Settings, client: &ClientEntry) -> (i32, f32, bool) {
    let appearance = &settings.appearance;
    let mut radius = appearance.border_radius;
    if client.maximized && appearance.maximized.radius_enabled {
        radius = appearance.maximized.radius;
    }
    let mut opacity = 1.0f32;
    let mut layers: Vec<&WindowStyle> = vec![&client.style];
    if client.maximized {
        layers.push(&client.maximized_style);
    }
    if client.fullscreen {
        layers.push(&client.fullscreen_style);
    }
    layers.push(&client.hover_style);
    layers.push(&client.transient_style);
    let game_layers: Vec<Option<bool>> = layers.iter().map(|l| l.game_mode).collect();
    for layer in layers {
        if let Some(r) = layer.border_radius {
            radius = r;
        }
        if let Some(o) = layer.opacity {
            opacity = o;
        }
    }
    {
        let (_, app_id) = crate::state::window_title(&client.window);
        if let Some(v) = settings.appearance.window_opacity.get(&app_id) {
            opacity = opacity.min(v.clamp(0.0, 1.0));
        }
    }
    let game_mode = resolve_game_mode(client.game_mode, &game_layers);
    if game_mode || client.fullscreen || client.fake_fullscreen {
        radius = 0;
    }
    (radius, opacity, game_mode)
}

fn premultiplied(color: [f32; 3], alpha: f32) -> [u8; 4] {
    let alpha = alpha.clamp(0.0, 1.0);
    [
        (color[0].clamp(0.0, 1.0) * alpha * 255.0).round() as u8,
        (color[1].clamp(0.0, 1.0) * alpha * 255.0).round() as u8,
        (color[2].clamp(0.0, 1.0) * alpha * 255.0).round() as u8,
        (alpha * 255.0).round() as u8,
    ]
}

/// Border soft-edge filter, identical to copland's `Mask::border`:
/// smoothstep over a 1.5px ramp around the signed distance.
#[inline(always)]
fn border_soft(distance: f32) -> f32 {
    let t = (0.5 - distance / 1.5).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Rounded-rect SDF with per-corner radii `[tl, tr, br, bl]`, fitted by
/// the caller. The sqrt is only needed in the corner squares; elsewhere
/// the distance reduces to one axis (same value, no libm call).
#[inline(always)]
fn border_sdf(x: f32, y: f32, width: f32, height: f32, radii: [f32; 4]) -> f32 {
    if width <= 0.0 || height <= 0.0 {
        return f32::INFINITY;
    }
    let cx = width * 0.5;
    let cy = height * 0.5;
    let r = if x < cx {
        if y < cy { radii[0] } else { radii[3] }
    } else if y < cy {
        radii[1]
    } else {
        radii[2]
    };
    let qx = (x - cx).abs() - (cx - r);
    let qy = (y - cy).abs() - (cy - r);
    if qx <= 0.0 && qy <= 0.0 {
        qx.max(qy) - r
    } else if qx <= 0.0 {
        qy - r
    } else if qy <= 0.0 {
        qx - r
    } else {
        (qx * qx + qy * qy).sqrt() - r
    }
}

/// Rasterizes a border ring into a zero-filled RGBA buffer of
/// `width × height` pixels. Coverage is centre-sampled
/// `soft(outer) − soft(inner)` with copland's 1.5px smoothstep (the
/// previous path supersampled that same smoothstep 16× inside
/// `Mask::border` over the whole surface, then converted every pixel).
/// Only the ring band is evaluated: per row, the dilated outer span
/// minus the eroded inner span, via the titlebar span helpers.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn border_coverage_at(
    cx: f32,
    cy: f32,
    wf: f32,
    hf: f32,
    outer_r: [f32; 4],
    has_inner: bool,
    border_width: f32,
    inner_w: f32,
    inner_h: f32,
    inner_r: [f32; 4],
) -> f32 {
    let outer = border_soft(border_sdf(cx, cy, wf, hf, outer_r));
    if outer <= 0.0 {
        return 0.0;
    }
    if has_inner {
        let inner = border_soft(border_sdf(
            cx - border_width,
            cy - border_width,
            inner_w,
            inner_h,
            inner_r,
        ));
        (outer - inner).clamp(0.0, 1.0)
    } else {
        outer
    }
}

#[inline(always)]
fn border_sample(
    x: f32,
    y: f32,
    wf: f32,
    hf: f32,
    grad_dir: Option<(f32, f32, f32)>,
    gradient: &[[f32; 3]],
    color: [f32; 3],
) -> [f32; 3] {
    match grad_dir {
        Some((dx, dy, extent)) => {
            let t = (((x - wf * 0.5) * dx + (y - hf * 0.5) * dy) / (extent * 2.0) + 0.5)
                .clamp(0.0, 1.0);
            let position = t * (gradient.len() - 1) as f32;
            let index = (position.floor() as usize).min(gradient.len() - 2);
            let fraction = position - index as f32;
            let from = gradient[index];
            let to = gradient[index + 1];
            [
                from[0] + (to[0] - from[0]) * fraction,
                from[1] + (to[1] - from[1]) * fraction,
                from[2] + (to[2] - from[2]) * fraction,
            ]
        }
        None => gradient.first().copied().unwrap_or(color),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_border_pixels(
    width: i32,
    height: i32,
    radius: CornerRadius,
    border_width: f32,
    color: [f32; 3],
    opacity: f32,
    gradient: &[[f32; 3]],
    angle: f32,
) -> Vec<u8> {
    if width <= 0 || height <= 0 {
        return Vec::new();
    }
    let (wf, hf) = (width as f32, height as f32);
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    if !border_width.is_finite() || border_width <= 0.0 {
        return pixels;
    }
    // Degenerate sizes have no hole: the inner rect vanishes and the
    // ring saturates into a solid fill (which, stretched to a grown
    // window from the hysteresis cache, covers the whole client).
    // Clamp the width so a >=3px hole always survives; sizes too
    // small for that get no border at all.
    let min_dim = wf.min(hf);
    if min_dim <= 3.0 {
        return pixels;
    }
    let border_width = border_width.min((min_dim - 3.0) * 0.5);
    if border_width <= 0.0 {
        return pixels;
    }
    let fitted = radius.fitted(wf, hf);
    let outer_r = [
        fitted.top_left,
        fitted.top_right,
        fitted.bottom_right,
        fitted.bottom_left,
    ];
    let inner_w = wf - border_width * 2.0;
    let inner_h = hf - border_width * 2.0;
    let has_inner = inner_w > 0.0 && inner_h > 0.0;
    let inner_r = if has_inner {
        let raw = CornerRadius {
            top_left: (fitted.top_left - border_width).max(0.0),
            top_right: (fitted.top_right - border_width).max(0.0),
            bottom_right: (fitted.bottom_right - border_width).max(0.0),
            bottom_left: (fitted.bottom_left - border_width).max(0.0),
        }
        .fitted(inner_w, inner_h);
        [
            raw.top_left,
            raw.top_right,
            raw.bottom_right,
            raw.bottom_left,
        ]
    } else {
        [0.0; 4]
    };
    // Gradient direction/extent hoisted out of the pixel loop (the old
    // conversion recomputed sin/cos per ink pixel via `gradient_color`).
    let grad_dir = if gradient.len() >= 2 {
        let (sin, cos) = angle.to_radians().sin_cos();
        let extent = (wf * 0.5 * cos.abs() + hf * 0.5 * sin.abs()).max(0.0001);
        Some((cos, -sin, extent))
    } else {
        None
    };
    // (Sampling/coverage are `#[inline(always)]` fns below: closures
    // are not inlined in unoptimised builds.)
    let spans_ok = outer_r.iter().all(|v| v.is_finite())
        && (!has_inner || inner_r.iter().all(|v| v.is_finite()));
    let stride = width as usize * 4;
    for py in 0..height {
        let cy = py as f32 + 0.5;
        // Pixel segments to evaluate this row: outer soft span minus
        // the inner hole (soft(inner) == 1 there ⇒ coverage 0). Hole
        // boundary pixels stay in the segments, so span rounding
        // errors degrade to exact per-pixel coverage, never holes.
        let mut segments: [(i32, i32); 2];
        if spans_ok {
            match rounded_offset_row_span(cy, wf, hf, outer_r, 0.75) {
                Some((olo, ohi)) if ohi >= olo => {
                    let (win_lo, win_hi) = span_pixel_window(0, olo, ohi, 1);
                    let lo = win_lo.max(0);
                    let hi = win_hi.min(width - 1);
                    match if has_inner {
                        rounded_offset_row_span(cy - border_width, inner_w, inner_h, inner_r, -0.75)
                            .filter(|(l, r)| r >= l)
                            .map(|(l, r)| (l + border_width, r + border_width))
                    } else {
                        None
                    } {
                        Some((hlo, hhi)) => {
                            let (hole_lo, hole_hi) = span_pixel_window(0, hlo, hhi, 0);
                            segments = [(lo, hole_lo.min(hi)), (hole_hi.max(lo), hi)];
                        }
                        None => segments = [(lo, hi), (0, -1)],
                    }
                }
                _ => continue,
            }
        } else {
            segments = [(0, width - 1), (0, -1)];
        }
        for &(seg_lo, seg_hi) in &segments {
            if seg_lo > seg_hi {
                continue;
            }
            for px in seg_lo..=seg_hi {
                let cx = px as f32 + 0.5;
                let coverage = border_coverage_at(
                    cx,
                    cy,
                    wf,
                    hf,
                    outer_r,
                    has_inner,
                    border_width,
                    inner_w,
                    inner_h,
                    inner_r,
                );
                if coverage <= 0.0 {
                    continue;
                }
                let sampled = border_sample(cx, cy, wf, hf, grad_dir, gradient, color);
                let index = py as usize * stride + px as usize * 4;
                pixels[index..index + 4]
                    .copy_from_slice(&premultiplied(sampled, coverage * opacity));
            }
        }
    }
    pixels
}

/// One rectangle of the shadow interior hole, in scaled (half-res
/// when applicable) pixels with the origin at the silhouette's
/// top-left. Canvas pixel `(mx, my)` sits at `(mx + mask_off_x,
/// my + mask_off_y)` in this frame, and its centre is at `+0.5`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ShadowHole {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radii: CornerRadius,
}

impl ShadowHole {
    fn max_radius(&self) -> f32 {
        self.radii
            .top_left
            .max(self.radii.top_right)
            .max(self.radii.bottom_right)
            .max(self.radii.bottom_left)
    }

    /// Deep inside: inset by the largest corner radius on every
    /// side, so coverage is exactly 1 regardless of per-corner radii.
    fn deep_inside(&self, u: f32, v: f32) -> bool {
        let r = self.max_radius();
        let (lx, ly) = (u - self.x, v - self.y);
        lx > r && ly > r && lx < self.w - r && ly < self.h - r
    }

    /// More than the 1px coverage filter outside this rectangle.
    fn far_outside(&self, u: f32, v: f32) -> bool {
        let (lx, ly) = (u - self.x, v - self.y);
        lx < -1.0 || ly < -1.0 || lx > self.w + 1.0 || ly > self.h + 1.0
    }
}

/// Builds the interior hole rectangles (relative to the silhouette
/// top-left) matching the drawn footprint: the attached titlebar
/// rect (when present) unioned with the *visible* content rect
/// (frame content inset by the client's shadow margins, exactly
/// the rect the scene content clip uses). A single hole rect over
/// the whole frame left a rim at the visible edge of CSD windows
/// (compositor shadow jumped from subtracted to full blurred
/// strength across the transparent margin ring, where the client's
/// own shadow had already faded out) and at the bar/content
/// junction whenever the bar bottom radius notched the footprint.
#[allow(clippy::too_many_arguments)]
fn shadow_hole_rects(
    sil: Rectangle<i32, Logical>,
    bar: Option<Rectangle<i32, Logical>>,
    visible: Rectangle<i32, Logical>,
    bar_radii: CornerRadius,
    content_radii: CornerRadius,
    scale: f32,
) -> Vec<ShadowHole> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let mk = |rect: Rectangle<i32, Logical>, radii: CornerRadius| ShadowHole {
        x: (rect.loc.x - sil.loc.x) as f32 / scale,
        y: (rect.loc.y - sil.loc.y) as f32 / scale,
        w: rect.size.w.max(1) as f32 / scale,
        h: rect.size.h.max(1) as f32 / scale,
        radii: CornerRadius {
            top_left: radii.top_left.max(0.0) / scale,
            top_right: radii.top_right.max(0.0) / scale,
            bottom_right: radii.bottom_right.max(0.0) / scale,
            bottom_left: radii.bottom_left.max(0.0) / scale,
        },
    };
    let mut holes = Vec::with_capacity(2);
    if let Some(bar) = bar {
        holes.push(mk(bar, bar_radii));
    }
    holes.push(mk(visible, content_radii));
    holes
}

/// Fraction of the shadow to keep at silhouette-frame point
/// `(u, v)`: 0 deep inside the footprint, 1 far outside it, and a
/// 1px-AA ramp on the footprint edge (`1 - max coverage`).
fn shadow_hole_keep(u: f32, v: f32, holes: &[ShadowHole]) -> f32 {
    if holes.iter().any(|h| h.deep_inside(u, v)) {
        return 0.0;
    }
    if holes.iter().all(|h| h.far_outside(u, v)) {
        return 1.0;
    }
    let coverage = holes
        .iter()
        .map(|h| {
            copland::rounded_rect_coverage(u - h.x + 0.5, v - h.y + 0.5, h.w, h.h, h.radii, 1.0)
        })
        .fold(0.0f32, f32::max);
    1.0 - coverage.clamp(0.0, 1.0)
}

/// Client shadow/surface margins (e.g. Electron ~28px), mirroring
/// scene's `visible_margins`: how much of the frame content rect is
/// transparent margin around the visible surface.
fn visible_margins(
    window: &smithay::desktop::Window,
    content: Size<i32, Logical>,
) -> (i32, i32, i32, i32) {
    let g = window.geometry();
    // Kit's frame content rect is the xdg geometry (visible) rect,
    // and the buffer is placed so the geometry lands exactly on it
    // (window_inset). No margin inset applies: insetting the clip
    // by the geometry location cropped into the visible content
    // (content shifted bottom-right behind a frost strip).
    if content.w == g.size.w && content.h == g.size.h {
        return (0, 0, 0, 0);
    }
    // An origin-anchored geometry is the visible rect; a larger frame is a
    // stretched lagging buffer (e.g. client-side scale mismatch), not margin.
    if g.loc.x == 0 && g.loc.y == 0 {
        return (0, 0, 0, 0);
    }
    // Legacy buffer-coordinate frame: derive the margins.
    let ml = (-g.loc.x).clamp(0, 256);
    let mt = (-g.loc.y).clamp(0, 256);
    let mr = (content.w - g.size.w - ml).clamp(0, 256);
    let mb = (content.h - g.size.h - mt).clamp(0, 256);
    (ml, mt, mr, mb)
}

/// Frame content inset by the margins above. Falls back to the
/// full content rect when the margins would eat the whole surface
/// (hostile geometry), matching the scene clip's `.max(1)` sizes
/// without producing a degenerate hole.
fn visible_content_rect(
    content: Rectangle<i32, Logical>,
    margins: (i32, i32, i32, i32),
) -> Rectangle<i32, Logical> {
    let (ml, mt, mr, mb) = margins;
    if content.size.w - ml - mr <= 0 || content.size.h - mt - mb <= 0 {
        return content;
    }
    Rectangle::new(
        (content.loc.x + ml, content.loc.y + mt).into(),
        ((content.size.w - ml - mr).max(1), (content.size.h - mt - mb).max(1)).into(),
    )
}

/// Half-res shadow canvas dims. Ceil (not truncation like the old
/// `size / scale`): an odd sil size truncated the blurred rect by
/// one logical pixel on the right/bottom edges only.
fn shadow_canvas_dims(w: i32, h: i32, scale: i32) -> (u32, u32) {
    let scale = scale.max(1);
    let ceil_div = |v: i32| ((v.max(0) + scale - 1) / scale).max(1) as u32;
    (ceil_div(w), ceil_div(h))
}


/// GPU shadow parameters resolved without rasterizing: when this
/// returns `Some`, the shadow is drawn by the vendored renderer's
/// analytic shadow shader (`draw_shadow_direct`) instead of the CPU
/// `ShadowMask` texture. Eligibility is exactness-driven: client
/// margins must be zero (the shader hole is a single rect; the CPU
/// path subtracts bar ∪ visible-content exactly).
#[derive(Clone, Debug)]
pub struct GpuShadowSpec {
    pub sil: Rectangle<i32, Logical>,
    pub attached: bool,
    pub radii: [f32; 4],
    pub blur: f32,
    pub offset_x: f32,
    pub offset_y: f32,
    pub color: [f32; 3],
    pub opacity: f32,
}

#[must_use]
pub fn gpu_shadow_spec(
    settings: &Settings,
    client: &ClientEntry,
    _focused: bool,
) -> Option<GpuShadowSpec> {
    let frame = client.frame.as_ref()?;
    if client.game_mode_active() || client.fullscreen || client.fake_fullscreen {
        return None;
    }
    let appearance = &settings.appearance;
    let margins = visible_margins(&client.window, frame.content.size);
    let mut enabled = appearance.shadow.enabled;
    let mut blur = appearance.shadow.blur;
    let mut offset_x = appearance.shadow.offset_x;
    let mut offset_y = appearance.shadow.offset_y;
    let mut color = appearance.shadow.color;
    let mut opacity = appearance.shadow.opacity;
    let mut radius = appearance.border_radius;
    if client.maximized {
        if appearance.maximized.radius_enabled {
            radius = appearance.maximized.radius;
        }
        if appearance.maximized.shadow_enabled {
            enabled = true;
            blur = appearance.maximized.shadow_blur;
            offset_x = appearance.maximized.shadow_offset_x;
            offset_y = appearance.maximized.shadow_offset_y;
            color = appearance.maximized.shadow_color;
            opacity = appearance.maximized.shadow_opacity;
        }
    }
    // Style layers in `effective` merge order.
    let mut layers: Vec<&WindowStyle> = vec![&client.style];
    if client.maximized {
        layers.push(&client.maximized_style);
    }
    if client.fullscreen {
        layers.push(&client.fullscreen_style);
    }
    layers.push(&client.hover_style);
    layers.push(&client.transient_style);
    let mut game = client.game_mode;
    for layer in &layers {
        if let Some(enabled_v) = layer.shadow_enabled {
            enabled = enabled_v;
        }
        if let Some(v) = layer.shadow_blur {
            blur = v;
        }
        if let Some(v) = layer.shadow_offset_x {
            offset_x = v;
        }
        if let Some(v) = layer.shadow_offset_y {
            offset_y = v;
        }
        if let Some(v) = layer.shadow_color {
            color = v;
        }
        if let Some(v) = layer.shadow_opacity {
            opacity = v;
        }
        if let Some(v) = layer.border_radius {
            radius = v;
        }
        if let Some(g) = layer.game_mode {
            game = g;
        }
    }
    if game || !enabled || opacity <= 0.001 {
        return None;
    }
    let attached = client.titlebar_visible
        && frame.bar.is_some()
        && settings.titlebar.attached;
    // Visible silhouette: client margins are CSD shadow padding, not
    // part of the window; deflate them so the GPU shadow hugs the
    // window instead of the old CPU texture's padded rect.
    let (ml, mt, mr, mb) = margins;
    let sil = if attached {
        let outer = frame.outer();
        Rectangle::new(
            (outer.loc.x + ml, outer.loc.y).into(),
            (
                (outer.size.w - ml - mr).max(1),
                (outer.size.h - mb).max(1),
            )
                .into(),
        )
    } else {
        Rectangle::new(
            (frame.content.loc.x + ml, frame.content.loc.y + mt).into(),
            (
                (frame.content.size.w - ml - mr).max(1),
                (frame.content.size.h - mt - mb).max(1),
            )
                .into(),
        )
    };
    let r = radius.max(0) as f32;
    let radii = if attached {
        let t = settings.titlebar.radius.max(0) as f32;
        [t, t, r, r]
    } else {
        [r, r, r, r]
    };
    Some(GpuShadowSpec {
        sil,
        attached,
        radii,
        blur,
        offset_x,
        offset_y,
        color,
        opacity,
    })
}

/// GPU border parameters: when `Some`, the border is drawn by the
/// vendored gradient/rounding shader (`draw_border_direct`) instead
/// of the CPU-rasterized ring texture. Multi-stop gradients (>2)
/// stay on the CPU path (the shader interpolates two stops).
/// GPU shadow spec for an arbitrary silhouette (genie flights and
/// closing ghosts), where the client's live frame may be absent. The
/// appearance section plus the client's resolved style supply the
/// values; no frame geometry is read.
#[must_use]
pub fn gpu_shadow_spec_rect(
    settings: &Settings,
    client: &ClientEntry,
    focused: bool,
    sil: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
) -> Option<GpuShadowSpec> {
    if client.game_mode_active() || client.fullscreen || client.fake_fullscreen {
        return None;
    }
    let effective = effective(settings, client, focused);
    if !effective.shadow_enabled || effective.shadow_opacity <= 0.001 {
        return None;
    }
    let r = effective.radius.max(0) as f32;
    Some(GpuShadowSpec {
        sil,
        attached: false,
        radii: [r; 4],
        blur: effective.shadow_blur,
        offset_x: effective.shadow_offset_x,
        offset_y: effective.shadow_offset_y,
        color: effective.shadow_color,
        opacity: effective.shadow_opacity,
    })
}

#[derive(Clone, Debug)]
pub struct GpuBorderSpec {
    pub include_titlebar: bool,
    /// Corner radii of the border rect `[TL,TR,BR,BL]`, logical px.
    pub radii: [f32; 4],
    pub width: f32,
    pub color_from: [f32; 3],
    pub color_to: [f32; 3],
    pub angle: f32,
    pub opacity: f32,
}

#[must_use]
pub fn gpu_border_spec(
    settings: &Settings,
    client: &ClientEntry,
    focused: bool,
) -> Option<GpuBorderSpec> {
    let frame = client.frame.as_ref()?;
    if client.game_mode_active() || client.fullscreen || client.fake_fullscreen {
        return None;
    }
    let appearance = &settings.appearance;
    let mut enabled = appearance.border_enabled;
    let mut width = appearance.border_width;
    let mut color_f = appearance.border_color;
    let mut opacity_f = appearance.border_opacity;
    let mut color_u = appearance.border_color_unfocused;
    let mut opacity_u = appearance.border_opacity_unfocused;
    let mut gradient_f = appearance.border_gradient.clone();
    let mut gradient_u = appearance.border_gradient_unfocused.clone();
    let mut angle = appearance.border_angle;
    let mut include = appearance.border_include_titlebar;
    let mut radius = appearance.border_radius;
    if client.maximized {
        if appearance.maximized.radius_enabled {
            radius = appearance.maximized.radius;
        }
        if appearance.maximized.border_enabled {
            width = appearance.maximized.border_width;
            color_f = appearance.maximized.border_color;
            opacity_f = appearance.maximized.border_opacity;
            color_u = appearance.maximized.border_color_unfocused;
            opacity_u = appearance.maximized.border_opacity_unfocused;
            gradient_f = appearance.maximized.border_gradient.clone();
            gradient_u = appearance.maximized.border_gradient_unfocused.clone();
            angle = appearance.maximized.border_angle;
            include = appearance.maximized.border_include_titlebar;
        }
    }
    let mut layers: Vec<&WindowStyle> = vec![&client.style];
    if client.maximized {
        layers.push(&client.maximized_style);
    }
    if client.fullscreen {
        layers.push(&client.fullscreen_style);
    }
    layers.push(&client.hover_style);
    layers.push(&client.transient_style);
    let mut game = client.game_mode;
    for layer in &layers {
        if let Some(v) = layer.border_enabled {
            enabled = v;
        }
        if let Some(v) = layer.border_width {
            width = v;
        }
        if let Some(v) = layer.border_color {
            color_f = v;
        }
        if let Some(v) = layer.border_opacity {
            opacity_f = v;
        }
        if let Some(v) = &layer.border_gradient_unfocused {
            gradient_u = v.clone();
        }
        if let Some(v) = &layer.border_gradient {
            gradient_f = v.clone();
        }
        if let Some(v) = layer.border_angle {
            angle = v;
        }
        if let Some(v) = layer.border_include_titlebar {
            include = v;
        }
        if let Some(v) = layer.border_radius {
            radius = v;
        }
        if let Some(g) = layer.game_mode {
            game = g;
        }
    }
    if game || !enabled || width <= 0 {
        return None;
    }
    let (color, opacity, gradient) = if focused {
        (color_f, opacity_f, &gradient_f)
    } else if gradient_u.is_empty() && !gradient_f.is_empty() {
        (color_u, opacity_u, &gradient_f)
    } else {
        (color_u, opacity_u, &gradient_u)
    };
    if gradient.len() > 2 {
        return None;
    }
    let (color_from, color_to) = match gradient.as_slice() {
        [] => (color, color),
        [only] => (*only, *only),
        [first, last, ..] => (*first, *last),
    };
    let titlebar_visible = client.titlebar_visible && frame.bar.is_some();
    let r = radius.max(0) as f32;
    // Border rect follows the silhouette it wraps: with an attached
    // bar its top corners are the bar's bottom (junction) radius,
    // not the window radius — otherwise the ring bulges past the
    // bar sides as a light square halo at the junction.
    let attached = titlebar_visible && settings.titlebar.attached;
    let radii = if include && titlebar_visible {
        let t = settings.titlebar.radius.max(0) as f32;
        [t, t, r, r]
    } else if attached {
        let b = settings.titlebar.bottom_radius.max(0) as f32;
        [b, b, r, r]
    } else {
        [r, r, r, r]
    };
    Some(GpuBorderSpec {
        include_titlebar: include,
        radii,
        width: width as f32,
        color_from,
        color_to,
        angle,
        opacity,
    })
}

/// Rebuilds the shadow texture when necessary and returns it.
pub fn shadow_for<'a>(
    client: &'a mut ClientEntry,
    settings: &Settings,
    focused: bool,
) -> Option<&'a Decoration> {
    let frame = client.frame.clone()?;
    let content = frame.content;
    if content.size.w <= 0 || content.size.h <= 0 {
        return None;
    }
    // GPU path: the analytic shadow shader draws this window; no
    // CPU texture needed (scene draws it from the spec).
    if gpu_shadow_spec(settings, client, focused).is_some() {
        client.shadow = None;
        return None;
    }
    let effective = effective(settings, client, focused);
    if !effective.shadow_enabled || effective.shadow_opacity <= 0.001 {
        client.shadow = None;
        return None;
    }
    let attached_bar = client.titlebar_visible
        && frame.bar.is_some()
        && settings.titlebar.attached;
    // One silhouette for the whole window: with an attached bar the
    // shadow covers bar + content (outer rect), not just the content
    // below the bar — content-only masks missed the titlebar strip
    // and protruded past the sides as a separate blob.
    let sil = if attached_bar { frame.outer() } else { content };
    let top_radius = if attached_bar {
        settings.titlebar.radius.max(0)
    } else {
        effective.radius.max(0)
    };
    // The hole footprint depends on the client margins and the
    // titlebar bottom radius, neither of which the style key
    // covers — fold them in so a margin/bottom-radius change
    // rebuilds instead of reusing a stale hole.
    let margins = visible_margins(&client.window, content.size);
    let hole_mix = |mut k: u64| {
        k = k.wrapping_mul(0x0000_0100_0000_01b3);
        k ^= (settings.titlebar.bottom_radius.max(0) as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        for v in [margins.0, margins.1, margins.2, margins.3] {
            k = k.wrapping_mul(0x0000_0100_0000_01b3) ^ (v as u64).wrapping_add(0x100);
        }
        k
    };
    let mut key = effective.key(sil.size.w, sil.size.h, focused, &client.style) ^ 0x51ed_2701;
    key ^= (settings.titlebar.radius.max(0) as u64) << 8;
    key ^= u64::from(attached_bar) << 1;
    key = hole_mix(key);
    if client.shadow_key == Some(key) {
        return client.shadow.as_ref();
    }
    // Resize-drag hysteresis: while the size keeps changing, rebuild at
    // most every ~120ms and stretch the cached shadow in between. The
    // settled size always rebuilds (stable = same size seen twice).
    let mut style_key = effective.key(0, 0, focused, &client.style) ^ 0x51ed_2701;
    style_key ^= (settings.titlebar.radius.max(0) as u64) << 8;
    style_key ^= u64::from(attached_bar) << 1;
    style_key = hole_mix(style_key);
    let seen_size = (sil.size.w, sil.size.h);
    let stable = client.shadow_seen_size == seen_size;
    client.shadow_seen_size = seen_size;
    if !stable {
        client.shadow_stale_frames = client.shadow_stale_frames.saturating_add(1);
    }
    let recent = client
        .shadow_regen_at
        .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(120));
    let too_soon = recent || client.shadow_stale_frames < 4;
    if client.decoration_frozen
        && client.shadow.is_some()
        && client.shadow_style_key == Some(style_key)
    {
        return client.shadow.as_ref();
    }
    if !stable && too_soon && client.shadow.is_some() && client.shadow_style_key == Some(style_key)
    {
        return client.shadow.as_ref();
    }
    tracing::debug!(size = ?seen_size, frozen = client.decoration_frozen, "shadow rebuild");
    // alpha stays 1.0: ShadowMask pre-multiplies by color[3] and the
    // LUT below applies opacity too — squared strength, crushed gradient
    let style = ShadowStyle {
        sigma: effective.shadow_blur,
        offset_x: effective.shadow_offset_x,
        offset_y: effective.shadow_offset_y,
        color: [
            effective.shadow_color[0],
            effective.shadow_color[1],
            effective.shadow_color[2],
            1.0,
        ],
    };
    // Shadows are low-frequency; generating at half resolution keeps resize
    // interactive while remaining visually indistinguishable after filtering.
    let scale = if sil.size.w * sil.size.h > 640 * 480 {
        2
    } else {
        1
    };
    let (width, height) = shadow_canvas_dims(sil.size.w, sil.size.h, scale);
    let mut style = style;
    style.sigma /= scale as f32;
    style.offset_x /= scale as f32;
    style.offset_y /= scale as f32;
    let shadow = ShadowMask::rounded_rect(
        width,
        height,
        CornerRadius {
            top_left: top_radius as f32 / scale as f32,
            top_right: top_radius as f32 / scale as f32,
            bottom_right: effective.radius.max(0) as f32 / scale as f32,
            bottom_left: effective.radius.max(0) as f32 / scale as f32,
        },
        style,
    )
    .ok()?;
    let mask = shadow.mask();
    // One premultiplication per distinct alpha byte (256 max) instead of
    // per pixel over the whole padded shadow canvas.
    let mut lut = [[0u8; 4]; 256];
    for (byte, out) in lut.iter_mut().enumerate() {
        let opacity = byte as f32 / 255.0;
        *out = premultiplied(effective.shadow_color, opacity * effective.shadow_opacity);
    }
    // Subtract the window footprint: the mask interior is solid,
    // which leaks through translucent titlebars, client shadow
    // margins and rounded-corner cutouts as an interior dark ring.
    // Exterior alpha (outside the hole) is unchanged.
    //
    // Root cause of the attached-bar junction artifact: hole
    // coordinates were taken relative to the *content* rect
    // (`hole.loc - content.loc`) while canvas pixels are relative
    // to the *silhouette* rect, shifting the hole up by the bar
    // height for attached windows — shadow erased above the top
    // edge and leaked unsubtracted through the bottom strip and
    // bottom corners. Holes are now built relative to `sil` and
    // match the drawn footprint (attached bar union visible
    // content), with per-rect radii matching the scene clips.
    let holes = {
        let frame = client.frame.as_ref().expect("frame checked above");
        let bottom_radius = settings.titlebar.bottom_radius.max(0) as f32;
        let eff_radius = effective.radius.max(0) as f32;
        let (bar_radii, content_radii) = if attached_bar {
            (
                CornerRadius {
                    top_left: settings.titlebar.radius.max(0) as f32,
                    top_right: settings.titlebar.radius.max(0) as f32,
                    bottom_right: bottom_radius,
                    bottom_left: bottom_radius,
                },
                CornerRadius {
                    top_left: bottom_radius,
                    top_right: bottom_radius,
                    bottom_right: eff_radius,
                    bottom_left: eff_radius,
                },
            )
        } else {
            (
                CornerRadius::ZERO,
                CornerRadius::uniform(eff_radius),
            )
        };
        let visible = visible_content_rect(content, margins);
        shadow_hole_rects(
            sil,
            if attached_bar { frame.bar } else { None },
            visible,
            bar_radii,
            content_radii,
            scale as f32,
        )
    };
    let (mask_off_x, mask_off_y) = shadow.offset();
    let mask_w = mask.width() as i32;
    let mut pixels = vec![0u8; mask.data().len() * 4];
    let mut my: i32 = 0;
    for row in pixels.chunks_exact_mut(mask_w as usize * 4) {
        let src_row = &mask.data()[my as usize * mask_w as usize..(my as usize + 1) * mask_w as usize];
        for (mx, (dst, src)) in row.chunks_exact_mut(4).zip(src_row.iter()).enumerate() {
        let base = lut[usize::from(*src)];
        if *src == 0 {
            dst.copy_from_slice(&base);
            continue;
        }
        let mx = mx as i32;
        let keep = shadow_hole_keep(
            (mx + mask_off_x) as f32,
            (my + mask_off_y) as f32,
            &holes,
        );
        if keep >= 0.999 {
            dst.copy_from_slice(&base);
        } else {
            for i in 0..4 {
                dst[i] = (f32::from(base[i]) * keep).round() as u8;
            }
        }
        }
        my += 1;
    }
    let buffer_size: Size<i32, Buffer> = (mask.width() as i32, mask.height() as i32).into();
    let buffer = MemoryRenderBuffer::from_slice(
        &pixels,
        Fourcc::Abgr8888,
        buffer_size,
        1,
        Transform::Normal,
        None,
    );
    let (offset_x, offset_y) = shadow.offset();
    client.shadow = Some(Decoration {
        buffer,
        size: Size::from((buffer_size.w * scale as i32, buffer_size.h * scale as i32)),
        offset: Point::from((
            offset_x * scale as i32 + (sil.loc.x - content.loc.x),
            offset_y * scale as i32 + (sil.loc.y - content.loc.y),
        )),
        built_content: content.size,
    });
    client.shadow_key = Some(key);
    client.shadow_style_key = Some(style_key);
    client.shadow_regen_at = Some(std::time::Instant::now());
    client.shadow_stale_frames = 0;
    client.shadow.as_ref()
}

/// Rebuilds the border texture when necessary and returns it.
pub fn border_for<'a>(
    client: &'a mut ClientEntry,
    settings: &Settings,
    focused: bool,
) -> Option<&'a Decoration> {
    let frame = client.frame.clone()?;
    if frame.content.size.w <= 0 || frame.content.size.h <= 0 {
        return None;
    }
    if gpu_border_spec(settings, client, focused).is_some() {
        client.border = None;
        return None;
    }
    let effective = effective(settings, client, focused);
    if !effective.border_enabled || effective.border_width <= 0 {
        client.border = None;
        return None;
    }
    let titlebar_visible = client.titlebar_visible && frame.bar.is_some();
    let outer = if effective.border_include_titlebar {
        frame.outer()
    } else {
        frame.content
    };
    if outer.size.w <= 0 || outer.size.h <= 0 {
        return None;
    }
    let mut key = effective.key(outer.size.w, outer.size.h, focused, &client.style);
    key ^= u64::from(effective.border_include_titlebar);
    key ^= (titlebar_visible as u64) << 1;
    key ^= (settings.titlebar.radius.max(0) as u64) << 8;
    if client.border_key == Some(key) {
        return client.border.as_ref();
    }
    let mut style_key = effective.key(0, 0, focused, &client.style);
    style_key ^= u64::from(effective.border_include_titlebar);
    style_key ^= (titlebar_visible as u64) << 1;
    style_key ^= (settings.titlebar.radius.max(0) as u64) << 8;
    let seen_size = (outer.size.w, outer.size.h);
    let radius = if effective.border_include_titlebar && titlebar_visible {
        CornerRadius {
            top_left: settings.titlebar.radius.max(0) as f32,
            top_right: settings.titlebar.radius.max(0) as f32,
            bottom_right: effective.radius.max(0) as f32,
            bottom_left: effective.radius.max(0) as f32,
        }
    } else if titlebar_visible && settings.titlebar.attached {
        // Border wraps content only: its top corners sit at the
        // bar/content junction and must use the junction radius,
        // not the window radius (which bulged past the bar sides
        // as a light square halo).
        CornerRadius {
            top_left: settings.titlebar.bottom_radius.max(0) as f32,
            top_right: settings.titlebar.bottom_radius.max(0) as f32,
            bottom_right: effective.radius.max(0) as f32,
            bottom_left: effective.radius.max(0) as f32,
        }
    } else {
        CornerRadius::uniform(effective.radius.max(0) as f32)
    };
    let (color, opacity) = if focused {
        (effective.border_color, effective.border_opacity)
    } else {
        (
            effective.border_color_unfocused,
            effective.border_opacity_unfocused,
        )
    };
    let gradient = if focused {
        &effective.border_gradient
    } else if effective.border_gradient_unfocused.is_empty()
        && !effective.border_gradient.is_empty()
    {
        &effective.border_gradient
    } else {
        &effective.border_gradient_unfocused
    };
    tracing::debug!(size = ?seen_size, frozen = client.decoration_frozen, "border rebuild");
    // Band-limited raster: only pixels within the 1.5px soft filter of
    // the ring are evaluated (centre-sampled signed-distance coverage,
    // the same smoothstep `Mask::border` integrates over 4×4 taps);
    // the interior is a single zero-fill. This replaces a full-surface
    // `Mask::border` + per-pixel conversion on every resize frame.
    let pixels = build_border_pixels(
        outer.size.w,
        outer.size.h,
        radius,
        effective.border_width as f32,
        color,
        opacity,
        gradient,
        effective.border_angle,
    );
    let size: Size<i32, Buffer> = (outer.size.w, outer.size.h).into();
    let buffer =
        MemoryRenderBuffer::from_slice(&pixels, Fourcc::Abgr8888, size, 1, Transform::Normal, None);
    client.border = Some(Decoration {
        buffer,
        size,
        offset: Point::from((
            outer.loc.x - frame.content.loc.x,
            outer.loc.y - frame.content.loc.y,
        )),
        built_content: frame.content.size,
    });
    client.border_key = Some(key);
    client.border_style_key = Some(style_key);
    client.border_regen_at = Some(std::time::Instant::now());
    client.border_stale_frames = 0;
    client.border.as_ref()
}

/// Samples a multi-stop linear gradient at a pixel.
///
/// The angle follows Hyprland's convention: 0 degrees runs left-to-right and
/// 90 degrees runs bottom-to-top. Stops are evenly distributed.
#[must_use]
pub fn gradient_color(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    angle: f32,
    colors: &[[f32; 3]],
) -> [f32; 3] {
    if colors.is_empty() {
        return [0.0, 0.0, 0.0];
    }
    if colors.len() == 1 || width <= 0.0 || height <= 0.0 {
        return colors[0];
    }
    let angle = angle.to_radians();
    let (sin, cos) = angle.sin_cos();
    // Screen coordinates grow downwards, so a positive angle rotates
    // counter-clockwise on screen.
    let dx = cos;
    let dy = -sin;
    let centre_x = width * 0.5;
    let centre_y = height * 0.5;
    let extent = (width * 0.5 * dx.abs() + height * 0.5 * dy.abs()).max(0.0001);
    let t = (((x - centre_x) * dx + (y - centre_y) * dy) / (extent * 2.0) + 0.5).clamp(0.0, 1.0);
    let position = t * (colors.len() - 1) as f32;
    let index = (position.floor() as usize).min(colors.len() - 2);
    let fraction = position - index as f32;
    let from = colors[index];
    let to = colors[index + 1];
    [
        from[0] + (to[0] - from[0]) * fraction,
        from[1] + (to[1] - from[1]) * fraction,
        from[2] + (to[2] - from[2]) * fraction,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiplied_alpha_is_bounded() {
        let color = premultiplied([1.0, 0.5, 0.0], 0.5);
        assert_eq!(color, [128, 64, 0, 128]);
    }

    #[test]
    fn gradient_runs_left_to_right_at_zero_degrees() {
        let colors = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let left = gradient_color(0.0, 50.0, 100.0, 100.0, 0.0, &colors);
        let right = gradient_color(100.0, 50.0, 100.0, 100.0, 0.0, &colors);
        assert!((left[0] - 1.0).abs() < 0.01);
        assert!(left[2] < 0.01);
        assert!(right[0] < 0.01);
        assert!((right[2] - 1.0).abs() < 0.01);
        let middle = gradient_color(50.0, 50.0, 100.0, 100.0, 0.0, &colors);
        assert!((middle[0] - 0.5).abs() < 0.01);
        assert!((middle[2] - 0.5).abs() < 0.01);
    }

    #[test]
    fn gradient_runs_bottom_to_top_at_ninety_degrees() {
        let colors = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let bottom = gradient_color(50.0, 100.0, 100.0, 100.0, 90.0, &colors);
        let top = gradient_color(50.0, 0.0, 100.0, 100.0, 90.0, &colors);
        assert!((bottom[0] - 1.0).abs() < 0.01);
        assert!(bottom[2] < 0.01);
        assert!(top[0] < 0.01);
        assert!((top[2] - 1.0).abs() < 0.01);
    }

    #[test]
    fn gradient_supports_multiple_stops() {
        let colors = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let middle = gradient_color(50.0, 50.0, 100.0, 100.0, 0.0, &colors);
        assert!((middle[1] - 1.0).abs() < 0.01);
        assert!(middle[0] < 0.01);
        assert!(middle[2] < 0.01);
    }

    #[test]
    fn game_mode_runtime_toggle_or_s_stays_on() {
        // `effective`: runtime || last-layer. The old
        // `effective_light` let a layer `Some(false)` clear the
        // runtime toggle, diverging the clip radius from the
        // border/shadow strip decision.
        assert!(resolve_game_mode(true, &[Some(false)]));
        assert!(resolve_game_mode(true, &[None]));
        assert!(resolve_game_mode(false, &[Some(true)]));
        assert!(!resolve_game_mode(false, &[Some(true), Some(false), None]));
        assert!(resolve_game_mode(false, &[Some(false), Some(true)]));
        assert!(!resolve_game_mode(false, &[None, Some(false)]));
        assert!(!resolve_game_mode(false, &[]));
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn shadow_holes_match_visible_footprint_and_sil_frame() {
        // Attached bar (38px) over CSD content with 28px margins on
        // every side. Silhouette = outer (0,0,400,310); bar =
        // (0,0,400,38); visible content = (28,66,344,216).
        let sil = rect(100, 200, 400, 310);
        let bar = rect(100, 200, 400, 38);
        let visible = rect(128, 266, 344, 216);
        let holes = shadow_hole_rects(
            sil,
            Some(bar),
            visible,
            CornerRadius {
                top_left: 13.0,
                top_right: 13.0,
                bottom_right: 0.0,
                bottom_left: 0.0,
            },
            CornerRadius {
                top_left: 0.0,
                top_right: 0.0,
                bottom_right: 12.0,
                bottom_left: 12.0,
            },
            1.0,
        );
        assert_eq!(holes.len(), 2);
        // Relative to the silhouette top-left, NOT the content
        // rect: the old content-relative origin shifted the hole
        // up by the bar height.
        assert_eq!((holes[0].x, holes[0].y), (0.0, 0.0));
        assert_eq!((holes[1].x, holes[1].y), (28.0, 66.0));
        // Above the top edge the shadow must survive (keep ~1);
        // the shifted hole erased it in a bar-height band.
        assert!((shadow_hole_keep(200.0, -2.0, &holes) - 1.0).abs() < 0.01);
        // Bar interior and visible-content interior are subtracted.
        assert_eq!(shadow_hole_keep(200.0, 19.0, &holes), 0.0);
        assert_eq!(shadow_hole_keep(200.0, 150.0, &holes), 0.0);
        // Inside the visible rect near the bottom edge (old hole
        // leaked this strip because the hole ended bar_h early).
        assert_eq!(shadow_hole_keep(200.0, 280.0, &holes), 0.0);
        // Transparent margin ring beside/below the visible surface
        // is OUTSIDE the footprint: compositor shadow continues
        // under it instead of ending at the frame edge.
        assert_eq!(shadow_hole_keep(5.0, 150.0, &holes), 1.0);
        assert_eq!(shadow_hole_keep(200.0, 295.0, &holes), 1.0);
        // Top-left corner cutout (outside the bar arc) keeps shadow.
        assert_eq!(shadow_hole_keep(0.0, 0.0, &holes), 1.0);
    }

    #[test]
    fn shadow_holes_half_scale_and_detached() {
        // Half-res: logical offsets halve; a detached bar adds no
        // hole (its shadow lives in the bar texture).
        let sil = rect(0, 0, 400, 300);
        let visible = rect(0, 0, 400, 300);
        let holes = shadow_hole_rects(
            sil,
            None,
            visible,
            CornerRadius::ZERO,
            CornerRadius::uniform(12.0),
            2.0,
        );
        assert_eq!(holes.len(), 1);
        assert_eq!((holes[0].w, holes[0].h), (200.0, 150.0));
        assert_eq!(shadow_hole_keep(100.0, 75.0, &holes), 0.0);
        assert_eq!(shadow_hole_keep(100.0, -2.0, &holes), 1.0);
        assert_eq!(shadow_hole_keep(-2.0, 75.0, &holes), 1.0);
    }

    #[test]
    fn shadow_canvas_dims_ceil_odd_sizes() {
        assert_eq!(shadow_canvas_dims(801, 601, 2), (401, 301));
        assert_eq!(shadow_canvas_dims(800, 600, 2), (400, 300));
        assert_eq!(shadow_canvas_dims(1, 1, 2), (1, 1));
        assert_eq!(shadow_canvas_dims(640, 480, 1), (640, 480));
    }

    #[test]
    fn shadow_expansion_covers_blur_support_at_half_res() {
        // Artifact (6): the canvas expansion must reach at least
        // the blur kernel support or the shadow clips hard at the
        // canvas edge. Copland sizes the padding from the box
        // support (`3 * box_radius(sigma) + 2`); verify at the
        // half-res scale decor actually builds, odd sizes included.
        for &(w, h, sigma, ox, oy) in &[
            (801, 601, 16.0f32, 0.0f32, 4.0f32),
            (1024, 768, 24.0, 0.0, 6.0),
            (641, 481, 1.0, 3.0, -2.0),
        ] {
            let (cw, ch) = shadow_canvas_dims(w, h, 2);
            let style = ShadowStyle {
                sigma: sigma / 2.0,
                offset_x: ox / 2.0,
                offset_y: oy / 2.0,
                color: [0.0, 0.0, 0.0, 1.0],
            };
            let shadow = ShadowMask::rounded_rect(
                cw,
                ch,
                CornerRadius::uniform(6.0),
                style,
            )
            .unwrap();
            let mask = shadow.mask();
            let edge_max = (0..mask.width())
                .map(|x| mask.get(x, 0).max(mask.get(x, mask.height() - 1)))
                .chain(
                    (0..mask.height())
                        .map(|y| mask.get(0, y).max(mask.get(mask.width() - 1, y))),
                )
                .max()
                .unwrap_or(0);
            assert_eq!(
                edge_max, 0,
                "canvas edge lit: {w}x{h} sigma={sigma} mask={}x{}",
                mask.width(),
                mask.height()
            );
            assert!(mask.width() > cw && mask.height() > ch);
        }
    }

    #[test]
    fn border_ring_is_symmetric_and_gradient_monotonic() {
        // Square window, uniform radius: top and left edge profiles
        // are the same SDF, so centre-sampled alphas must match
        // exactly (a per-side rounding difference would show as a
        // 1px thin/thick side).
        let pixels = build_border_pixels(
            100,
            100,
            CornerRadius::uniform(10.0),
            2.0,
            [1.0, 0.0, 0.0],
            1.0,
            &[],
            0.0,
        );
        let alpha = |x: usize, y: usize| pixels[(y * 100 + x) * 4 + 3];
        for i in 12..88 {
            assert_eq!(alpha(i, 0), alpha(0, i), "top/left profile at {i}");
            assert_eq!(alpha(i, 99), alpha(99, i), "bottom/right at {i}");
        }
        // Fractional logical width (as reached when a scaled
        // texture lands on a fractional output grid): left/right
        // profiles stay mirror-identical on odd widths.
        let pixels = build_border_pixels(
            101,
            81,
            CornerRadius::uniform(0.0),
            1.5,
            [1.0, 0.0, 0.0],
            1.0,
            &[],
            0.0,
        );
        let a2 = |x: usize, y: usize| pixels[(y * 101 + x) * 4 + 3];
        for y in 5..76 {
            assert_eq!(a2(0, y), a2(100, y), "left/right at y={y}");
        }
        // Gradient (angle 0, red->blue) is monotonic along the top
        // edge and continuous through the corner: no seam between
        // the top run and the side run at the arc.
        let gradient = vec![[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let pixels = build_border_pixels(
            100,
            100,
            CornerRadius::uniform(10.0),
            2.0,
            [1.0, 0.0, 0.0],
            1.0,
            &gradient,
            0.0,
        );
        let px = |x: usize, y: usize| pixels[(y * 100 + x) * 4..(y * 100 + x) * 4 + 4].to_vec();
        let mut prev_r = 256u16;
        for x in 12..88 {
            let p = px(x, 0);
            let r = u16::from(p[0]);
            assert!(r <= prev_r, "top-edge R not monotonic at x={x}: {p:?}");
            prev_r = r;
        }
        // The fully-covered diagonal corner pixel (3,3) (see the
        // hollow-ring test in bench_tests) sits between the left
        // stop and the first straight-top pixel: the linear field
        // has no step where the top run meets the arc.
        assert!(px(3, 3)[0] >= px(12, 0)[0]);
    }
}

#[cfg(test)]
mod bench_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    #[ignore = "timing bench: cargo test -p kitwm bench_ -- --ignored --nocapture"]
    fn bench_border_raster_1700x1000() {
        // Baseline (pre-optimisation, `Mask::border` + per-pixel
        // conversion loop): 867 ms. This bench now times the
        // band-limited replacement end-to-end (same geometry/gradient).
        let gradient = vec![[0.286, 0.278, 0.243], [0.5, 0.45, 0.4]];
        let n = 10;
        let start = Instant::now();
        for _ in 0..n {
            let pixels = build_border_pixels(
                1700,
                1000,
                CornerRadius::uniform(8.0),
                2.0,
                [0.286, 0.278, 0.243],
                0.8,
                &gradient,
                45.0,
            );
            std::hint::black_box(&pixels);
        }
        eprintln!(
            "border raster (band-limited) avg: {:.3} ms",
            start.elapsed().as_secs_f64() * 1000.0 / n as f64
        );
    }

    #[test]
    fn border_raster_is_hollow_with_antialiased_edges() {
        let pixels = build_border_pixels(
            100,
            80,
            CornerRadius::uniform(10.0),
            2.0,
            [1.0, 0.0, 0.0],
            1.0,
            &[],
            0.0,
        );
        let alpha = |x: usize, y: usize| pixels[(y * 100 + x) * 4 + 3];
        assert_eq!(alpha(50, 40), 0, "centre must be hollow");
        assert!(alpha(0, 40) > 150, "left edge {} ", alpha(0, 40));
        assert!(alpha(99, 40) > 150, "right edge {}", alpha(99, 40));
        assert!(alpha(50, 0) > 150, "top edge {}", alpha(50, 0));
        assert!(alpha(50, 79) > 150, "bottom edge {}", alpha(50, 79));
        // Arc pixel (2,2) sits on the soft ramp; (3,3) is fully inside
        // the ring along the diagonal (2px border × √2 reach).
        let corner = alpha(2, 2);
        assert!(corner > 0 && corner < 255, "corner AA {corner}");
        assert_eq!(alpha(3, 3), 255, "diagonal ring pixel");
        assert_eq!(alpha(0, 0), 0, "outside corner must be clear");
    }

    #[test]
    fn border_raster_is_hollow_at_every_size() {
        // The centre must stay transparent for every built size,
        // including degenerate ones (min_dim <= 2*border_width) where
        // the inner hole vanishes: those fall back to no border.
        // A solid degenerate raster stretched to a grown window is
        // the whole-window-cover bug.
        for &(w, h) in &[
            (1, 1),
            (2, 2),
            (3, 3),
            (4, 4),
            (5, 5),
            (6, 6),
            (4, 100),
            (100, 4),
            (1, 80),
            (80, 1),
            (7, 7),
            (10, 10),
            (100, 80),
            (800, 600),
            (801, 601),
        ] {
            for bw in [1.0f32, 2.0, 4.0] {
                for radius in [0.0f32, 8.0, 18.0, 100.0] {
                    let pixels = build_border_pixels(
                        w,
                        h,
                        CornerRadius::uniform(radius),
                        bw,
                        [1.0, 0.0, 0.0],
                        1.0,
                        &[],
                        0.0,
                    );
                    assert_eq!(pixels.len(), (w * h * 4) as usize, "{w}x{h}");
                    let centre = pixels[((h / 2) * w + w / 2) as usize * 4 + 3];
                    assert_eq!(centre, 0, "{w}x{h} bw={bw} r={radius} centre filled");
                    if w > 4 && h > 4 && (w as f32) > 2.0 * bw + 2.0 && (h as f32) > 2.0 * bw + 2.0 {
                        let alpha = |x: i32, y: i32| {
                            pixels[(y * w + x) as usize * 4 + 3]
                        };
                        assert!(
                            alpha(0, h / 2) > 100,
                            "{w}x{h} bw={bw} r={radius} left ring {}",
                            alpha(0, h / 2)
                        );
                    }
                }
            }
        }
    }
}
