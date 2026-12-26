//! Deck layouts (mango's `deck`, `vertical_deck`).

use crate::stack::{fill, partition_masters};
use crate::util::{split_pair, tiled_area};
use crate::{ClientSpec, LayoutOptions, Rect};

pub(crate) fn arrange(
    vertical: bool,
    area: Rect,
    clients: &[ClientSpec],
    options: &LayoutOptions,
) -> Vec<Rect> {
    let count = clients.len();
    let mut rects = vec![Rect::default(); count];
    if count == 0 {
        return rects;
    }

    let gaps = options.effective_gaps(count);
    let area = tiled_area(area, &gaps);
    let factor = options.master_factor_value();
    let (masters, stack) = partition_masters(clients, options);

    if masters.is_empty() {

        for &index in &stack {
            rects[index] = area;
        }
        return rects;
    }
    if stack.is_empty() {
        fill(&mut rects, &masters, area, !vertical, &gaps);
        return rects;
    }

    if vertical {
        let (master_length, gap, stack_length) = split_pair(area.h, gaps.inner_vertical, factor);
        let master_rect = Rect::new(area.x, area.y, area.w, master_length);
        let stack_rect = Rect::new(area.x, area.y + master_length + gap, area.w, stack_length);
        fill(&mut rects, &masters, master_rect, false, &gaps);
        for &index in &stack {
            rects[index] = stack_rect;
        }
    } else {
        let (master_length, gap, stack_length) = split_pair(area.w, gaps.inner_horizontal, factor);
        let master_rect = Rect::new(area.x, area.y, master_length, area.h);
        let stack_rect = Rect::new(area.x + master_length + gap, area.y, stack_length, area.h);
        fill(&mut rects, &masters, master_rect, true, &gaps);
        for &index in &stack {
            rects[index] = stack_rect;
        }
    }
    rects
}
