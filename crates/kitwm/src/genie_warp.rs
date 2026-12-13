//! Pure warp math for the genie minimize/restore frame transform.
//!
//! This module owns the geometry only: given a source rectangle, a dock
//! point, and an already-eased progress value, it produces the sheet-fold
//! warp grid a native mesh draw would consume. It has no rendering state,
//! no clock, and no settings access, so the same profile can drive the
//! current shader path's replacement later without duplicating math.
//!
//! # Sheet-fold profile
//!
//! The grid has `(segs + 1) x (segs + 1)` vertices in row-major order
//! (top row first, left to right within a row). For vertex `(i, j)`:
//!
//! * `u = j / segs` — row parameter, `0` at the top edge, `1` at the bottom.
//! * `v = i / segs` — column parameter, `0` at the left edge, `1` at the right.
//!
//! The sheet is a shrinking band whose top edge travels to the dock point
//! with a lag, so the window folds from its top edge while the bottom
//! edge is gathered up into it:
//!
//! ```text
//! top_travel(p) = p ^ (1 + ROW_LAG_EXPONENT)          (p^2.5: lags p)
//! top_y(p)      = lerp(from.y, dock.y, top_travel(p))
//! band_h(p)     = from.h * (1 - p)
//! band_w(p)     = from.w * (1 - p)
//! centre_x(p)   = lerp(from.x + from.w / 2, dock.x, p)
//! row_pos(u, p) = u + FOLD_BUMP * sin(pi * p) * u * (1 - u)
//! y(u)          = top_y(p) + row_pos(u, p) * band_h(p)
//! x(u, v)       = centre_x(p) + (v - 0.5) * band_w(p) + bow(u, p)
//! bow(u, p)     = sin(pi * u) * sin(pi * p) * SAG_FRACTION * band_w(p)
//!                 (signed toward the dock side, zero on both edges)
//! ```
//!
//! Interior rows are displaced toward the bottom of the band mid-flight
//! (`row_pos` peaks at half progress), so material gathers toward the
//! leading/bottom edge instead of stretching uniformly — the fold. The
//! top edge moves less than the bottom rows collapse: at half progress
//! the top edge has travelled only `0.5^2.5` of the way to the dock while
//! the band has already shrunk to half height, i.e. the bottom edge has
//! been pulled most of the way up to meet it.
//!
//! Two properties are exact by construction, not just empirically:
//!
//! * Area is monotonic: the band area is `from.w * from.h * (1 - p)^2`,
//!   the row remap is strictly increasing in `u` (`FOLD_BUMP < 1` keeps
//!   its derivative positive), and the lateral bow only translates whole
//!   rows sideways, which preserves quad area. Total grid area therefore
//!   shrinks monotonically to `0` at `p = 1` for any dock position.
//! * Endpoints are exact: at `p = 0` the band is the source rect, the
//!   remap and bow vanish, and the grid is the identity; at `p = 1` the
//!   band has zero height and width on the dock point and every vertex
//!   is the dock point.
//!
//! The bow is lateral (x) rather than vertical on purpose: a vertical
//! bow is what broke area monotonicity in a per-row-lerp draft (rows
//! between the lagging top and leading bottom stretched apart when the
//! dock was far away). The vertical fold is carried by `row_pos` here;
//! the shader's own side curve handles lateral bending for the texture
//! path, and this bow keeps the grid in the same family.
//!
//! # Contract
//!
//! * `progress` is the caller's eased value; this module never eases. It
//!   is clamped to `[0, 1]`, and non-finite progress is treated as `0`
//!   (identity) rather than poisoning the grid with NaNs.
//! * Negative rect extents clamp to `0`; a non-finite dock point falls
//!   back to the source rect centre. Finite dock coordinates are clamped
//!   to a generous screen-coordinate range so the `f32` cast cannot
//!   overflow to infinity.
//! * `segs = 0` is treated as `1` (a single quad, the minimal grid).

