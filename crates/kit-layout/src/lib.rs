//! Kit's layout engine, independent of Wayland and Smithay.
//!
//! Layouts operate on logical rectangles. The caller owns client identity and
//! maps the resulting placements back to surfaces. This keeps the geometry
//! deterministic and unit-testable against the C mango implementation.
//!
//! # Arrangement model
//!
//! [`arrange`] takes a monitor [`Rect`] and a slice of [`ClientSpec`] in
//! **arrival order** (oldest first). Floating clients are skipped entirely:
//! they are not tiled, are not returned, and do not count towards smart gaps.
//! The caller keeps their existing geometry.
//!
//! Gaps follow mango's model:
//!
//! * outer gaps inset the usable area exactly once, before any splitting;
//! * inner gaps separate adjacent tiles;
//! * with [`LayoutOptions::smart_gaps`] every gap is dropped when there is
//!   exactly one tiled client.
//!
//! # Parity decisions
//!
//! The C implementation is integer-based and mixes monitor work area with
//! outer gaps while deriving the master size. `kit-layout` uses the same
//! concepts with three documented, deliberate simplifications:
//!
//! * the master factor is applied to the area **after** outer gaps, not to the
//!   raw monitor width. Mango's `(m->w.width + gappih) * mfact - gappih`
//!   makes the master column grow with the outer gap; kit keeps the two
//!   columns symmetric inside the gapped area.
//! * a huge inner or outer gap is capped so that it can never invert a
//!   rectangle. Degenerate output is therefore zero-sized rather than negative.
//! * an inner gap is subtracted from a region before the master or dwindle
//!   factor is applied, so the whole gap sits between the tiles. Mango instead
//!   splits the gap half-and-half around the ratio point (`first =
//!   length * ratio - gap / 2`). The two agree at factor `0.5`; for other
//!   factors the boundary moves by up to half a gap.
//!
//! Dwindle is derived from the tiled order instead of a persistent,
//! focus-history-dependent tree: the first client takes the split ratio and
//! the rest recurse into the remaining region, splitting along the longer side
//! of each remaining region (`w >= h` means side-by-side). With the default
//! focus-follows-newest behaviour this reproduces mango's spiral. A caller
//! that relies on a hand-resized or manually split mango tree must pass the
//! desired order explicitly.
//!
//! Scroller layouts are the simplified "equal columns" form requested by the
//! compositor: `n` tiled clients share the viewport equally in a row (or a
//! column for [`LayoutKind::VerticalScroller`]). [`LayoutOptions::scroller_offset`]
//! shifts the row/column; rectangles are not clipped, so the caller decides
//! what is visible.
//!
//! Deck layouts are the exception to non-overlap: every stack client
//! receives the same rectangle beside the masters, as in mango, and the
//! caller decides which stack window is visible on top.
//!
//! # Sanitising
//!
//! Every numeric input is sanitised. Non-finite values become zero, negative
//! sizes and gaps become zero, and coordinates are limited to [`MAX_COORD`].
//! Algorithms never panic on empty, degenerate or huge input.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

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

/// Largest absolute coordinate or extent accepted from a caller.
///
/// Any larger finite value is clamped to this limit so that derived
/// coordinates stay finite as well.
pub const MAX_COORD: f64 = 1.0e9;

/// A client identifier.
///
/// The layout crate never interprets it; it only copies it into
/// [`Placement`] values.
pub type ClientId = u64;

/// A logical rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub w: f64,
    /// Height.
    pub h: f64,
}

impl Rect {
    /// Creates a rectangle.
    #[must_use]
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    /// Right edge.
    #[must_use]
    pub fn right(self) -> f64 {
        self.x + self.w
    }

    /// Bottom edge.
    #[must_use]
    pub fn bottom(self) -> f64 {
        self.y + self.h
    }

    /// Returns a finite rectangle with a non-negative width and height.
    ///
    /// Non-finite fields become zero and finite fields are clamped to
    /// [`MAX_COORD`]. This is idempotent.
    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            x: util::sanitize(self.x),
            y: util::sanitize(self.y),
            w: util::sanitize_non_negative(self.w),
            h: util::sanitize_non_negative(self.h),
        }
    }

    /// Returns `true` when every field is finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.w.is_finite() && self.h.is_finite()
    }
}

