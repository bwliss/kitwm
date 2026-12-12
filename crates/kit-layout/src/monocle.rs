//! Monocle layout: every tiled client receives the same rectangle.

use crate::util::tiled_area;
use crate::{ClientSpec, LayoutOptions, Rect};

pub(crate) fn arrange(area: Rect, clients: &[ClientSpec], options: &LayoutOptions) -> Vec<Rect> {
    if clients.is_empty() {
        return Vec::new();
    }

    let mut gaps = options.effective_gaps(clients.len());
    if options.monocle_no_gap {
        gaps.outer_horizontal = 0.0;
        gaps.outer_vertical = 0.0;
    }
    vec![tiled_area(area, &gaps); clients.len()]
}
