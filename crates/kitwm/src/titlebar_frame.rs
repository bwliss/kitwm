//! Titlebar frame geometry: one window box, planned once.
//!
//! The window frame is a single outer rect. An attached bar occupies
//! the top strip inside it and the content sits below; a detached bar
//! hangs above the content box (Kit's floating-window stacking); a
//! hidden bar (fullscreen auto-hide) leaves the content unreflowed and
//! only reserves an overlay strip at the top where the hover-reveal
//! bar draws over the content. The border ring follows the outer box
//! and the shadow silhouette covers bar + content, so no draw site
//! re-derives bar offsets from the content rect any more.
//!
//! All rects are logical pixels. Corner radii are `[tl, tr, br, bl]`
//! (the order `titlebar::rounded_sdf` and `decor::build_border_pixels`
//! already use), each fitted to its rect the way `rounded_sdf` fits
//! them: clamped to half the smaller dimension, non-finite or negative
//! values to 0.
//!
//! Caller conventions (what the integration passes in):
//! * `outer` is the full window box for attached and hidden bars. For
//!   a detached bar it is the content box; the bar expands upward from
//!   it (the caller keeps the work-area clamp, today
//!   `state.rs` floating arrange).
//! * `outer_radii` carries the window's top radii in `[0]`/`[1]` (the
//!   titlebar radius while a bar is attached, per `decor::border_for`)
//!   and the content radii in `[2]`/`[3]`.
//! * `bar_height` is the reserved strip height (`titlebar::Style::
//!   reserved`, height + gap), matching how `state.rs` builds frames
//!   today. The bar texture itself still rasters at `Style::height`;
//!   draw sites stretch it over `bar_rect`.
//! * `bar_visible` is the effective visibility after fullscreen
//!   auto-hide state, not the raw titlebar-enabled flag.
//! * `scale` is carried for API parity with the rasterizer; the plan
//!   is scale-invariant because every rect is logical.
//!
//! This module owns its [`IRect`] rather than reusing
//! `rules::layout_semantics::IRect` (tiling-internal) or smithay's
//! `Rectangle` (what `view::WindowFrame` stores); [`IRect::from_smithay`]
//! / [`IRect::to_smithay`] convert at the integration seam. If a shared
//! `window_frame` module lands, this type folds into it.

use smithay::utils::{Logical, Rectangle};

/// An integer rectangle in logical pixels.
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

    /// Converts from the frame rect `view::WindowFrame` stores.
    #[must_use]
    pub fn from_smithay(rect: Rectangle<i32, Logical>) -> Self {
        Self::new(rect.loc.x, rect.loc.y, rect.size.w, rect.size.h)
    }

    /// Converts to the frame rect `view::WindowFrame` stores.
    #[must_use]
    pub fn to_smithay(self) -> Rectangle<i32, Logical> {
        Rectangle::new((self.x, self.y).into(), (self.w, self.h).into())
    }

    /// Right edge (exclusive).
    #[must_use]
    pub const fn right(&self) -> i32 {
        self.x.saturating_add(self.w)
    }

    /// Bottom edge (exclusive).
    #[must_use]
    pub const fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h)
    }

    /// Smallest rect containing both inputs (sizes clamped to >= 1,
    /// matching `WindowFrame::outer`).
    #[must_use]
    pub fn union(a: Self, b: Self) -> Self {
        let min_x = a.x.min(b.x);
        let min_y = a.y.min(b.y);
        let max_x = a.right().max(b.right());
        let max_y = a.bottom().max(b.bottom());
        Self::new(min_x, min_y, (max_x - min_x).max(1), (max_y - min_y).max(1))
    }
}

