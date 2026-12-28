//! Kit's layout engine, independent of Wayland and Smithay.

#![deny(unsafe_op_in_unsafe_fn)]

use serde::{Deserialize, Serialize};

mod center;
mod deck;
mod dwindle;
mod fair;
mod grid;
mod monocle;
mod scroller;
mod stack;
mod util;

#[cfg(test)]
mod tests;

pub const MAX_COORD: f64 = 1.0e9;

pub type ClientId = u64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {

    pub x: f64,

    pub y: f64,

    pub w: f64,

    pub h: f64,
}

impl Rect {

    #[must_use]
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    #[must_use]
    pub fn right(self) -> f64 {
        self.x + self.w
    }

    #[must_use]
    pub fn bottom(self) -> f64 {
        self.y + self.h
    }

    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            x: util::sanitize(self.x),
            y: util::sanitize(self.y),
            w: util::sanitize_non_negative(self.w),
            h: util::sanitize_non_negative(self.h),
        }
    }

    #[must_use]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.w.is_finite() && self.h.is_finite()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Gaps {

    pub inner_horizontal: f64,

    pub inner_vertical: f64,

    pub outer_horizontal: f64,

    pub outer_vertical: f64,
}

impl Gaps {

    #[must_use]
    pub const fn new(
        inner_horizontal: f64,
        inner_vertical: f64,
        outer_horizontal: f64,
        outer_vertical: f64,
    ) -> Self {
        Self {
            inner_horizontal,
            inner_vertical,
            outer_horizontal,
            outer_vertical,
        }
    }

    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            inner_horizontal: util::sanitize_non_negative(self.inner_horizontal),
            inner_vertical: util::sanitize_non_negative(self.inner_vertical),
            outer_horizontal: util::sanitize_non_negative(self.outer_horizontal),
            outer_vertical: util::sanitize_non_negative(self.outer_vertical),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutKind {

    #[default]
    Horizontal,

    Vertical,

    Dwindle,

    Scroller,

    VerticalScroller,

    Monocle,

    Grid,

    VerticalGrid,

    Deck,

    VerticalDeck,

    CenterMaster,

    RightMaster,

    Fair,

    VerticalFair,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Insets {

    pub top: f64,

    pub right: f64,

    pub bottom: f64,

    pub left: f64,
}

impl Insets {

    #[must_use]
    pub fn apply(self, area: Rect) -> Rect {
        let area = area.sanitized();
        let left = util::sanitize(self.left);
        let right = util::sanitize(self.right);
        let top = util::sanitize(self.top);
        let bottom = util::sanitize(self.bottom);
        Rect {
            x: area.x + left,
            y: area.y + top,
            w: (area.w - left - right).max(0.0),
            h: (area.h - top - bottom).max(0.0),
        }
        .sanitized()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClientSpec {

    pub id: ClientId,

    pub floating: bool,

    pub master_eligible: bool,

    pub proportion: f64,

    /// Smallest useful size. Grids widen the track when there is room for it.
    #[serde(default)]
    pub min_width: f64,

    #[serde(default)]
    pub min_height: f64,
}

impl ClientSpec {

    #[must_use]
    pub const fn tiled(id: ClientId) -> Self {
        Self {
            id,
            floating: false,
            master_eligible: true,
            proportion: 0.0,
            min_width: 0.0,
            min_height: 0.0,
        }
    }

    #[must_use]
    pub const fn floating(id: ClientId) -> Self {
        Self {
            id,
            floating: true,
            master_eligible: false,
            proportion: 0.0,
            min_width: 0.0,
            min_height: 0.0,
        }
    }

    #[must_use]
    pub const fn with_floating(mut self, floating: bool) -> Self {
        self.floating = floating;
        self
    }

    #[must_use]
    pub const fn with_min_size(mut self, width: f64, height: f64) -> Self {
        self.min_width = width;
        self.min_height = height;
        self
    }

    #[must_use]
    pub const fn with_master_eligible(mut self, eligible: bool) -> Self {
        self.master_eligible = eligible;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {

    pub id: ClientId,

    pub rect: Rect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SingleWindowDecoration {

    pub no_border: bool,

    pub no_radius: bool,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutOptions {

    pub master_count: u32,

    pub master_factor: f64,

    pub new_is_master: bool,

    pub gaps: Gaps,

    pub smart_gaps: bool,

    pub master_on_secondary_side: bool,

    pub monocle_no_gap: bool,

    pub dwindle_split_ratio: f64,

    pub dwindle_force_horizontal: Option<bool>,

    pub scroller_structs: f64,

    pub scroller_offset: f64,

    pub no_border_when_single: bool,

    pub no_radius_when_single: bool,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        Self {
            master_count: 1,
            master_factor: 0.55,
            new_is_master: true,
            gaps: Gaps::default(),
            smart_gaps: false,
            master_on_secondary_side: false,
            monocle_no_gap: false,
            dwindle_split_ratio: 0.5,
            dwindle_force_horizontal: None,
            scroller_structs: 20.0,
            scroller_offset: 0.0,
            no_border_when_single: false,
            no_radius_when_single: false,
        }
    }
}

impl LayoutOptions {

    #[must_use]
    pub fn effective_gaps(&self, tiled_count: usize) -> Gaps {
        if self.smart_gaps && tiled_count == 1 {
            Gaps::default()
        } else {
            self.gaps.sanitized()
        }
    }

    #[must_use]
    pub fn single_window_decoration(&self, tiled_count: usize) -> SingleWindowDecoration {
        if tiled_count == 1 {
            SingleWindowDecoration {
                no_border: self.no_border_when_single,
                no_radius: self.no_radius_when_single,
            }
        } else {
            SingleWindowDecoration::default()
        }
    }

    fn master_factor_value(&self) -> f64 {
        util::sanitize_factor(self.master_factor, 0.55, 0.1, 0.9)
    }

    fn dwindle_ratio_value(&self) -> f64 {
        util::sanitize_factor(self.dwindle_split_ratio, 0.5, 0.05, 0.95)
    }
}

#[must_use]
pub fn arrange_placements(
    kind: LayoutKind,
    area: Rect,
    clients: &[ClientSpec],
    options: &LayoutOptions,
) -> Vec<Placement> {
    let order = tiled_order(kind, clients, options);
    let specs: Vec<ClientSpec> = order.iter().map(|client| **client).collect();
    let rects = arrange_tiled(kind, area, &specs, options);
    order
        .into_iter()
        .zip(rects)
        .map(|(client, rect)| Placement {
            id: client.id,
            rect: rect.sanitized(),
        })
        .collect()
}

#[must_use]
pub fn arrange(
    kind: LayoutKind,
    area: Rect,
    clients: &[ClientSpec],
    options: &LayoutOptions,
) -> Vec<Rect> {
    arrange_placements(kind, area, clients, options)
        .into_iter()
        .map(|placement| placement.rect)
        .collect()
}

fn tiled_order<'a>(
    kind: LayoutKind,
    clients: &'a [ClientSpec],
    options: &LayoutOptions,
) -> Vec<&'a ClientSpec> {
    let mut order: Vec<&ClientSpec> = clients.iter().filter(|client| !client.floating).collect();
    let reverses = options.new_is_master
        && !matches!(kind, LayoutKind::Scroller | LayoutKind::VerticalScroller);
    if reverses {
        order.reverse();
    }
    order
}

fn arrange_tiled(
    kind: LayoutKind,
    area: Rect,
    clients: &[ClientSpec],
    options: &LayoutOptions,
) -> Vec<Rect> {
    match kind {
        LayoutKind::Horizontal => stack::arrange(true, None, area, clients, options),
        LayoutKind::Vertical => stack::arrange(false, None, area, clients, options),
        LayoutKind::Dwindle => dwindle::arrange(area, clients, options),
        LayoutKind::Scroller => scroller::arrange(false, area, clients, options),
        LayoutKind::VerticalScroller => scroller::arrange(true, area, clients, options),
        LayoutKind::Monocle => monocle::arrange(area, clients, options),
        LayoutKind::Grid => grid::arrange(false, area, clients, options),
        LayoutKind::VerticalGrid => grid::arrange(true, area, clients, options),
        LayoutKind::Deck => deck::arrange(false, area, clients, options),
        LayoutKind::VerticalDeck => deck::arrange(true, area, clients, options),
        LayoutKind::CenterMaster => center::arrange(area, clients, options),
        LayoutKind::RightMaster => stack::arrange(true, Some(true), area, clients, options),
        LayoutKind::Fair => fair::arrange(false, area, clients, options),
        LayoutKind::VerticalFair => fair::arrange(true, area, clients, options),
    }
}
