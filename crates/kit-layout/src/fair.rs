//! Fair layouts (mango's `fair`, `vertical_fair`).

use crate::util::{as_f64, ceil_sqrt, linear_slices, tiled_area};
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

    if vertical {
        arrange_columns(&mut rects, area, &gaps);
    } else {
        arrange_rows(&mut rects, area, &gaps);
    }
    rects
}

fn arrange_rows(rects: &mut [Rect], area: Rect, gaps: &crate::Gaps) {
    let count = rects.len();
    let cols = columns_for_aspect(count, area.w, area.h).max(1);
    let rows = count.div_ceil(cols).max(1);
    let row_slices = linear_slices(area.h, rows, gaps.inner_vertical);

    for (row, &(row_offset, row_length)) in row_slices.iter().enumerate() {
        let start = row * cols;
        if start >= count {
            break;
        }
        let in_row = cols.min(count - start);
        let col_slices = linear_slices(area.w, in_row, gaps.inner_horizontal);
        for (offset_in_row, (col_offset, col_length)) in col_slices.into_iter().enumerate() {
            rects[start + offset_in_row] = Rect::new(
                area.x + col_offset,
                area.y + row_offset,
                col_length,
                row_length,
            );
        }
    }
}

fn arrange_columns(rects: &mut [Rect], area: Rect, gaps: &crate::Gaps) {
    let count = rects.len();

    let rows = columns_for_aspect(count, area.h, area.w).max(1);
    let cols = count.div_ceil(rows).max(1);
    let col_slices = linear_slices(area.w, cols, gaps.inner_horizontal);

    for (col, &(col_offset, col_length)) in col_slices.iter().enumerate() {
        let start = col * rows;
        if start >= count {
            break;
        }
        let in_col = rows.min(count - start);
        let row_slices = linear_slices(area.h, in_col, gaps.inner_vertical);
        for (offset_in_col, (row_offset, row_length)) in row_slices.into_iter().enumerate() {
            rects[start + offset_in_col] = Rect::new(
                area.x + col_offset,
                area.y + row_offset,
                col_length,
                row_length,
            );
        }
    }
}

fn columns_for_aspect(count: usize, w: f64, h: f64) -> usize {
    if count <= 1 || w <= 0.0 || h <= 0.0 || !w.is_finite() || !h.is_finite() {
        return ceil_sqrt(count).clamp(1, count.max(1));
    }
    let scaled = as_f64(count) * (w / h);
    if !scaled.is_finite() || scaled <= 0.0 {
        return ceil_sqrt(count).clamp(1, count.max(1));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cols = scaled.sqrt().ceil() as usize;
    cols.clamp(1, count)
}