/// Inputs to [`plan_titlebar_frame`]. See the module docs for the
/// per-mode meaning of `outer`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitlebarFrameInput {
    /// The window box (full box, or the content box when detached).
    pub outer: IRect,
    /// Whether the bar touches the content (`titlebar::Style::attached`).
    pub attached: bool,
    /// Effective bar visibility, after fullscreen auto-hide state.
    pub bar_visible: bool,
    /// Reserved strip height in logical pixels (`Style::reserved`).
    pub bar_height: i32,
    /// Window corner radii `[tl, tr, br, bl]`.
    pub outer_radii: [f32; 4],
    /// Junction radius where an attached bar meets the content sides.
    pub bar_bottom_radius: f32,
    /// Border ring width in logical pixels (negative treated as 0).
    pub border_width: i32,
    /// Output scale; the logical plan does not depend on it.
    pub scale: f64,
}

/// The planned frame: every rect a draw site needs, derived once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitlebarFrame {
    /// Bar rect inside the window box (attached), above it
    /// (detached), or `None` when hidden / zero-height.
    pub bar_rect: Option<IRect>,
    /// Content rect: below the bar (attached) or the full box
    /// (detached, hidden).
    pub content_rect: IRect,
    /// Border ring rect: always the outer box.
    pub border_rect: IRect,
    /// Shadow silhouette: the union of bar and content (the outer box
    /// for attached/hidden, the upward-expanded box for detached).
    pub shadow_rect: IRect,
    /// Where a hidden bar draws when revealed (fullscreen hover):
    /// the top strip inside the outer box, over the content.
    /// `None` while a bar rect is planned in the layout.
    pub bar_overlay_rect: Option<IRect>,
    /// Content corner radii `[tl, tr, br, bl]`, fitted to `content_rect`.
    pub content_radii: [f32; 4],
    /// Bar corner radii `[tl, tr, br, bl]`, fitted to `bar_rect`
    /// (all 0 when there is no bar).
    pub bar_radii: [f32; 4],
    /// Overlay corner radii: outer top radii, square bottoms.
    pub bar_overlay_radii: [f32; 4],
    /// Border ring inner radii: per corner
    /// `max(0, outer_radius - border_width)`, fitted to the ring hole
    /// (the semantics `decor::build_border_pixels` rasters).
    pub border_radii_inset: [f32; 4],
}

/// Fits radii to a rect the way `titlebar::rounded_sdf` clamps them:
/// to half the smaller dimension; non-finite/negative become 0.
fn fit_radii(radii: [f32; 4], w: i32, h: i32) -> [f32; 4] {
    let max_r = w.min(h).max(0) as f32 * 0.5;
    radii.map(|r| {
        if r.is_finite() && r > 0.0 {
            r.min(max_r)
        } else {
            0.0
        }
    })
}