use crate::rules::layout_semantics::IRect;

/// A rectangle in float coordinates: `(x, y, w, h)`.
pub type RectF = (f64, f64, f64, f64);

/// Extra exponent applied to the top edge's travel: the top edge covers
/// `p^(1 + ROW_LAG_EXPONENT)` of the distance to the dock, lagging the
/// band's own `(1 - p)` shrink.
pub const ROW_LAG_EXPONENT: f64 = 1.5;

/// Peak displacement of interior rows toward the bottom of the band, as a
/// fraction of the row parameter range. Must stay below `1` so the row
/// remap remains strictly increasing.
pub const FOLD_BUMP: f64 = 0.35;

/// Peak lateral bow of interior rows, as a fraction of the band width.
pub const SAG_FRACTION: f64 = 0.06;

/// Clamps `value` to `[0, 1]`; non-finite input becomes `0`.
fn clamp01(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Linear interpolation with `t` clamped to `[0, 1]` (non-finite `t` is 0).
#[must_use]
pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * clamp01(t)
}

/// Linearly interpolates each component of two float rects by `t`
/// (clamped to `[0, 1]`). Non-finite components are treated as `0` so a
/// poisoned input degrades to a degenerate rect instead of NaNs.
#[must_use]
pub fn lerp_rect_f(from: RectF, to: RectF, t: f64) -> RectF {
    let t = clamp01(t);
    let clean = |v: f64| if v.is_finite() { v } else { 0.0 };
    (
        lerp(clean(from.0), clean(to.0), t),
        lerp(clean(from.1), clean(to.1), t),
        lerp(clean(from.2).max(0.0), clean(to.2).max(0.0), t),
        lerp(clean(from.3).max(0.0), clean(to.3).max(0.0), t),
    )
}

/// Linearly interpolates between two integer rects by `t` (clamped to
/// `[0, 1]`), returning float coordinates. Negative source/target extents
/// clamp to `0`.
#[must_use]
pub fn lerp_rect(from: IRect, to: IRect, t: f64) -> RectF {
    let t = clamp01(t);
    let extent = |a: i32, b: i32| lerp(f64::from(a.max(0)), f64::from(b.max(0)), t);
    (
        lerp(f64::from(from.x), f64::from(to.x), t),
        lerp(f64::from(from.y), f64::from(to.y), t),
        extent(from.w, to.w),
        extent(from.h, to.h),
    )
}

/// The fold amount for an already-eased `progress`: the clamped value
/// itself. Exists so callers have one named place where "how folded is
/// the sheet" is defined, separate from any easing curve.
#[must_use]
pub fn fold_amount(progress: f64) -> f64 {
    clamp01(progress)
}

/// Fraction of the way the top edge has travelled to the dock at eased
/// `progress`: `p^(1 + ROW_LAG_EXPONENT)`, lagging the band shrink.
#[must_use]
pub fn top_travel(progress: f64) -> f64 {
    let p = clamp01(progress);
    if p <= 0.0 {
        return 0.0;
    }
    if p >= 1.0 {
        return 1.0;
    }
    p.powf(1.0 + ROW_LAG_EXPONENT)
}

/// Position of row `row_t` (`0` = top, `1` = bottom) within the band at
/// eased `progress`: the identity remap plus a mid-flight displacement
/// toward the bottom of the band. Always in `[0, 1]`, strictly increasing
/// in `row_t`, and the identity at both endpoints and both edges.
#[must_use]
pub fn row_profile(row_t: f64, progress: f64) -> f64 {
    let p = clamp01(progress);
    let u = clamp01(row_t);
    if p <= 0.0 || p >= 1.0 || u <= 0.0 || u >= 1.0 {
        return u;
    }
    clamp01(u + FOLD_BUMP * (std::f64::consts::PI * p).sin() * u * (1.0 - u))
}

