//! Dwindle layout.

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