/// Plans the whole frame from one outer box. Pure arithmetic; hostile
/// inputs (negative sizes, `bar_height >= outer height`, non-finite
/// radii) clamp instead of panicking, and attached content always
/// keeps at least 1px.
#[must_use]
pub fn plan_titlebar_frame(input: &TitlebarFrameInput) -> TitlebarFrame {
    let outer = IRect::new(
        input.outer.x,
        input.outer.y,
        input.outer.w.max(1),
        input.outer.h.max(1),
    );
    let bar_h = input.bar_height.max(0);
    let bw = input.border_width.max(0);
    let outer_radii = fit_radii(input.outer_radii, outer.w, outer.h);
    let [otl, otr, obr, obl] = outer_radii;
    let junction = if input.bar_bottom_radius.is_finite() && input.bar_bottom_radius > 0.0 {
        input.bar_bottom_radius
    } else {
        0.0
    };

    let (bar_rect, content_rect, content_radii, bar_radii, overlay, overlay_radii) =
        if input.bar_visible && input.attached {
            // Bar inside the top of the outer box; content below it.
            // The strip is capped so the content keeps >= 1px (the
            // `reserved().min(h - 1)` rule in state.rs today).
            let eff_h = bar_h.min(outer.h - 1);
            if eff_h > 0 {
                let bar = IRect::new(outer.x, outer.y, outer.w, eff_h);
                let content = IRect::new(
                    outer.x,
                    outer.y.saturating_add(eff_h),
                    outer.w,
                    outer.h - eff_h,
                );
                (
                    Some(bar),
                    content,
                    fit_radii([junction, junction, obr, obl], content.w, content.h),
                    fit_radii([otl, otr, junction, junction], bar.w, bar.h),
                    None,
                    [0.0; 4],
                )
            } else {
                (None, outer, outer_radii, [0.0; 4], None, [0.0; 4])
            }
        } else if input.bar_visible {
            // Detached (floating): the outer box is the content box
            // and the bar expands upward from it — Kit's floating
            // stacking today. The bar texture uses the top radius on
            // all four corners (`Bar::update` detached radii).
            if bar_h > 0 {
                let bar = IRect::new(outer.x, outer.y.saturating_sub(bar_h), outer.w, bar_h);
                (
                    Some(bar),
                    outer,
                    outer_radii,
                    fit_radii([otl, otr, otl, otr], bar.w, bar.h),
                    None,
                    [0.0; 4],
                )
            } else {
                (None, outer, outer_radii, [0.0; 4], None, [0.0; 4])
            }
        } else {
            // Hidden (fullscreen auto-hide): content keeps the full
            // box — hiding must not reflow it. The reveal bar draws
            // over the top strip inside the box.
            let overlay_h = bar_h.min(outer.h);
            let (overlay, overlay_radii) = if overlay_h > 0 {
                let rect = IRect::new(outer.x, outer.y, outer.w, overlay_h);
                (Some(rect), fit_radii([otl, otr, 0.0, 0.0], rect.w, rect.h))
            } else {
                (None, [0.0; 4])
            };
            (None, outer, outer_radii, [0.0; 4], overlay, overlay_radii)
        };

    let shadow_rect = match bar_rect {
        Some(bar) => IRect::union(bar, content_rect),
        None => content_rect,
    };

    // Ring hole radii, mirroring decor::build_border_pixels: inset by
    // the border width per corner, clamped at 0, then fitted to the
    // hole. (The rasterizer additionally clamps the width itself so a
    // hole survives bad sizes; that stays in decor.rs.)
    let inner_w = outer.w - 2 * bw;
    let inner_h = outer.h - 2 * bw;
    let border_radii_inset = if inner_w > 0 && inner_h > 0 {
        let inset = outer_radii.map(|r| (r - bw as f32).max(0.0));
        fit_radii(inset, inner_w, inner_h)
    } else {
        [0.0; 4]
    };

    TitlebarFrame {
        bar_rect,
        content_rect,
        border_rect: outer,
        shadow_rect,
        bar_overlay_rect: overlay,
        content_radii,
        bar_radii,
        bar_overlay_radii: overlay_radii,
        border_radii_inset,
    }
}

/// Full silhouette including a detached bar hanging above the content
/// box. Equals `shadow_rect`; named for callers that need the union
/// explicitly (e.g. `border_include_titlebar` with a detached bar,
/// where `border_rect` stays the content box by definition).
#[must_use]
pub fn silhouette_rect(frame: &TitlebarFrame) -> IRect {
    frame.shadow_rect
}

/// Bar slide-in amount for the fullscreen hover reveal: 0 when fully
/// hidden, `bar_height` when fully shown, linear in eased
/// `progress` (the caller eases, today the 180ms bezier in
/// `scene::fullscreen_bar_slide`). Detached bars do not slide and
/// always return 0; note the current scene code slides the fullscreen
/// overlay bar regardless of `attached`, so wiring this in changes
/// detached-fullscreen behavior (see docs/titlebar-frame.md).
/// Convert with [`bar_slide_dy`] for the draw offset scene uses today
/// (0 shown, `-bar_height` hidden).
#[must_use]
pub fn bar_slide_offset(progress: f64, bar_height: i32, attached: bool) -> i32 {
    if !attached || !progress.is_finite() || progress <= 0.0 {
        return 0;
    }
    let bar_h = bar_height.max(0);
    (progress.min(1.0) * f64::from(bar_h)).round() as i32
}

