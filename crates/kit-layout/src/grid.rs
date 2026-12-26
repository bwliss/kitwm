//! Grid layouts (mango's `grid`, `vertical_grid`).

use crate::util::{ceil_sqrt, linear_slices, tiled_area};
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

    let col_slices = linear_slices(area.w, cols, gaps.inner_horizontal);
    let row_slices = linear_slices(area.h, rows, gaps.inner_vertical);

    for (index, rect) in rects.iter_mut().enumerate() {
        let (col, row) = if vertical {
            (index / rows, index % rows)
        } else {
            (index % cols, index / cols)
        };
        let (col_offset, col_length) = col_slices[col];
        let (row_offset, row_length) = row_slices[row];
        *rect = Rect::new(
            area.x + col_offset,
            area.y + row_offset,
            col_length,
            row_length,
        );
    }
    rects
}