/// Lateral bow magnitude for row `row_t` at eased `progress` given the
/// current band `width`: zero on both edges and at both endpoints, peak
/// mid-row/mid-flight. Callers sign it toward the dock side.
#[must_use]
pub fn sag_offset(row_t: f64, progress: f64, width: f64) -> f64 {
    let p = clamp01(progress);
    let u = clamp01(row_t);
    if p <= 0.0 || p >= 1.0 || u <= 0.0 || u >= 1.0 || !(width > 0.0) {
        return 0.0;
    }
    (std::f64::consts::PI * u).sin() * (std::f64::consts::PI * p).sin() * SAG_FRACTION * width
}

/// Builds the warp grid for folding `from` into the dock point
/// `to_point` at already-eased `progress` (see module docs for the
/// profile). Returns `(segs + 1)^2` vertices in row-major order; `segs`
/// is clamped to at least `1`.
#[must_use]
pub fn warp_grid(from: IRect, to_point: (f64, f64), progress: f64, segs: usize) -> Vec<[f32; 2]> {
    let segs = segs.max(1);
    let x = f64::from(from.x);
    let y = f64::from(from.y);
    let w = f64::from(from.w.max(0));
    let h = f64::from(from.h.max(0));
    // Screen coordinates fit comfortably in this range; clamping keeps the
    // f32 cast finite for absurd finite inputs.
    const LIMIT: f64 = 1_000_000_000.0;
    let dock = if to_point.0.is_finite() && to_point.1.is_finite() {
        (
            to_point.0.clamp(-LIMIT, LIMIT),
            to_point.1.clamp(-LIMIT, LIMIT),
        )
    } else {
        (x + w * 0.5, y + h * 0.5)
    };
    let p = clamp01(progress);
    let top_y = lerp(y, dock.1, top_travel(p));
    let band_h = h * (1.0 - p);
    let band_w = w * (1.0 - p);
    let centre_x = lerp(x + w * 0.5, dock.0, p);
    let bow_sign = if dock.0 > x + w * 0.5 {
        1.0
    } else if dock.0 < x + w * 0.5 {
        -1.0
    } else {
        0.0
    };
    let steps = segs as f64;
    let mut grid = Vec::with_capacity((segs + 1) * (segs + 1));
    for row in 0..=segs {
        let u = f64::from(row as u32) / steps;
        let vy = top_y + row_profile(u, p) * band_h;
        let bow = bow_sign * sag_offset(u, p, band_w);
        for col in 0..=segs {
            let v = f64::from(col as u32) / steps;
            let (vx, vy) = if p <= 0.0 {
                (x + v * w, y + u * h)
            } else if p >= 1.0 {
                dock
            } else {
                (centre_x + (v - 0.5) * band_w + bow, vy)
            };
            grid.push([vx as f32, vy as f32]);
        }
    }
    grid
}

/// Parameters of the original genie fragment shader, ported to a
/// forward warp so the mesh path renders the identical fold.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GenieShaderParams {
    /// Lead fraction: top rows start collapsing immediately.
    pub lead: f64,
    /// Trail fraction: bottom rows start later.
    pub trail: f64,
    /// Icon absorb fraction: collapse band ends this far into the icon.
    pub absorb: f64,
    /// Side curve amount.
    pub curvature: f64,
}

fn smooth01(v: f64) -> f64 {
    let v = clamp01(v);
    v * v * (3.0 - 2.0 * v)
}

fn side_curve(t: f64, c1: f64, c2: f64) -> f64 {
    let mt = 1.0 - t;
    3.0 * mt * mt * t * c1 + 3.0 * mt * t * t * c2 + t * t * t
}