/// Draw Y offset for a sliding bar relative to its shown position:
/// `bar_slide_offset(...) - bar_height` for attached bars (0 shown,
/// `-bar_height` hidden, the `fs_bar_slide` sign convention), and 0
/// for detached bars, which do not slide.
#[must_use]
pub fn bar_slide_dy(progress: f64, bar_height: i32, attached: bool) -> i32 {
    if !attached {
        return 0;
    }
    bar_slide_offset(progress, bar_height, attached) - bar_height.max(0)
}

/// Horizontal slot for the traffic-light cluster or the title,
/// mirroring `titlebar::Align`. Kit has no RTL mirroring: slot
/// alignment and `traffic_order` fully determine placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// Left edge (plus the slot padding).
    Left,
    /// Centered on the bar.
    Center,
    /// Right edge (minus the slot padding).
    Right,
}

/// Total width of the traffic-light cluster: `count` glyphs of
/// `glyph_size` with `spacing` between them (0 for no buttons).
/// Mirrors the box width `Bar::update` computes from the traffic
/// radius/gap (`diameter = glyph_size`).
#[must_use]
pub fn traffic_cluster_width(button_count: usize, glyph_size: i32, spacing: i32) -> i32 {
    if button_count == 0 {
        return 0;
    }
    let size = glyph_size.max(0);
    let gap = spacing.max(0);
    button_count as i32 * size + (button_count as i32 - 1) * gap
}

/// Left edge of the traffic-light cluster inside `bar_rect`, for
/// `slot` with `padding` inset from the bar edge (center ignores
/// padding). Mirrors `Bar::update`'s `traffic_left`.
#[must_use]
pub fn traffic_left(
    bar_rect: IRect,
    slot: Slot,
    button_count: usize,
    padding: i32,
    spacing: i32,
    glyph_size: i32,
) -> i32 {
    let box_w = traffic_cluster_width(button_count, glyph_size, spacing);
    match slot {
        Slot::Left => bar_rect.x.saturating_add(padding.max(0)),
        Slot::Center => bar_rect.x.saturating_add((bar_rect.w.max(0) - box_w) / 2),
        Slot::Right => bar_rect
            .x
            .saturating_add(bar_rect.w.max(0) - padding.max(0) - box_w),
    }
}

/// Glyph rects for the traffic lights, in output coordinates.
/// Glyphs are `glyph_size` squares, horizontally stepped by
/// `glyph_size + spacing`, and vertically centered on the bar (the
/// invariant `Bar::update` keeps with its float center; integer
/// division truncates toward zero, so an odd bar/glyph height
/// difference is off by at most half a pixel, matching the hit-rect
/// truncation in `Bar::update`). Rasterizers draw the circle/glyph
/// centered on each rect's center.
#[must_use]
pub fn traffic_light_layout(
    bar_rect: IRect,
    slot: Slot,
    button_count: usize,
    padding: i32,
    spacing: i32,
    glyph_size: i32,
) -> Vec<IRect> {
    let size = glyph_size.max(0);
    let gap = spacing.max(0);
    let left = traffic_left(bar_rect, slot, button_count, padding, gap, size);
    let y = bar_rect.y.saturating_add((bar_rect.h - size) / 2);
    (0..button_count)
        .map(|i| IRect::new(left.saturating_add(i as i32 * (size + gap)), y, size, size))
        .collect()
}

/// Hit rects for laid-out glyphs, mirroring `Bar::update`: each glyph
/// claims half the spacing on either side horizontally, so adjacent
/// hits tile without gaps. Vertically the hit is the glyph box.
#[must_use]
pub fn traffic_hit_rects(glyphs: &[IRect], spacing: i32) -> Vec<IRect> {
    let half_gap = spacing.max(0) / 2;
    glyphs
        .iter()
        .map(|g| IRect::new(g.x - half_gap, g.y, g.w + spacing.max(0), g.h))
        .collect()
}