/// Gap configuration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Gaps {
    /// Inner horizontal gap.
    pub inner_horizontal: f64,
    /// Inner vertical gap.
    pub inner_vertical: f64,
    /// Outer horizontal gap.
    pub outer_horizontal: f64,
    /// Outer vertical gap.
    pub outer_vertical: f64,
}

impl Gaps {
    /// Creates a gap configuration.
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

    /// Returns the same gaps with non-finite values and negative values
    /// replaced by zero.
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

/// A layout algorithm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutKind {
    /// Horizontal master-stack: masters in a column, the stack beside it.
    #[default]
    Horizontal,
    /// Vertical master-stack: masters in a row, the stack below it.
    Vertical,
    /// Dwindle: recursive split with a ratio.
    Dwindle,
    /// Equal-width columns in a row.
    Scroller,
    /// Equal-height columns in a column.
    VerticalScroller,
    /// One window fills the tag.
    Monocle,
    /// Equal cells in a grid with `ceil(sqrt(n))` columns.
    Grid,
    /// Transpose of [`LayoutKind::Grid`], filled column-major.
    VerticalGrid,
    /// Master side with every stack client on one shared rectangle.
    Deck,
    /// Transpose of [`LayoutKind::Deck`]: masters in a row on top.
    VerticalDeck,
    /// Masters centred, stack split between left and right columns.
    CenterMaster,
    /// Horizontal master-stack with the masters column on the right.
    RightMaster,
    /// Roughly equal-area tiles in equal-height rows.
    Fair,
    /// Transpose of [`LayoutKind::Fair`]: equal-width columns.
    VerticalFair,
}

/// Insets applied to a usable area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Insets {
    /// Top inset.
    pub top: f64,
    /// Right inset.
    pub right: f64,
    /// Bottom inset.
    pub bottom: f64,
    /// Left inset.
    pub left: f64,
}

impl Insets {
    /// Shrinks a rectangle by these insets.
    ///
    /// Negative insets expand the rectangle. The result is sanitised, so it is
    /// finite and never has a negative size.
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

/// A client as seen by the layout engine.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClientSpec {
    /// Stable identifier supplied by the caller.
    pub id: ClientId,
    /// Floating clients are not tiled and are omitted from the output.
    pub floating: bool,
    /// Whether this client may occupy a master slot.
    ///
    /// Ineligible clients always go to the stack, even when master slots are
    /// still free.
    pub master_eligible: bool,
    /// Scroller column weight; `0.0` means auto (equal share).
    pub proportion: f64,
}

impl ClientSpec {
    /// Creates a tiling, master-eligible client.
    #[must_use]
    pub const fn tiled(id: ClientId) -> Self {
        Self {
            id,
            floating: false,
            master_eligible: true,
            proportion: 0.0,
        }
    }

    /// Creates a floating client.
    ///
    /// Floating clients are omitted from layout output.
    #[must_use]
    pub const fn floating(id: ClientId) -> Self {
        Self {
            id,
            floating: true,
            master_eligible: false,
            proportion: 0.0,
        }
    }

    /// Sets the floating flag.
    #[must_use]
    pub const fn with_floating(mut self, floating: bool) -> Self {
        self.floating = floating;
        self
    }

    /// Sets master eligibility.
    #[must_use]
    pub const fn with_master_eligible(mut self, eligible: bool) -> Self {
        self.master_eligible = eligible;
        self
    }
}

/// A rectangle assigned to a client.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    /// The client this rectangle belongs to.
    pub id: ClientId,
    /// The assigned rectangle.
    pub rect: Rect,
}

/// Single-window decoration hints.
///
/// These are render-policy values, not geometry. They mirror mango's
/// `no_border_when_single` and `no_radius_when_single` options. A layout caller
/// may pass them to its renderer when exactly one client is tiled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SingleWindowDecoration {
    /// Draw no border around the only tiled client.
    pub no_border: bool,
    /// Draw no rounded corners around the only tiled client.
    pub no_radius: bool,
}

