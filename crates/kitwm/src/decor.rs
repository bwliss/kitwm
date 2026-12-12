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
use smithay::utils::{Buffer, Point, Size, Transform};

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

/// Lightweight (radius, opacity, game_mode) resolution for per-frame
/// draw paths: same merge order as `effective`, no style/gradient clones.
pub fn effective_light(settings: &Settings, client: &ClientEntry) -> (i32, f32, bool) {
    let appearance = &settings.appearance;
    let mut radius = appearance.border_radius;
    if client.maximized && appearance.maximized.radius_enabled {
        radius = appearance.maximized.radius;
    }
    let mut opacity = 1.0f32;
    let mut game_mode = client.game_mode;
    let mut layers: Vec<&WindowStyle> = vec![&client.style];
    if client.maximized {
        layers.push(&client.maximized_style);
    }
    if client.fullscreen {
        layers.push(&client.fullscreen_style);
    }
    layers.push(&client.hover_style);
    layers.push(&client.transient_style);
    for layer in layers {
        if let Some(r) = layer.border_radius {
            radius = r;
        }
        if let Some(o) = layer.opacity {
            opacity = o;
        }
        if let Some(g) = layer.game_mode {
            game_mode = g;
        }
    }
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
    let mut key = effective.key(sil.size.w, sil.size.h, focused, &client.style) ^ 0x51ed_2701;
    key ^= (settings.titlebar.radius.max(0) as u64) << 8;
    key ^= u64::from(attached_bar) << 1;
    if client.shadow_key == Some(key) {
        return client.shadow.as_ref();
    }
    // Resize-drag hysteresis: while the size keeps changing, rebuild at
    // most every ~120ms and stretch the cached shadow in between. The
    // settled size always rebuilds (stable = same size seen twice).
    let mut style_key = effective.key(0, 0, focused, &client.style) ^ 0x51ed_2701;
    style_key ^= (settings.titlebar.radius.max(0) as u64) << 8;
    style_key ^= u64::from(attached_bar) << 1;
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
    let width = (sil.size.w / scale).max(1) as u32;
    let height = (sil.size.h / scale).max(1) as u32;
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
    // Subtract the window silhouette: the mask interior is solid, which
    // leaks through translucent titlebars, client shadow margins and
    // rounded-corner cutouts as an interior dark ring. Exterior alpha
    // (outside the hole) is unchanged.
    let (hole_x, hole_y, hole_w, hole_h, hole_radius) = {
        let frame = client.frame.as_ref().expect("frame checked above");
        let hole = if attached_bar { frame.outer() } else { content };
        let scale_f = scale as f32;
        let top_r = if attached_bar {
            settings.titlebar.radius.max(0)
        } else {
            effective.radius.max(0)
        };
        (
            (hole.loc.x - content.loc.x) as f32 / scale_f,
            (hole.loc.y - content.loc.y) as f32 / scale_f,
            hole.size.w as f32 / scale_f,
            hole.size.h as f32 / scale_f,
            CornerRadius {
                top_left: top_r as f32 / scale_f,
                top_right: top_r as f32 / scale_f,
                bottom_right: effective.radius.max(0) as f32 / scale_f,
                bottom_left: effective.radius.max(0) as f32 / scale_f,
            },
        )
    };
    let (mask_off_x, mask_off_y) = shadow.offset();
    let mask_w = mask.width() as i32;
    let max_hole_r = hole_radius
        .top_left
        .max(hole_radius.top_right)
        .max(hole_radius.bottom_right)
        .max(hole_radius.bottom_left);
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
        let sx = (mx + mask_off_x) as f32 - hole_x;
        let sy = (my + mask_off_y) as f32 - hole_y;
        // deep inside / far outside need no coverage call
        let keep = if sx > max_hole_r
            && sy > max_hole_r
            && sx < hole_w - max_hole_r
            && sy < hole_h - max_hole_r
        {
            0.0
        } else if sx < -1.0 || sy < -1.0 || sx > hole_w + 1.0 || sy > hole_h + 1.0 {
            1.0
        } else {
            let hole =
                copland::rounded_rect_coverage(sx + 0.5, sy + 0.5, hole_w, hole_h, hole_radius, 1.0);
            1.0 - hole.clamp(0.0, 1.0)
        };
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