/// Title x limits inside the bar, mirroring `Bar::update`: start from
/// the bar padding, then yield to a left-slot cluster
/// (`left_occupied_right` is its exclusive right edge) and a
/// right-slot decoration (`right_occupied_left` is its left edge),
/// each separated by `gap`. The result never inverts.
#[must_use]
pub fn title_limits(
    bar_rect: IRect,
    padding_x: i32,
    gap: i32,
    left_occupied_right: Option<i32>,
    right_occupied_left: Option<i32>,
) -> (i32, i32) {
    let pad = padding_x.max(0);
    let gap = gap.max(0);
    let mut left = bar_rect.x.saturating_add(pad);
    let mut right = bar_rect.x.saturating_add(bar_rect.w.max(0) - pad);
    if let Some(edge) = left_occupied_right {
        left = left.max(edge.saturating_add(gap));
    }
    if let Some(edge) = right_occupied_left {
        right = right.min(edge.saturating_sub(gap));
    }
    (left, right.max(left))
}

/// Title rect for `slot` between `left_limit` and `right_limit`
/// (see [`title_limits`]), spanning the full bar height; the caller
/// ellipsizes/clips the title text to `rect.w`. Center uses the
/// symmetric-reserve rule from `Bar::update`: inset by the larger
/// side reserve so the title stays centered on the full bar, falling
/// back to the gap between the slots when that would leave under
/// 35% of the bar width.
#[must_use]
pub fn title_rect(bar_rect: IRect, slot: Slot, left_limit: i32, right_limit: i32) -> IRect {
    let bar_w = bar_w_of(bar_rect);
    let ll = left_limit - bar_rect.x;
    let rl = (right_limit - bar_rect.x).max(ll);
    let (local_x, w) = match slot {
        Slot::Left | Slot::Right => (ll, (rl - ll).max(0)),
        Slot::Center => {
            let symmetric = ll.max(bar_w - rl);
            let width = (bar_w - 2 * symmetric).max(0);
            if width as f32 >= bar_w as f32 * 0.35 {
                (symmetric, width)
            } else {
                (ll, (rl - ll).max(0))
            }
        }
    };
    IRect::new(
        bar_rect.x.saturating_add(local_x),
        bar_rect.y,
        w,
        bar_rect.h.max(0),
    )
}

fn bar_w_of(bar_rect: IRect) -> i32 {
    bar_rect.w.max(0)
}

