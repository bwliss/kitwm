//! Move grab is the state of a composer during which the client.

use crate::Kitwm;
use smithay::{
    desktop::Window,
    input::pointer::{
        AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
        GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent,
        GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData as PointerGrabStartData,
        MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point},
};

pub struct MoveSurfaceGrab {
    pub start_data: PointerGrabStartData<Kitwm>,
    pub window: Window,
    pub initial_window_location: Point<i32, Logical>,
}

impl PointerGrab<Kitwm> for MoveSurfaceGrab {
    fn motion(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {

        handle.motion(data, None, event);

        if data.window_is_in_grid(&self.window) {
            if data.tile_drag.is_some()
                || super::past_drag_threshold(self.start_data.location, event.location)
            {
                data.drag_tile(&self.window, self.start_data.location, event.location);
            }
            return;
        }

        if data.window_is_tiled(&self.window) {
            if !super::past_drag_threshold(self.start_data.location, event.location) {
                return;
            }
            data.float_for_drag(&self.window, self.start_data.location);
            if let Some(frame) = data.window_frame(&self.window) {
                self.initial_window_location = frame.content.loc;
            }
        }

        let delta = event.location - self.start_data.location;
        let new_location = self.initial_window_location.to_f64() + delta;
        let location = new_location.to_i32_round();
        data.move_window_frame(&self.window, location);
        data.space.raise_element(&self.window, true);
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

            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        details: AxisFrame,
    ) {
        handle.axis(data, details)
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
        handle.gesture_swipe_begin(data, event)
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event)
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event)
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event)
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event)
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event)
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event)
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut Kitwm,
        handle: &mut PointerInnerHandle<'_, Kitwm>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event)
    }

    fn start_data(&self) -> &PointerGrabStartData<Kitwm> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut Kitwm) {
        data.end_tile_drag();
    }
}
