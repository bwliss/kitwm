//! Edge and corner resizing for floating windows.
//!
//! Each of the four edges and four corners is independently toggleable through
//! `settings.input.resize_edges`. There is deliberately no edge snapping: a
//! drag only resizes the window it started on.

use smithay::{
    desktop::Window,
    input::pointer::{
        AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
        GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent,
        GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData as PointerGrabStartData,
        MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle},
};

use std::time::{Duration, Instant};

use crate::Kitwm;
use crate::settings::Input;

/// One of the eight resize zones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    /// Left edge.
    Left,
    /// Right edge.
    Right,
    /// Top edge.
    Top,
    /// Bottom edge.
    Bottom,
    /// Top-left corner.
    TopLeft,
    /// Top-right corner.
    TopRight,
    /// Bottom-left corner.
    BottomLeft,
    /// Bottom-right corner.
    BottomRight,
}

impl Zone {
    /// Parses a settings name.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().replace('_', "-").as_str() {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "top" => Some(Self::Top),
            "bottom" => Some(Self::Bottom),
            "top-left" => Some(Self::TopLeft),
            "top-right" => Some(Self::TopRight),
            "bottom-left" => Some(Self::BottomLeft),
            "bottom-right" => Some(Self::BottomRight),
            _ => None,
        }
    }
}

/// Which edges of a window a resize currently moves.
#[derive(Debug, Clone, Copy, Default)]
pub struct ResizeSpec {
    /// Move the left edge.
    pub left: bool,
    /// Move the right edge.
    pub right: bool,
    /// Move the top edge.
    pub top: bool,
    /// Move the bottom edge.
    pub bottom: bool,
}

impl ResizeSpec {
    /// Whether the spec changes geometry.
    #[must_use]
    pub fn any(self) -> bool {
        self.left || self.right || self.top || self.bottom
    }

    /// Builds the spec for a zone.
    #[must_use]
    pub fn from_zone(zone: Zone) -> Self {
        match zone {
            Zone::Left => Self {
                left: true,
                ..Self::default()
            },
            Zone::Right => Self {
                right: true,
                ..Self::default()
            },
            Zone::Top => Self {
                top: true,
                ..Self::default()
            },
            Zone::Bottom => Self {
                bottom: true,
                ..Self::default()
            },
            Zone::TopLeft => Self {
                left: true,
                top: true,
                ..Self::default()
            },
            Zone::TopRight => Self {
                right: true,
                top: true,
                ..Self::default()
            },
            Zone::BottomLeft => Self {
                left: true,
                bottom: true,
                ..Self::default()
            },
            Zone::BottomRight => Self {
                right: true,
                bottom: true,
                ..Self::default()
            },
        }
    }
}

/// Enabled resize zones.
#[derive(Debug, Clone, Copy, Default)]
pub struct ZoneMask {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
    top_left: bool,
    top_right: bool,
    bottom_left: bool,
    bottom_right: bool,
}

impl ZoneMask {
    /// Reads the configured zone list.
    #[must_use]
    pub fn from_input(input: &Input) -> Self {
        let mut mask = Self::default();
        for name in &input.resize_edges {
            match Zone::parse(name) {
                Some(Zone::Left) => mask.left = true,
                Some(Zone::Right) => mask.right = true,
                Some(Zone::Top) => mask.top = true,
                Some(Zone::Bottom) => mask.bottom = true,
                Some(Zone::TopLeft) => mask.top_left = true,
                Some(Zone::TopRight) => mask.top_right = true,
                Some(Zone::BottomLeft) => mask.bottom_left = true,
                Some(Zone::BottomRight) => mask.bottom_right = true,
                None => {}
            }
        }
        mask
    }

    /// Whether a zone is enabled.
    #[must_use]
    pub fn enabled(self, zone: Zone) -> bool {
        match zone {
            Zone::Left => self.left,
            Zone::Right => self.right,
            Zone::Top => self.top,
            Zone::Bottom => self.bottom,
            Zone::TopLeft => self.top_left,
            Zone::TopRight => self.top_right,
            Zone::BottomLeft => self.bottom_left,
            Zone::BottomRight => self.bottom_right,
        }
    }

