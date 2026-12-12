//! Center-master layout (mango's `center_tile`).
//!
//! The master column sits in the middle of the usable area, its width taken
//! from the area between two inner gaps by `master_factor`. Stack clients
//! alternate between a left and a right column of equal width (the remainder
//! split in two), following mango's parity rule: stack index `j` goes right
//! when `(j % 2 == 1) ^ (n % 2 == 0)`, where `n` is the tiled count. Each side
//! column stacks its clients vertically.
//!
//! Mango special cases, in kit's simplified gap model:
//!
//! * a single stack client sits in the right column and the left column is
//!   left empty (mango's `center_when_single_stack` default of 1);
//! * with no stack clients and more than one master, the master column keeps
//!   its factored width and is centred, leaving both sides empty;
//! * with no masters, the stack splits between two equal side columns
//!   covering the whole width (alternating, first client on the left), or
//!   takes the whole area when there is only one stack client.
//!
//! A single tiled client always fills the whole area.

use crate::stack::{fill, partition_masters};
use crate::util::{linear_slices, sanitize_non_negative, tiled_area};
use crate::{ClientSpec, LayoutOptions, Rect};

pub(crate) fn arrange(area: Rect, clients: &[ClientSpec], options: &LayoutOptions) -> Vec<Rect> {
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
        arrange_no_masters(&mut rects, &stack, area, &gaps);
        return rects;
    }
    if stack.is_empty() {
        if masters.len() == 1 {
            rects[masters[0]] = area;
        } else {
            // Centred master column: one inner gap is notionally reserved
            // beside it, as in mango's width computation.
            let gap = sanitize_non_negative(gaps.inner_horizontal).min(area.w);
            let master_w = (area.w - gap).max(0.0) * factor;
            let master_rect =
                Rect::new(area.x + (area.w - master_w) / 2.0, area.y, master_w, area.h);
            fill(&mut rects, &masters, master_rect, true, &gaps);
        }
        return rects;
    }

    // Three columns: left stack, master, right stack, separated by one
    // inner gap each. The gap is capped at half the width so the columns
    // never invert (matching `linear_slices` for three slices).
    let gap = sanitize_non_negative(gaps.inner_horizontal).min(area.w / 2.0);
    let usable = (area.w - 2.0 * gap).max(0.0);
    let master_w = usable * factor;
    let side_w = (usable - master_w) / 2.0;
    let left_rect = Rect {
        x: area.x,
        y: area.y,
        w: side_w,
        h: area.h,
    };
    let master_rect = Rect {
        x: area.x + side_w + gap,
        y: area.y,
        w: master_w,
        h: area.h,
    };
    let right_rect = Rect {
        x: master_rect.x + master_w + gap,
        y: area.y,
        w: side_w,
        h: area.h,
    };

    fill(&mut rects, &masters, master_rect, true, &gaps);

    if stack.len() == 1 {
        rects[stack[0]] = right_rect;
        return rects;
    }

    let mut left: Vec<usize> = Vec::new();
    let mut right: Vec<usize> = Vec::new();
    for (stack_index, &index) in stack.iter().enumerate() {
        // Mango parity: right when (j is odd) XOR (n is even).
        let to_right = (stack_index % 2 == 1) ^ count.is_multiple_of(2);
        if to_right {
            right.push(index);
        } else {
            left.push(index);
        }
    }
    fill(&mut rects, &left, left_rect, true, &gaps);
    fill(&mut rects, &right, right_rect, true, &gaps);
    rects
}

/// Stack-only degenerate case: two equal columns covering the width.
fn arrange_no_masters(rects: &mut [Rect], stack: &[usize], area: Rect, gaps: &crate::Gaps) {
    if stack.len() == 1 {
        rects[stack[0]] = area;
        return;
    }
    let columns = linear_slices(area.w, 2, gaps.inner_horizontal);
    let (left_offset, left_width) = columns[0];
    let (right_offset, right_width) = columns[1];
    let left_rect = Rect::new(area.x + left_offset, area.y, left_width, area.h);
    let right_rect = Rect::new(area.x + right_offset, area.y, right_width, area.h);
    let (mut left, mut right) = (Vec::new(), Vec::new());
    for (stack_index, &index) in stack.iter().enumerate() {
        if stack_index % 2 == 0 {
            left.push(index);
        } else {
            right.push(index);
        }
    }
    fill(rects, &left, left_rect, true, gaps);
    fill(rects, &right, right_rect, true, gaps);
}