/// Centered-title rect between the limits ([`title_rect`] with
/// [`Slot::Center`]).
#[must_use]
pub fn centered_title_rect(bar_rect: IRect, left_limit: i32, right_limit: i32) -> IRect {
    title_rect(bar_rect, Slot::Center, left_limit, right_limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(outer: IRect, attached: bool, visible: bool) -> TitlebarFrameInput {
        TitlebarFrameInput {
            outer,
            attached,
            bar_visible: visible,
            bar_height: 35,
            outer_radii: [13.0, 13.0, 8.0, 8.0],
            bar_bottom_radius: 4.0,
            border_width: 2,
            scale: 1.0,
        }
    }

    #[test]
    fn attached_bar_takes_top_strip_content_below() {
        let outer = IRect::new(100, 50, 800, 600);
        let frame = plan_titlebar_frame(&input(outer, true, true));
        assert_eq!(frame.bar_rect, Some(IRect::new(100, 50, 800, 35)));
        assert_eq!(frame.content_rect, IRect::new(100, 85, 800, 565));
        assert_eq!(frame.border_rect, outer);
        assert_eq!(frame.shadow_rect, outer);
        assert_eq!(frame.bar_overlay_rect, None);
    }

    #[test]
    fn detached_bar_expands_upward_content_keeps_outer() {
        let outer = IRect::new(100, 50, 800, 600);
        let frame = plan_titlebar_frame(&input(outer, false, true));
        assert_eq!(frame.bar_rect, Some(IRect::new(100, 15, 800, 35)));
        assert_eq!(frame.content_rect, outer);
        assert_eq!(frame.border_rect, outer);
        // Shadow silhouette covers bar + content.
        assert_eq!(frame.shadow_rect, IRect::new(100, 15, 800, 635));
        assert_eq!(silhouette_rect(&frame), frame.shadow_rect);
        assert_eq!(frame.bar_overlay_rect, None);
    }

    #[test]
    fn hidden_bar_reflows_nothing_and_reserves_overlay_strip() {
        let outer = IRect::new(100, 50, 800, 600);
        for attached in [true, false] {
            let frame = plan_titlebar_frame(&input(outer, attached, false));
            assert_eq!(frame.bar_rect, None, "attached={attached}");
            assert_eq!(frame.content_rect, outer, "attached={attached}");
            assert_eq!(
                frame.bar_overlay_rect,
                Some(IRect::new(100, 50, 800, 35)),
                "attached={attached}"
            );
            assert_eq!(frame.border_rect, outer);
            assert_eq!(frame.shadow_rect, outer);
        }
    }

    #[test]
    fn radii_junction_table() {
        let outer = IRect::new(100, 50, 800, 600);
        let mut inp = input(outer, true, true);
        inp.outer_radii = [10.0, 20.0, 6.0, 3.0];
        inp.bar_bottom_radius = 4.0;

        let attached = plan_titlebar_frame(&inp);
        // Bar radii fit to the 35px strip: 20 clamps to 17.5.
        assert_eq!(attached.bar_radii, [10.0, 17.5, 4.0, 4.0]);
        assert_eq!(attached.content_radii, [4.0, 4.0, 6.0, 3.0]);
        assert_eq!(attached.bar_overlay_radii, [0.0; 4]);
        assert_eq!(attached.border_radii_inset, [8.0, 18.0, 4.0, 1.0]);

        let mut detached_inp = inp;
        detached_inp.attached = false;
        let detached = plan_titlebar_frame(&detached_inp);
        assert_eq!(detached.content_radii, [10.0, 20.0, 6.0, 3.0]);
        // Detached bar texture: top radius on all four corners.
        assert_eq!(detached.bar_radii, [10.0, 17.5, 10.0, 17.5]);

        let mut hidden_inp = inp;
        hidden_inp.bar_visible = false;
        let hidden = plan_titlebar_frame(&hidden_inp);
        assert_eq!(hidden.content_radii, [10.0, 20.0, 6.0, 3.0]);
        assert_eq!(hidden.bar_radii, [0.0; 4]);
        assert_eq!(hidden.bar_overlay_radii, [10.0, 17.5, 0.0, 0.0]);
        assert_eq!(hidden.border_radii_inset, [8.0, 18.0, 4.0, 1.0]);
    }

    #[test]
    fn border_inset_radii_clamp_at_zero() {
        let outer = IRect::new(0, 0, 800, 600);
        let mut inp = input(outer, true, true);
        inp.outer_radii = [1.0, 0.0, 5.0, 2.0];
        inp.border_width = 3;
        assert_eq!(
            plan_titlebar_frame(&inp).border_radii_inset,
            [0.0, 0.0, 2.0, 0.0]
        );

        inp.border_width = 0;
        assert_eq!(
            plan_titlebar_frame(&inp).border_radii_inset,
            inp.outer_radii
        );

        inp.border_width = -4;
        assert_eq!(
            plan_titlebar_frame(&inp).border_radii_inset,
            inp.outer_radii
        );
    }

    #[test]
    fn radii_are_fitted_to_each_rect() {
        let outer = IRect::new(0, 0, 800, 600);
        let mut inp = input(outer, true, true);
        inp.outer_radii = [1000.0; 4];
        inp.bar_bottom_radius = 100.0;
        let frame = plan_titlebar_frame(&inp);
        // Outer fitted to 600/2 = 300; bar fitted to its 35px height.
        assert_eq!(frame.bar_radii[0], 17.5);
        assert_eq!(frame.bar_radii[2], 17.5);
        // Content radii fit to the content rect (565/2), not the outer.
        assert_eq!(frame.content_radii[2], 282.5);
        assert_eq!(frame.content_radii[0], 100.0);
    }

    #[test]
    fn degenerate_bar_height_clamps_content_to_one_px() {
        let outer = IRect::new(100, 50, 800, 600);
        for bar_h in [600, 601, 10_000] {
            let mut inp = input(outer, true, true);
            inp.bar_height = bar_h;
            let frame = plan_titlebar_frame(&inp);
            assert_eq!(frame.bar_rect, Some(IRect::new(100, 50, 800, 599)));
            assert_eq!(frame.content_rect, IRect::new(100, 649, 800, 1));
        }

        let mut inp = input(outer, true, true);
        inp.bar_height = 0;
        let frame = plan_titlebar_frame(&inp);
        assert_eq!(frame.bar_rect, None);
        assert_eq!(frame.content_rect, outer);

        let mut inp = input(outer, true, true);
        inp.bar_height = -5;
        assert_eq!(plan_titlebar_frame(&inp).content_rect, outer);

        // 1px-outer window: no room for a bar at all.
        let tiny = IRect::new(0, 0, 10, 1);
        let frame = plan_titlebar_frame(&input(tiny, true, true));
        assert_eq!(frame.bar_rect, None);
        assert_eq!(frame.content_rect, tiny);
    }

    #[test]
    fn plan_is_scale_invariant() {
        let outer = IRect::new(100, 50, 800, 600);
        let mut inp = input(outer, true, true);
        let logical = plan_titlebar_frame(&inp);
        inp.scale = 2.0;
        assert_eq!(logical, plan_titlebar_frame(&inp));
    }

    #[test]
    fn slide_offset_endpoints_and_monotonic() {
        assert_eq!(bar_slide_offset(0.0, 35, true), 0);
        assert_eq!(bar_slide_offset(1.0, 35, true), 35);
        assert_eq!(bar_slide_offset(0.5, 35, true), 18);
        assert_eq!(bar_slide_offset(1.5, 35, true), 35);
        assert_eq!(bar_slide_offset(-0.5, 35, true), 0);
        assert_eq!(bar_slide_offset(f64::NAN, 35, true), 0);
        assert_eq!(bar_slide_offset(1.0, -3, true), 0);

        let mut prev = 0;
        for step in 0..=20 {
            let v = bar_slide_offset(f64::from(step) / 20.0, 35, true);
            assert!(v >= prev && v <= 35, "step {step}: {v}");
            prev = v;
        }
    }

    #[test]
    fn detached_bars_do_not_slide() {
        assert_eq!(bar_slide_offset(0.0, 35, false), 0);
        assert_eq!(bar_slide_offset(0.5, 35, false), 0);
        assert_eq!(bar_slide_offset(1.0, 35, false), 0);
        assert_eq!(bar_slide_dy(1.0, 35, false), 0);
    }

    #[test]
    fn slide_dy_matches_scene_sign_convention() {
        assert_eq!(bar_slide_dy(1.0, 35, true), 0);
        assert_eq!(bar_slide_dy(0.0, 35, true), -35);
        assert_eq!(bar_slide_dy(0.5, 35, true), -17);
    }

    #[test]
    fn traffic_layout_left_center_right() {
        let bar = IRect::new(10, 20, 400, 38);
        // diameter 14, gap 8, padding 14: cluster = 3*14 + 2*8 = 58.
        assert_eq!(traffic_cluster_width(3, 14, 8), 58);
        assert_eq!(traffic_cluster_width(0, 14, 8), 0);

        let left = traffic_light_layout(bar, Slot::Left, 3, 14, 8, 14);
        assert_eq!(
            left,
            vec![
                IRect::new(24, 32, 14, 14),
                IRect::new(46, 32, 14, 14),
                IRect::new(68, 32, 14, 14),
            ]
        );

        let center = traffic_light_layout(bar, Slot::Center, 3, 14, 8, 14);
        assert_eq!(center[0].x, 10 + (400 - 58) / 2);
        let right = traffic_light_layout(bar, Slot::Right, 3, 14, 8, 14);
        assert_eq!(right[2].right(), 10 + 400 - 14);
    }

    #[test]
    fn traffic_glyphs_are_vertically_centered() {
        let bar = IRect::new(10, 20, 400, 38);
        for slot in [Slot::Left, Slot::Center, Slot::Right] {
            for glyph in traffic_light_layout(bar, slot, 3, 14, 8, 14) {
                // Doubled centers keep this integer-exact.
                assert_eq!(2 * glyph.y + glyph.h, 2 * bar.y + bar.h, "{slot:?}");
            }
        }
        // Odd height difference: within half a pixel (doubled diff <= 1).
        let odd_bar = IRect::new(0, 0, 100, 37);
        let glyph = traffic_light_layout(odd_bar, Slot::Left, 1, 0, 0, 14)[0];
        assert!((2 * glyph.y + glyph.h - (2 * odd_bar.y + odd_bar.h)).abs() <= 1);
    }

    #[test]
    fn traffic_hit_rects_claim_half_the_gap() {
        let glyphs = vec![IRect::new(24, 32, 14, 14), IRect::new(46, 32, 14, 14)];
        let hits = traffic_hit_rects(&glyphs, 8);
        assert_eq!(hits[0], IRect::new(20, 32, 22, 14));
        assert_eq!(hits[1], IRect::new(42, 32, 22, 14));
        // Adjacent hits tile exactly.
        assert_eq!(hits[0].right(), hits[1].x);
    }

    #[test]
    fn title_limits_yield_to_occupied_slots() {
        let bar = IRect::new(0, 0, 800, 38);
        // Traffic cluster at 14..72, badge at 746..768, gap 8.
        assert_eq!(title_limits(bar, 12, 8, Some(72), Some(746)), (80, 738));
        assert_eq!(title_limits(bar, 12, 8, None, None), (12, 788));
        // Inverted occupation collapses to an empty range, never negative.
        let (l, r) = title_limits(bar, 12, 8, Some(790), Some(10));
        assert!(l <= r);
    }

    #[test]
    fn centered_title_stays_on_bar_center() {
        let bar = IRect::new(0, 0, 800, 38);
        // Same reserves as titlebar.rs's centered_title_area test:
        // symmetric inset keeps the title centered on the full bar.
        let rect = centered_title_rect(bar, 80, 758);
        assert_eq!(rect, IRect::new(80, 0, 640, 38));
        assert_eq!(2 * rect.x + rect.w, 2 * bar.x + bar.w);

        // Too narrow for symmetric reserves: fall back to the gap.
        let narrow = IRect::new(0, 0, 200, 38);
        assert_eq!(
            centered_title_rect(narrow, 80, 158),
            IRect::new(80, 0, 78, 38)
        );

        // Left/Right slots take the whole gap between the limits.
        assert_eq!(
            title_rect(bar, Slot::Left, 80, 758),
            IRect::new(80, 0, 678, 38)
        );
        assert_eq!(
            title_rect(bar, Slot::Right, 80, 758),
            IRect::new(80, 0, 678, 38)
        );
    }

    #[test]
    fn smithay_round_trip() {
        let outer = IRect::new(100, 50, 800, 600);
        assert_eq!(IRect::from_smithay(outer.to_smithay()), outer);
        assert_eq!(outer.right(), 900);
        assert_eq!(outer.bottom(), 650);
        assert_eq!(
            IRect::union(IRect::new(100, 15, 800, 35), IRect::new(100, 50, 800, 600)),
            IRect::new(100, 15, 800, 635)
        );
    }
}
