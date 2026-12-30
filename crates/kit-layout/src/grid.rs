//! Grid layouts (mango's `grid`, `vertical_grid`).

use crate::util::{ceil_sqrt, constrained_slices, sanitize_non_negative, tiled_area};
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

    let pivot = ceil_sqrt(count).max(1);
    let (cols, rows) = if vertical {
        (count.div_ceil(pivot), pivot)
    } else {
        (pivot, count.div_ceil(pivot))
    };

    let cell = |index: usize| {
        if vertical {
            (index / rows, index % rows)
        } else {
            (index % cols, index / cols)
        }
    };
    let mut col_mins = vec![0.0_f64; cols];
    let mut row_mins = vec![0.0_f64; rows];
    for (index, client) in clients.iter().enumerate() {
        let (col, row) = cell(index);
        col_mins[col] = col_mins[col].max(sanitize_non_negative(client.min_width));
        row_mins[row] = row_mins[row].max(sanitize_non_negative(client.min_height));
    }
    let col_slices = constrained_slices(area.w, &col_mins, gaps.inner_horizontal);
    let row_slices = constrained_slices(area.h, &row_mins, gaps.inner_vertical);

    for (index, rect) in rects.iter_mut().enumerate() {
        let (col, row) = cell(index);
        let (col_offset, mut col_length) = col_slices[col];
        let (row_offset, mut row_length) = row_slices[row];
        // The last window takes the cells nothing else fills, so the grid has no hole.
        if index + 1 == count {
            if vertical {
                let (end, length) = row_slices[rows - 1];
                row_length = end + length - row_offset;
            } else {
                let (end, length) = col_slices[cols - 1];
                col_length = end + length - col_offset;
            }
        }
        *rect = Rect::new(
            area.x + col_offset,
            area.y + row_offset,
            col_length,
            row_length,
        );
    }
    rects
}
