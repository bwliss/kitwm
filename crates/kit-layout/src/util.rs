//! Numeric sanitising and shared splitting helpers.

use crate::{Gaps, MAX_COORD, Rect};

pub(crate) fn sanitize(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(-MAX_COORD, MAX_COORD)
    } else {
        0.0
    }
}

pub(crate) fn sanitize_non_negative(value: f64) -> f64 {
    sanitize(value).max(0.0)
}

pub(crate) fn sanitize_factor(value: f64, fallback: f64, min: f64, max: f64) -> f64 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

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

#[allow(clippy::cast_precision_loss)]
pub(crate) fn as_f64(value: usize) -> f64 {
    value as f64
}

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

/// Like [`linear_slices`], but a slice below its minimum grows at the others' expense.
///
/// The split stays even when the minimums don't fit together.
pub(crate) fn constrained_slices(total: f64, mins: &[f64], gap: f64) -> Vec<(f64, f64)> {
    let mut slices = linear_slices(total, mins.len(), gap);
    let Some(&(_, even)) = slices.first() else {
        return slices;
    };
    let usable = even * as_f64(mins.len());
    if mins.iter().all(|min| *min <= even) || mins.iter().sum::<f64>() > usable {
        return slices;
    }
    let gap = if mins.len() > 1 {
        slices[1].0 - even
    } else {
        0.0
    };

    let mut grown = vec![false; mins.len()];
    let share = loop {
        let taken: f64 = (mins.iter().zip(&grown))
            .filter_map(|(min, grown)| grown.then_some(*min))
            .sum();
        let rest = grown.iter().filter(|grown| !**grown).count();
        if rest == 0 {
            break 0.0;
        }
        let share = ((usable - taken) / as_f64(rest)).max(0.0);
        let mut changed = false;
        for (min, grown) in mins.iter().zip(&mut grown) {
            if !*grown && *min > share {
                *grown = true;
                changed = true;
            }
        }
        if !changed {
            break share;
        }
    };

    let mut offset = 0.0;
    for ((slice, min), grown) in slices.iter_mut().zip(mins).zip(grown) {
        let length = if grown { *min } else { share };
        *slice = (offset, length);
        offset += length + gap;
    }
    slices
}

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
