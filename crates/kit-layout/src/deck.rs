//! Deck layouts (mango's `deck`, `vertical_deck`).
//!
//! Masters occupy the master side of the gapped area (a column on the left,
//! or a row on top for the vertical form) and are split along it exactly as
//! in the stack layouts. Every stack client receives the *same* remaining
//! rectangle, full height (or full width) beside the masters, so the stack
//! windows overlap each other and only the topmost is visible; the caller
//! (`client_update_visibility` in mango) decides which one that is. All
//! stack placements are still returned, overlapping, per the crate contract
//! of one placement per tiled client. Deck is therefore the one layout here
//! whose placements intentionally overlap.
//!
//! Unlike mango, the inner gap between masters is honoured (mango's deck
//! divides the master side with no inner gap), matching `stack.rs`.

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
        // No master side: every stack client gets the whole area.
        for &index in &stack {
            rects[index] = area;
        }
        return rects;
    }
    if stack.is_empty() {
        fill(&mut rects, &masters, area, !vertical, &gaps);
        return rects;
    }

    // `fill` stacks along the vertical axis for a horizontal layout (masters
    // in a column) and along the horizontal axis for a vertical one (masters
    // in a row); `split_pair` below mirrors `stack::split_regions` with the
    // master always on the primary (left/top) side.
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
