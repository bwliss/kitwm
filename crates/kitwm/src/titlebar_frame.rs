//! Titlebar frame geometry: one window box, planned once.
//!
//! The geometry itself lives in `glint::titlebar` (shared with other
//! Glint consumers); this module is the KitWM-facing shim that
//! re-exports it under the paths existing call sites use. All rects
//! are logical pixels. Corner radii are `[tl, tr, br, bl]`, each
//! fitted to its rect by half-the-smaller-dimension clamping.
//!
//! Caller conventions (what the integration passes in):
//! * `outer` is the full window box for attached and hidden bars. For
//!   a detached bar it is the content box; the bar expands upward from
//!   it (the caller keeps the work-area clamp, today `state.rs`
//!   floating arrange).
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

#[allow(unused_imports)]
pub use glint::titlebar::{
    IRect, Slot, TitlebarFrame, TitlebarFrameInput, TitlebarPosition, bar_slide_dy,
    bar_slide_dy_for, bar_slide_offset, centered_title_rect, plan_titlebar_frame, silhouette_rect,
    title_limits, title_rect, traffic_cluster_width, traffic_hit_rects, traffic_left,
    traffic_light_layout,
};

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
            position: TitlebarPosition::Top,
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
        // Bar radii fit to the 35px strip by the CSS adjacent-sum
        // rule: [10, 20, 4, 4] sums fit every side (right 20+4 <= 35),
        // so nothing scales.
        assert_eq!(attached.bar_radii, [10.0, 20.0, 4.0, 4.0]);
        assert_eq!(attached.content_radii, [4.0, 4.0, 6.0, 3.0]);
        assert_eq!(attached.bar_overlay_radii, [0.0; 4]);
        assert_eq!(attached.border_radii_inset, [8.0, 18.0, 4.0, 1.0]);

        let mut detached_inp = inp;
        detached_inp.attached = false;
        let detached = plan_titlebar_frame(&detached_inp);
        assert_eq!(detached.content_radii, [10.0, 20.0, 6.0, 3.0]);
        // Detached bar texture: top radius on all four corners; side
        // pairs sum to 30 <= 35, so CSS fitting leaves them intact.
        assert_eq!(detached.bar_radii, [10.0, 20.0, 10.0, 20.0]);

        let mut hidden_inp = inp;
        hidden_inp.bar_visible = false;
        let hidden = plan_titlebar_frame(&hidden_inp);
        assert_eq!(hidden.content_radii, [10.0, 20.0, 6.0, 3.0]);
        assert_eq!(hidden.bar_radii, [0.0; 4]);
        assert_eq!(hidden.bar_overlay_radii, [10.0, 20.0, 0.0, 0.0]);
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
        // Outer CSS-fits to 300 (pairs 2000 scaled by 600/2000); the
        // bar radii [300, 300, 100, 100] fit the 35px strip by
        // 35/400, per-corner, with no half-height cap.
        assert_eq!(frame.bar_radii[0], 26.25);
        assert_eq!(frame.bar_radii[2], 8.75);
        // Content radii fit to the content rect, not the outer.
        assert_eq!(frame.content_radii[2], 300.0);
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