/// Forward mesh equivalent of the genie fragment shader: every grid
/// vertex is the screen position the shader would sample that source
/// point from, so rasterizing the grid reproduces the shader's warp
/// (same lead/trail/absorb/curvature semantics, same collapse point
/// at `icon_ry + absorb * icon_h`). Coordinates are absolute logical
/// pixels (frame space), row-major `(segs+1)^2` like [`warp_grid`].
#[must_use]
pub fn warp_grid_shader(
    from: IRect,
    icon: IRect,
    progress: f64,
    segs: usize,
    params: &GenieShaderParams,
) -> Vec<[f32; 2]> {
    let segs = segs.max(1);
    let fw = f64::from(from.w.max(0));
    let fh = f64::from(from.h.max(0));
    let p = clamp01(progress);
    let lead = params.lead.clamp(0.001, 1.0);
    let trail = params.trail.clamp(0.0, 0.999);
    let absorb = params.absorb.clamp(0.0, 1.0);
    let curvature = params.curvature.clamp(0.0, 1.0);
    let s_lead = smooth01(p / lead.max(0.001));
    let s_trail = smooth01((p - trail) / (1.0 - trail).max(0.001));
    let c1 = 0.04 + 0.10 * (1.0 - curvature);
    let c2 = 0.55 + (0.24 - 0.55) * curvature;
    // f64 subtraction: i32 first would overflow-panic in debug builds
    // on absurd coordinates.
    let icon_rx = f64::from(icon.x) - f64::from(from.x);
    let icon_ry = f64::from(icon.y) - f64::from(from.y);
    let b_end = icon_ry + absorb * f64::from(icon.h.max(0));
    let b_lead = fh + (b_end - fh) * s_lead;
    let b_trail = b_end * s_trail;
    let span = b_lead - b_trail;
    let depth = icon_ry.max(1.0);
    let steps = segs as f64;
    let mut grid = Vec::with_capacity((segs + 1) * (segs + 1));
    for row in 0..=segs {
        let u = f64::from(row as u32) / steps;
        // The pinch is a function of the row's DESTINATION position in
        // the original shader (tau = dest_y / depth). Evaluating it at
        // the source offset instead made the funnel never actually
        // narrow: the leading edge reached the dock still at full
        // window width.
        let y_rel = b_trail + u * span;
        let tau = clamp01(y_rel / depth);
        let curve = side_curve(tau, c1, c2) * s_lead;
        let a0 = icon_rx * curve;
        let a1 = fw + (icon_rx + f64::from(icon.w.max(0)) - fw) * curve;
        let width = a1 - a0;
        let sy = f64::from(from.y) + y_rel;
        for col in 0..=segs {
            let v = f64::from(col as u32) / steps;
            let (vx, vy) = if p <= 0.0 {
                (f64::from(from.x) + v * fw, f64::from(from.y) + u * fh)
            } else {
                (f64::from(from.x) + a0 + v * width, sy)
            };
            grid.push([vx as f32, vy as f32]);
        }
    }
    grid
}

/// Global alpha factor of the shader's tail fade at progress `p`:
/// `1 - smoothstep(1 - tail_fade, 1, p)`.
#[must_use]
pub fn tail_alpha(progress: f64, tail_fade: f64) -> f64 {
    let p = clamp01(progress);
    let tf = tail_fade.clamp(0.0, 1.0);
    let start = 1.0 - tf;
    if start >= 1.0 {
        return 1.0;
    }
    1.0 - smooth01((p - start) / (1.0 - start).max(0.001))
}