    /// Finds the zone under a point, if it is enabled.
    #[must_use]
    pub fn zone_at(
        self,
        outer: Rectangle<i32, Logical>,
        position: Point<f64, Logical>,
        margin: i32,
    ) -> Option<Zone> {
        let margin = f64::from(margin.max(1));
        let left = position.x - f64::from(outer.loc.x);
        let right = f64::from(outer.loc.x + outer.size.w) - position.x;
        let top = position.y - f64::from(outer.loc.y);
        let bottom = f64::from(outer.loc.y + outer.size.h) - position.y;
        if left < -margin || right < -margin || top < -margin || bottom < -margin {
            return None;
        }
        let near_left = left <= margin;
        let near_right = right <= margin;
        let near_top = top <= margin;
        let near_bottom = bottom <= margin;
        let zone = match (near_left, near_right, near_top, near_bottom) {
            (true, _, true, _) => Zone::TopLeft,
            (_, true, true, _) => Zone::TopRight,
            (true, _, _, true) => Zone::BottomLeft,
            (_, true, _, true) => Zone::BottomRight,
            (true, _, _, _) => Zone::Left,
            (_, true, _, _) => Zone::Right,
            (_, _, true, _) => Zone::Top,
            (_, _, _, true) => Zone::Bottom,
            _ => return None,
        };
        self.enabled(zone).then_some(zone)
    }
}

/// Pointer grab that resizes one floating window.
///
/// The drag is computed on the frame's outer rect (titlebar included)
/// and converted back to a content rect per motion, so dragging the
/// top edge moves the bar together with the content beneath it and
/// the minimum size applies to the content, not the bar.
pub struct EdgeResizeGrab {
    start_data: PointerGrabStartData<Kitwm>,
    window: Window,
    edges: ResizeSpec,
    initial_outer: Rectangle<i32, Logical>,
    /// Reserved titlebar height inside `initial_outer` (0 with no bar).
    bar_height: i32,
    /// Last time a geometry was sent to the client. Configures are
    /// throttled to roughly frame rate: applying every raw pointer
    /// motion floods the client with configure/buffer swaps (hundreds
    /// per second) and stalls presentation behind texture uploads.
    last_applied: Instant,
    /// Latest rect seen while throttled; applied on release.
    pending: Option<Rectangle<i32, Logical>>,
}

impl EdgeResizeGrab {
    /// Creates a grab for one window.
    pub fn new(
        start_data: PointerGrabStartData<Kitwm>,
        window: Window,
        edges: ResizeSpec,
        initial_outer: Rectangle<i32, Logical>,
        bar_height: i32,
    ) -> Self {
        let now = Instant::now();
        Self {
            start_data,
            window,
            edges,
            initial_outer,
            bar_height: bar_height.max(0),
            last_applied: now.checked_sub(Duration::from_millis(16)).unwrap_or(now),
            pending: None,
        }
    }
}

/// Content rect inside an outer (bar-inclusive) rect: the titlebar
/// occupies the top `bar_height` rows, the client surface the rest.
fn content_from_outer(outer: Rectangle<i32, Logical>, bar_height: i32) -> Rectangle<i32, Logical> {
    let bar_height = bar_height.max(0).min(outer.size.h.saturating_sub(1).max(0));
    Rectangle::new(
        (outer.loc.x, outer.loc.y + bar_height).into(),
        (outer.size.w, (outer.size.h - bar_height).max(1)).into(),
    )
}

/// Resizes an outer rect by a pointer delta. Minimums apply to the
/// content, so the outer minimum height grows by the bar height.
fn resized(
    initial: Rectangle<i32, Logical>,
    edges: ResizeSpec,
    delta: Point<f64, Logical>,
    bar_height: i32,
) -> Rectangle<i32, Logical> {
    let mut rect = initial;
    let min_width = 80;
    let min_height = 60 + bar_height.max(0);
    if edges.left {
        let x = initial.loc.x + delta.x.round() as i32;
        rect.loc.x = x.min(initial.loc.x + initial.size.w - min_width);
        rect.size.w = initial.loc.x + initial.size.w - rect.loc.x;
    }
    if edges.right {
        rect.size.w = (initial.size.w + delta.x.round() as i32).max(min_width);
    }
    if edges.top {
        let y = initial.loc.y + delta.y.round() as i32;
        rect.loc.y = y.min(initial.loc.y + initial.size.h - min_height);
        rect.size.h = initial.loc.y + initial.size.h - rect.loc.y;
    }
    if edges.bottom {
        rect.size.h = (initial.size.h + delta.y.round() as i32).max(min_height);
    }
    rect
}

