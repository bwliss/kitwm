//! Simplified scroller layouts.
//!
//! Mango's scroller tracks per-stack proportions. Kit's compositor only needs
//! the equal-column form: `n` clients share the viewport equally, separated by
//! inner gaps. `scroller_structs` adds a margin at both ends of the scrolling
//! axis and `scroller_offset` shifts the whole row. Single-client layouts
//! ignore `scroller_structs` so smart gaps still produce a full-area window.

use crate::util::{linear_slices, sanitize, sanitize_non_negative, tiled_area};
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
    let offset = sanitize(options.scroller_offset);

    if vertical {
        let structs = if count == 1 {
            0.0
        } else {
            sanitize_non_negative(options.scroller_structs).min(area.h / 2.0)
        };
        let usable = (area.h - 2.0 * structs).max(0.0);
        let slices = weighted_slices(usable, clients, gaps.inner_vertical);
        let start = area.y + structs - offset;
        for (index, (relative, length)) in slices.into_iter().enumerate() {
            rects[index] = Rect::new(area.x, start + relative, area.w, length);
        }
    } else {
        let structs = if count == 1 {
            0.0
        } else {
            sanitize_non_negative(options.scroller_structs).min(area.w / 2.0)
        };
        let usable = (area.w - 2.0 * structs).max(0.0);
        let slices = weighted_slices(usable, clients, gaps.inner_horizontal);
        let start = area.x + structs - offset;
        for (index, (relative, length)) in slices.into_iter().enumerate() {
            rects[index] = Rect::new(start + relative, area.y, length, area.h);
        }
    }
    rects
}

/// Equal slices when no client carries a proportion, weighted otherwise.
fn weighted_slices(usable: f64, clients: &[ClientSpec], gap: f64) -> Vec<(f64, f64)> {
    let count = clients.len();
    let weights: Vec<f64> = clients
        .iter()
        .map(|c| {
            if c.proportion > 0.0 {
                c.proportion
            } else if clients.iter().any(|c| c.proportion > 0.0) {
                0.0
            } else {
                1.0
            }
        })
        .collect();
    let total: f64 = weights.iter().sum();
    if total <= 0.0 || weights.iter().all(|w| (*w - 1.0).abs() < f64::EPSILON) {
        return linear_slices(usable, count, gap);
    }
    let gap = sanitize_non_negative(gap);
    let avail = (usable - gap * (count - 1).max(0) as f64).max(0.0);
    let mut out = Vec::with_capacity(count);
    let mut pos = 0.0;
    for (i, w) in weights.iter().enumerate() {
        let len = avail * w / total;
        out.push((pos, len));
        pos += len;
        if i + 1 < count {
            pos += gap;
        }
    }
    out
}
