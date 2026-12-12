//! Dwindle layout.
//!
//! The first tiled client takes `ratio` of the current region, the remaining
//! clients recurse into the other side. Each recursion chooses the split axis
//! from the remaining region's aspect (`w >= h` means side-by-side), which
//! mirrors mango's unlocked `dwindle_assign` decision.
//!
//! Unlike mango, no persistent tree is stored here. The order is the layout
//! input order (newest first when `new_is_master` is set), so the result is
//! deterministic and independent of focus history. See the crate docs for the
//! parity rationale.
//!
//! The gap is removed from a region before the ratio is applied, so the two
//! children are `(length - gap) * ratio` and `(length - gap) * (1 - ratio)`.
//! Mango uses `length * ratio - gap / 2` for the first child, which is the same
//! at `ratio = 0.5` and differs by at most half a gap otherwise.

use crate::util::{split_pair, tiled_area};
use crate::{ClientSpec, Gaps, LayoutOptions, Rect};

pub(crate) fn arrange(area: Rect, clients: &[ClientSpec], options: &LayoutOptions) -> Vec<Rect> {
    let count = clients.len();
    let mut rects = vec![Rect::default(); count];
    if count == 0 {
        return rects;
    }

    let gaps = options.effective_gaps(count);
    let mut remaining = tiled_area(area, &gaps);
    let ratio = options.dwindle_ratio_value();

    for rect in rects.iter_mut().take(count - 1) {
        let (first, second) = split(remaining, ratio, &gaps, options.dwindle_force_horizontal);
        *rect = first;
        remaining = second;
    }
    rects[count - 1] = remaining;
    rects
}

/// Splits one region into the ratio-sized first part and the remainder.
fn split(area: Rect, ratio: f64, gaps: &Gaps, force_horizontal: Option<bool>) -> (Rect, Rect) {
    if force_horizontal.unwrap_or(area.w >= area.h) {
        let (first_length, gap, second_length) = split_pair(area.w, gaps.inner_horizontal, ratio);
        (
            Rect::new(area.x, area.y, first_length, area.h),
            Rect::new(area.x + first_length + gap, area.y, second_length, area.h),
        )
    } else {
        let (first_length, gap, second_length) = split_pair(area.h, gaps.inner_vertical, ratio);
        (
            Rect::new(area.x, area.y, area.w, first_length),
            Rect::new(area.x, area.y + first_length + gap, area.w, second_length),
        )
    }
}