impl PointerGrab<Kitwm> for EdgeResizeGrab {
    fn motion(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        let delta = event.location - self.start_data.location;
        let outer = resized(self.initial_outer, self.edges, delta, self.bar_height);
        let rect = content_from_outer(outer, self.bar_height);
        let now = Instant::now();
        if now.duration_since(self.last_applied) >= Duration::from_millis(16) {
            self.last_applied = now;
            self.pending = None;
            data.set_window_geometry(&self.window, rect);
        } else {
            self.pending = Some(rect);
        }
    }

    fn relative_motion(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if !handle.current_pressed().contains(&self.start_data.button) {
            if let Some(rect) = self.pending.take() {
                data.set_window_geometry(&self.window, rect);
            }
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        details: AxisFrame,
    ) {
        handle.axis(data, details);
    }

    fn frame(&mut self, data: &mut Kitwm, handle: &mut PointerInnerHandle<'_, Kitwm>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &PointerGrabStartData<Kitwm> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut Kitwm) {
        // Release paths other than the button handler (grab stolen,
        // focus lost) reach unset without applying the throttled
        // final rect; apply it here so the drag result is not lost.
        if let Some(rect) = self.pending.take() {
            data.set_window_geometry(&self.window, rect);
        }
        data.note_edge_drag_released(&self.window);
        data.set_window_resizing(&self.window, false);
        data.edge_resize_active = false;
        for view in &mut data.views {
            for client in &mut view.clients {
                if client.window == self.window {
                    client.decoration_frozen = false;
                    client.shadow_regen_at = None;
                    client.border_regen_at = None;
                    client.shadow_seen_size = (0, 0);
                    client.border_seen_size = (0, 0);
                    client.titlebar.force_raster();
                }
            }
        }
        data.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_input() -> Input {
        Input::default()
    }

    #[test]
    fn zones_can_be_disabled_individually() {
        let mut input = all_input();
        input.resize_edges = vec!["right".into()];
        let mask = ZoneMask::from_input(&input);
        let rect = Rectangle::new((100, 100).into(), (400, 300).into());
        assert_eq!(
            mask.zone_at(rect, (499.0, 250.0).into(), 8),
            Some(Zone::Right)
        );
        assert_eq!(mask.zone_at(rect, (101.0, 250.0).into(), 8), None);
        assert_eq!(mask.zone_at(rect, (250.0, 101.0).into(), 8), None);
        assert_eq!(mask.zone_at(rect, (101.0, 101.0).into(), 8), None);
    }

    #[test]
    fn corners_are_independent_of_edges() {
        let mut input = all_input();
        input.resize_edges = vec!["top-left".into()];
        let mask = ZoneMask::from_input(&input);
        let rect = Rectangle::new((0, 0).into(), (400, 300).into());
        assert_eq!(
            mask.zone_at(rect, (3.0, 3.0).into(), 8),
            Some(Zone::TopLeft)
        );
        assert_eq!(mask.zone_at(rect, (3.0, 150.0).into(), 8), None);
    }

    #[test]
    fn resize_geometry_keeps_minimums() {
        let rect = Rectangle::new((100, 100).into(), (400, 300).into());
        let edges = ResizeSpec {
            left: true,
            top: true,
            ..ResizeSpec::default()
        };
        let resized = resized(rect, edges, (1000.0, 1000.0).into(), 0);
        assert_eq!(resized.size.w, 80);
        assert_eq!(resized.size.h, 60);
        assert_eq!(resized.loc.x, 420);
        assert_eq!(resized.loc.y, 340);
    }

    #[test]
    fn resize_geometry_accounts_for_titlebar() {
        // Outer rect includes a 35px titlebar; the content minimums
        // (80x60) still apply to the client surface below the bar.
        let outer = Rectangle::new((100, 100).into(), (400, 300).into());
        let edges = ResizeSpec {
            left: true,
            top: true,
            ..ResizeSpec::default()
        };
        let shrunk = resized(outer, edges, (1000.0, 1000.0).into(), 35);
        assert_eq!(shrunk.size, (80, 95).into());
        assert_eq!(shrunk.loc, (420, 305).into());
        let content = content_from_outer(shrunk, 35);
        assert_eq!(content.size, (80, 60).into());
        assert_eq!(content.loc, (420, 340).into());
        // Dragging the top edge up 50 grows the bar+content frame by
        // 50 with the bar height unchanged.
        let grown = resized(
            outer,
            ResizeSpec {
                top: true,
                ..ResizeSpec::default()
            },
            (0.0, -50.0).into(),
            35,
        );
        let content = content_from_outer(grown, 35);
        assert_eq!(content.loc, (100, 85).into());
        assert_eq!(content.size, (400, 315).into());
    }
}
