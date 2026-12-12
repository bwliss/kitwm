//! Numeric sanitising and shared splitting helpers.

use crate::{Gaps, MAX_COORD, Rect};

/// Returns a finite value clamped to `-MAX_COORD..=MAX_COORD`.
pub(crate) fn sanitize(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(-MAX_COORD, MAX_COORD)
    } else {
        0.0
    }
}

/// Returns a finite, non-negative value clamped to `0..=MAX_COORD`.
pub(crate) fn sanitize_non_negative(value: f64) -> f64 {
    sanitize(value).max(0.0)
}

/// Returns `value` clamped to `min..=max`, or `fallback` when it is not finite.
pub(crate) fn sanitize_factor(value: f64, fallback: f64, min: f64, max: f64) -> f64 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

/// Smallest integer whose square is at least `n`.
///
/// Returns zero for `n == 0`. Computed with integer corrections around a
/// floating-point estimate so large counts stay exact.
pub(crate) fn ceil_sqrt(n: usize) -> usize {
    if n <= 1 {
        return n;
    }
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let mut root = (n as f64).sqrt().ceil() as usize;
    if root == 0 {
        root = 1;
    }
    let target = n as u128;
    while (root as u128) * (root as u128) < target {
        root += 1;
    }
    while root > 1 && ((root - 1) as u128) * ((root - 1) as u128) >= target {
        root -= 1;
    }
    root
}

/// Converts a count to `f64`.
///
/// Layout counts are small (client counts on one monitor), so the precision
/// loss is irrelevant to geometry.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn as_f64(value: usize) -> f64 {
    value as f64
}

/// Applies outer gaps to a usable area.
///
/// The gaps are capped at half of each dimension so an oversized gap collapses
/// the area to zero instead of inverting it or pushing it outside the monitor.
pub(crate) fn tiled_area(area: Rect, gaps: &Gaps) -> Rect {
    let area = area.sanitized();
    let horizontal = sanitize_non_negative(gaps.outer_horizontal).min(area.w / 2.0);
    let vertical = sanitize_non_negative(gaps.outer_vertical).min(area.h / 2.0);
    Rect {
        x: area.x + horizontal,
        y: area.y + vertical,
        w: (area.w - 2.0 * horizontal).max(0.0),
        h: (area.h - 2.0 * vertical).max(0.0),
    }
    .sanitized()
}

/// Splits `total` into `count` equal slices separated by `gap`.
///
/// Returns `(offset, length)` pairs measured from the start of the axis. The
/// gap is capped so the slices and gaps never exceed `total`; with a huge gap
/// every slice is zero-sized and the offsets remain inside the axis.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn linear_slices(total: f64, count: usize, gap: f64) -> Vec<(f64, f64)> {
    if count == 0 {
        return Vec::new();
    }
    let total = sanitize_non_negative(total);
    if count == 1 {
        return vec![(0.0, total)];
    }

    let count_f = as_f64(count);
    let gaps_f = as_f64(count - 1);
    let gap = sanitize_non_negative(gap).min(total / gaps_f);
    let usable = (total - gap * gaps_f).max(0.0);
    let length = usable / count_f;

    let mut slices = Vec::with_capacity(count);
    let mut offset = 0.0;
    for index in 0..count {
        slices.push((offset, length));
        offset += length;
        if index + 1 < count {
            offset += gap;
        }
    }
    slices
}

/// Splits one axis into two regions separated by `gap`.
///
/// Returns `(first, gap_used, second)`. `factor` is clamped to `0..=1`; a
/// non-finite factor becomes `0.5`.
pub(crate) fn split_pair(total: f64, gap: f64, factor: f64) -> (f64, f64, f64) {
    let total = sanitize_non_negative(total);
    let gap = sanitize_non_negative(gap).min(total);
    let usable = (total - gap).max(0.0);
    let factor = if factor.is_finite() {
        factor.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let first = usable * factor;
    (first, gap, usable - first)
}