/// Total area covered by the grid's quads (sum of absolute quad areas),
/// for `segs` used to build it. Returns `0` when the vertex count does
/// not match `(segs + 1)^2`.
#[must_use]
pub fn grid_area(vertices: &[[f32; 2]], segs: usize) -> f64 {
    let segs = segs.max(1);
    let stride = segs + 1;
    if vertices.len() != stride * stride {
        return 0.0;
    }
    let quad_area = |a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]| -> f64 {
        // Shoelace over the quad (a, b, c, d in ring order).
        let pts = [a, b, c, d];
        let mut sum = 0.0f64;
        for k in 0..4 {
            let (x1, y1) = (f64::from(pts[k][0]), f64::from(pts[k][1]));
            let (x2, y2) = (f64::from(pts[(k + 1) % 4][0]), f64::from(pts[(k + 1) % 4][1]));
            sum += x1 * y2 - x2 * y1;
        }
        (sum * 0.5).abs()
    };
    let mut total = 0.0;
    for row in 0..segs {
        for col in 0..segs {
            let idx = row * stride + col;
            total += quad_area(
                vertices[idx],
                vertices[idx + 1],
                vertices[idx + stride + 1],
                vertices[idx + stride],
            );
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect() -> IRect {
        IRect::new(10, 20, 200, 100)
    }

    fn assert_finite(grid: &[[f32; 2]]) {
        assert!(
            grid.iter().all(|v| v[0].is_finite() && v[1].is_finite()),
            "non-finite vertex in {grid:?}"
        );
    }

    fn assert_close(a: f64, b: f64, eps: f64) {
        assert!((a - b).abs() <= eps, "{a} != {b} within {eps}");
    }

    #[test]
    fn progress_zero_is_identity() {
        let from = rect();
        let grid = warp_grid(from, (500.0, 900.0), 0.0, 4);
        assert_eq!(grid.len(), 25);
        for (index, vertex) in grid.iter().enumerate() {
            let row = index / 5;
            let col = index % 5;
            let expect_x = 10.0 + f64::from(col as u32) * 200.0 / 4.0;
            let expect_y = 20.0 + f64::from(row as u32) * 100.0 / 4.0;
            assert_close(f64::from(vertex[0]), expect_x, 1e-4);
            assert_close(f64::from(vertex[1]), expect_y, 1e-4);
        }
        // Corners are the rect corners exactly.
        assert_eq!(grid[0], [10.0, 20.0]);
        assert_eq!(grid[4], [210.0, 20.0]);
        assert_eq!(grid[20], [10.0, 120.0]);
        assert_eq!(grid[24], [210.0, 120.0]);
    }

    #[test]
    fn progress_one_collapses_to_dock_point() {
        let grid = warp_grid(rect(), (500.0, 900.0), 1.0, 4);
        assert!(
            grid.iter().all(|v| *v == [500.0, 900.0]),
            "all vertices on the dock point, got {grid:?}"
        );
        assert_eq!(grid_area(&grid, 4), 0.0);
    }

    #[test]
    fn collapse_is_monotonic() {
        for dock in [(150.0, 600.0), (150.0, -300.0), (900.0, 120.0), (110.0, 300.0)] {
            let mut previous = f64::INFINITY;
            for step in 0..=20 {
                let p = f64::from(step) / 20.0;
                let grid = warp_grid(rect(), dock, p, 8);
                let area = grid_area(&grid, 8);
                assert!(
                    area <= previous + 1e-6,
                    "area grew at p={p} for dock {dock:?}: {previous} -> {area}"
                );
                previous = area;
            }
            assert_eq!(previous, 0.0, "fully collapsed at p=1 for dock {dock:?}");
            // Area follows the band exactly: wh * (1 - p)^2.
            let mid = warp_grid(rect(), dock, 0.5, 8);
            assert_close(grid_area(&mid, 8), 200.0 * 100.0 * 0.25, 1e-3);
        }
    }

    #[test]
    fn top_edge_lags_and_rows_gather_toward_bottom() {
        // Top edge travel lags linear progress mid-flight...
        assert!(top_travel(0.5) < 0.5);
        assert_eq!(top_travel(0.5), 0.5f64.powf(2.5));
        assert_eq!(top_travel(0.0), 0.0);
        assert_eq!(top_travel(1.0), 1.0);
        // ...while interior rows are displaced toward the bottom of the band.
        assert!(row_profile(0.5, 0.5) > 0.5);
        assert_close(row_profile(0.5, 0.5), 0.5 + FOLD_BUMP * 0.25, 1e-12);
        for u in [0.0, 0.25, 0.5, 0.75, 1.0] {
            assert_eq!(row_profile(u, 0.0), u);
            assert_eq!(row_profile(u, 1.0), u);
        }
        assert_eq!(row_profile(0.0, 0.5), 0.0);
        assert_eq!(row_profile(1.0, 0.5), 1.0);
        // Strictly increasing in u at every progress (no row inversions).
        for step in 0..=10 {
            let p = f64::from(step) / 10.0;
            let mut previous = -1.0f64;
            for row in 0..=20 {
                let u = f64::from(row) / 20.0;
                let profile = row_profile(u, p);
                assert!(profile > previous, "row_profile not increasing at p={p} u={u}");
                previous = profile;
            }
        }
        // In the grid: at p=0.5 the top edge is less than halfway to the
        // dock and the band is half height, so the bottom edge has been
        // pulled up toward the top edge (the fold gathers from below).
        let grid = warp_grid(rect(), (110.0, 300.0), 0.5, 4);
        let top_y = f64::from(grid[0][1]);
        let bottom_y = f64::from(grid[24][1]);
        assert!(top_y < 20.0 + 0.5 * 280.0, "top edge travelled too far: {top_y}");
        assert_close(f64::from(bottom_y - top_y), 50.0, 1e-4);
    }

    #[test]
    fn sag_bows_interior_only_mid_flight() {
        assert_close(sag_offset(0.5, 0.5, 100.0), SAG_FRACTION * 100.0, 1e-9);
        assert_eq!(sag_offset(0.0, 0.5, 100.0), 0.0);
        assert_eq!(sag_offset(1.0, 0.5, 100.0), 0.0);
        assert_eq!(sag_offset(0.5, 0.0, 100.0), 0.0);
        assert_eq!(sag_offset(0.5, 1.0, 100.0), 0.0);
        assert_eq!(sag_offset(0.5, 0.5, 0.0), 0.0);
        assert_eq!(sag_offset(0.5, 0.5, f64::NAN), 0.0);
    }

    #[test]
    fn no_nan_at_extremes_or_degenerate_inputs() {
        let rects = [
            IRect::new(0, 0, 0, 0),
            IRect::new(5, 5, 0, 10),
            IRect::new(5, 5, 10, 0),
            IRect::new(5, 5, -10, -20),
            rect(),
        ];
        let progresses = [0.0, 1.0, -1.0, 2.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        let docks = [(0.0, 0.0), (500.0, 900.0), (f64::NAN, f64::NAN), (f64::INFINITY, 0.0)];
        for from in rects {
            for p in progresses {
                for dock in docks {
                    assert_finite(&warp_grid(from, dock, p, 3));
                }
            }
        }
        // Out-of-range progress clamps to the endpoints.
        assert_eq!(
            warp_grid(rect(), (500.0, 900.0), 2.0, 2),
            warp_grid(rect(), (500.0, 900.0), 1.0, 2)
        );
        assert_eq!(
            warp_grid(rect(), (500.0, 900.0), -1.0, 2),
            warp_grid(rect(), (500.0, 900.0), 0.0, 2)
        );
        assert_eq!(
            warp_grid(rect(), (500.0, 900.0), f64::NAN, 2),
            warp_grid(rect(), (500.0, 900.0), 0.0, 2)
        );
    }

    #[test]
    fn minimal_grid_is_sane() {
        // segs = 1: single quad, four corners.
        let grid = warp_grid(rect(), (500.0, 900.0), 0.0, 1);
        assert_eq!(grid.len(), 4);
        assert_eq!(grid, vec![[10.0, 20.0], [210.0, 20.0], [10.0, 120.0], [210.0, 120.0]]);
        let collapsed = warp_grid(rect(), (500.0, 900.0), 1.0, 1);
        assert!(collapsed.iter().all(|v| *v == [500.0, 900.0]));
        // segs = 0 clamps to the minimal grid instead of dividing by zero.
        assert_eq!(warp_grid(rect(), (500.0, 900.0), 0.5, 0).len(), 4);
        assert_finite(&warp_grid(rect(), (500.0, 900.0), 0.5, 0));
    }

    #[test]
    fn lerp_rect_endpoints_and_clamping() {
        let from = IRect::new(10, 20, 200, 100);
        let to = IRect::new(110, 220, 0, 0);
        assert_eq!(lerp_rect(from, to, 0.0), (10.0, 20.0, 200.0, 100.0));
        assert_eq!(lerp_rect(from, to, 1.0), (110.0, 220.0, 0.0, 0.0));
        assert_eq!(lerp_rect(from, to, 0.5), (60.0, 120.0, 100.0, 50.0));
        assert_eq!(lerp_rect(from, to, -3.0), lerp_rect(from, to, 0.0));
        assert_eq!(lerp_rect(from, to, 3.0), lerp_rect(from, to, 1.0));
        assert_eq!(lerp_rect(from, to, f64::NAN), lerp_rect(from, to, 0.0));
        assert_eq!(
            lerp_rect_f((0.0, 0.0, 10.0, 10.0), (10.0, 20.0, 0.0, 0.0), 0.5),
            (5.0, 10.0, 5.0, 5.0)
        );
    }

    #[test]
    fn fold_amount_clamps() {
        assert_eq!(fold_amount(0.25), 0.25);
        assert_eq!(fold_amount(-1.0), 0.0);
        assert_eq!(fold_amount(2.0), 1.0);
        assert_eq!(fold_amount(f64::NAN), 0.0);
    }
    #[test]
    fn shader_warp_identity_at_zero() {
        let from = rect();
        let icon = IRect::new(500, 900, 56, 56);
        let params = GenieShaderParams { lead: 0.58, trail: 0.38, absorb: 0.60, curvature: 0.85 };
        let grid = warp_grid_shader(from, icon, 0.0, 4, &params);
        assert_eq!(grid.len(), 25);
        assert_close(f64::from(grid[0][0]), 10.0, 1e-3);
        assert_close(f64::from(grid[0][1]), 20.0, 1e-3);
        assert_close(f64::from(grid[24][0]), 210.0, 1e-3);
        assert_close(f64::from(grid[24][1]), 120.0, 1e-3);
    }

    #[test]
    fn shader_warp_collapses_to_absorb_band() {
        let from = rect();
        let icon = IRect::new(500, 900, 56, 56);
        let params = GenieShaderParams { lead: 0.58, trail: 0.38, absorb: 0.60, curvature: 0.85 };
        let grid = warp_grid_shader(from, icon, 1.0, 4, &params);
        // b_end = icon_ry + absorb*icon_h = 880 + 0.6*56 = 913.6 (frame-rel)
        for vertex in &grid {
            assert_close(f64::from(vertex[1]), 20.0 + 913.6, 0.01);
        }
        assert_finite(&grid);
    }

    #[test]
    fn shader_warp_rows_stay_ordered_midflight() {
        let from = rect();
        let icon = IRect::new(60, 400, 56, 56);
        let params = GenieShaderParams { lead: 0.58, trail: 0.38, absorb: 0.60, curvature: 0.85 };
        for p in [0.25, 0.5, 0.75] {
            let grid = warp_grid_shader(from, icon, p, 8, &params);
            let stride = 9;
            for row in 0..8 {
                let y0 = f64::from(grid[row * stride][1]);
                let y1 = f64::from(grid[(row + 1) * stride][1]);
                assert!(y1 >= y0 - 1e-3, "p={p} row {row}: {y1} < {y0}");
            }
            assert_finite(&grid);
        }
    }

    #[test]
    fn tail_alpha_endpoints() {
        assert_close(tail_alpha(0.0, 0.28), 1.0, 1e-9);
        assert_close(tail_alpha(0.5, 0.28), 1.0, 1e-9);
        assert_close(tail_alpha(1.0, 0.28), 0.0, 1e-9);
        assert_close(tail_alpha(1.0, 0.0), 1.0, 1e-9);
    }

}