/// Options shared by every layout.
// A flat configuration struct is easier to build and serialize than a tree of
// two-variant enums; the booleans are independent mango options.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutOptions {
    /// Number of clients that should occupy master slots.
    ///
    /// It is clamped by the number of master-eligible tiled clients. Zero puts
    /// every tiled client in the stack.
    pub master_count: u32,
    /// Fraction of the gapped area given to the master side, clamped to
    /// `0.1..=0.9`.
    pub master_factor: f64,
    /// Treat the input as arrival order (oldest first) and reverse it so the
    /// newest client is laid out first.
    ///
    /// This mirrors mango inserting new clients at the head of the client
    /// list. It applies to every layout except the scrollers. Scroller layouts
    /// keep the supplied order because mango inserts scroller clients next to
    /// the focused stack instead of at the head.
    pub new_is_master: bool,
    /// Gap configuration.
    pub gaps: Gaps,
    /// Drop every gap when exactly one client is tiled.
    pub smart_gaps: bool,
    /// Put the master side on the right (horizontal) or bottom (vertical).
    ///
    /// Applies to [`LayoutKind::Horizontal`] and [`LayoutKind::Vertical`]
    /// only; layouts with a fixed master side ([`LayoutKind::RightMaster`],
    /// [`LayoutKind::Deck`], [`LayoutKind::VerticalDeck`],
    /// [`LayoutKind::CenterMaster`]) ignore it.
    pub master_on_secondary_side: bool,
    /// Ignore outer gaps in monocle layouts.
    pub monocle_no_gap: bool,
    /// Dwindle split ratio, clamped to `0.05..=0.95`.
    pub dwindle_split_ratio: f64,
    /// Force the dwindle split axis: `Some(true)` always splits side-by-side,
    /// `Some(false)` always stacks vertically, `None` picks by aspect.
    pub dwindle_force_horizontal: Option<bool>,
    /// Extra inset at the leading and trailing edge of the scroller viewport.
    ///
    /// Mango calls this `scroller_structs`; it defaults to 20 there. Kit's
    /// simplified equal-column scroller applies it to both ends of the
    /// scrolling axis.
    pub scroller_structs: f64,
    /// Pixel offset of the scroller row or column.
    ///
    /// Positive values move the content left (horizontal) or up (vertical),
    /// revealing later clients. The layout does not clip.
    pub scroller_offset: f64,
    /// Render hint: no border when only one client is tiled.
    pub no_border_when_single: bool,
    /// Render hint: no rounded corners when only one client is tiled.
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
    /// Returns the gaps that apply to a layout with `tiled_count` clients.
    ///
    /// Non-finite and negative gaps become zero. With
    /// [`smart_gaps`](Self::smart_gaps) and exactly one tiled client every gap
    /// is removed.
    #[must_use]
    pub fn effective_gaps(&self, tiled_count: usize) -> Gaps {
        if self.smart_gaps && tiled_count == 1 {
            Gaps::default()
        } else {
            self.gaps.sanitized()
        }
    }

    /// Returns the decoration hint for a layout with `tiled_count` clients.
    ///
    /// The hints only take effect when exactly one client is tiled; otherwise
    /// both fields are `false`.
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

/// Arranges every tiled client and returns the rectangle assigned to each one.
///
/// The result contains one [`Placement`] per **tiled** client, in tiling order.
/// Floating clients are omitted. Use the [`Placement::id`] to map rectangles
/// back to clients without depending on order.
///
/// The order is the arrival order with floating clients removed. When
/// [`LayoutOptions::new_is_master`] is set, stack-style layouts reverse it so
/// the newest client is laid out first; see the option for details.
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

/// Arranges every tiled client and returns rectangles in tiling order.
///
/// This is [`arrange_placements`] without client identifiers. The returned
/// vector has one entry per tiled client; floating clients are omitted and do
/// not consume a slot.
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

/// Returns the tiled clients in layout order.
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
