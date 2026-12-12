//! Master-stack layouts (mango's `tile`, `right_tile`, `vertical_tile`).
//!
//! Masters occupy one side of the gapped area and the stack the other side.
//! Each region is filled independently, so the inner gap appears once between
//! the two regions and once between neighbours inside a region.

use crate::util::{linear_slices, split_pair, tiled_area};
use crate::{ClientSpec, Gaps, LayoutOptions, Rect};

pub(crate) fn arrange(
    horizontal: bool,
    secondary_side: Option<bool>,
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

    let (master_rect, stack_rect) = if stack.is_empty() {
        (area, None)
    } else if masters.is_empty() {
        (Rect::default(), Some(area))
    } else {
        split_regions(
            area,
            horizontal,
            secondary_side.unwrap_or(options.master_on_secondary_side),
            factor,
            &gaps,
        )
    };

    if !masters.is_empty() {
        fill(&mut rects, &masters, master_rect, horizontal, &gaps);
    }
    if let Some(rect) = stack_rect {
        fill(&mut rects, &stack, rect, horizontal, &gaps);
    }
    rects
}

/// Partitions client indices into master slots and the stack.
///
/// The first `master_count` master-eligible clients (in layout order) become
/// masters; every other client goes to the stack. Shared by the master-stack,
/// deck and center layouts so eligibility behaves identically in each.
pub(crate) fn partition_masters(
    clients: &[ClientSpec],
    options: &LayoutOptions,
) -> (Vec<usize>, Vec<usize>) {
    let wanted_masters = usize::try_from(options.master_count).unwrap_or(usize::MAX);
    let mut masters = Vec::new();
    let mut stack = Vec::new();
    for (index, client) in clients.iter().enumerate() {
        if masters.len() < wanted_masters && client.master_eligible {
            masters.push(index);
        } else {
            stack.push(index);
        }
    }
    (masters, stack)
}

/// Splits the gapped area into the master region and the stack region.
fn split_regions(
    area: Rect,
    horizontal: bool,
    secondary: bool,
    factor: f64,
    gaps: &Gaps,
) -> (Rect, Option<Rect>) {
    if horizontal {
        let (master_length, gap, stack_length) = split_pair(area.w, gaps.inner_horizontal, factor);
        let (master_x, stack_x) = if secondary {
            (area.x + stack_length + gap, area.x)
        } else {
            (area.x, area.x + master_length + gap)
        };
        (
            Rect::new(master_x, area.y, master_length, area.h),
            Some(Rect::new(stack_x, area.y, stack_length, area.h)),
        )
    } else {
        let (master_length, gap, stack_length) = split_pair(area.h, gaps.inner_vertical, factor);
        let (master_y, stack_y) = if secondary {
            (area.y + stack_length + gap, area.y)
        } else {
            (area.y, area.y + master_length + gap)
        };
        (
            Rect::new(area.x, master_y, area.w, master_length),
            Some(Rect::new(area.x, stack_y, area.w, stack_length)),
        )
    }
}

/// Lays out one region's clients along its stacking axis.
pub(crate) fn fill(
    out: &mut [Rect],
    indices: &[usize],
    region: Rect,
    horizontal: bool,
    gaps: &Gaps,
) {
    if indices.is_empty() {
        return;
    }
    if horizontal {
        let slices = linear_slices(region.h, indices.len(), gaps.inner_vertical);
        for (&index, (offset, length)) in indices.iter().zip(slices) {
            out[index] = Rect::new(region.x, region.y + offset, region.w, length);
        }
    } else {
        let slices = linear_slices(region.w, indices.len(), gaps.inner_horizontal);
        for (&index, (offset, length)) in indices.iter().zip(slices) {
            out[index] = Rect::new(region.x + offset, region.y, length, region.h);
        }
    }
}
