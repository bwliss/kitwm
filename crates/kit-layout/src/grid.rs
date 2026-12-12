//! Grid layouts (mango's `grid`, `vertical_grid`).
//!
//! Equal-sized cells: the column count is `ceil(sqrt(n))` and cells are
//! filled row-major, so every tile has the same width and height and a
//! trailing partial row leaves its remaining cells empty. Mango centres
//! that partial row and stores per-column/row resize ratios; kit keeps the
//! plain equal-cell form (like the other simplified layouts here), so cells
//! stay anchored at the leading edge.
//!
//! The vertical form transposes the grid: the row count is `ceil(sqrt(n))`
//! and cells are filled column-major, leaving trailing cells in the last
//! column empty.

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

    // The pivot dimension gets `ceil(sqrt(n))` tracks; the other gets
    // `ceil(n / pivot)`. Horizontal fills row-major across columns,
    // vertical fills column-major down rows.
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
