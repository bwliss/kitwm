//! XWayland integration.
//!
//! Smithay's XWM helpers own the X11 protocol details; Kit plays the window
//! manager role and feeds X11 surfaces into the same `Window`/`Space` pipeline
//! as Wayland toplevels.

use smithay::desktop::Window;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::{
    X11Surface, X11Wm, XwmHandler,
    xwm::{Reorder, XwmId},
};

use crate::Kitwm;

impl XWaylandShellHandler for Kitwm {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }
}

impl XwmHandler for Kitwm {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.xwm.as_mut().expect("X11 window manager is running")
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        // Fully transparent/tiny unnamed X11 helper windows (gsr-ui's
        // cursor/monitor probes) are answer probes, not user windows:
        // ack their configure without managing or drawing them.
        let unnamed_tiny = {
            let geo = surface.last_configure();
            surface.title().is_empty()
                && surface.class().is_empty()
                && geo.size.w <= 64
                && geo.size.h <= 64
        };
        if surface.opacity() == Some(0) || unnamed_tiny {
            let _ = surface.set_mapped(true);
            let _ = surface.configure(Some(surface.last_configure()));
            return;
        }
        let _ = surface.set_mapped(true);
        self.add_window(Window::new_x11_window(surface));
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        let location = surface.last_configure().loc;
        self.space
            .map_element(Window::new_x11_window(surface), location, true);
    }

    fn unmapped_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        let window = self
            .space
            .elements()
            .find(|window| window.x11_surface() == Some(&surface))
            .cloned();
        if let Some(window) = window {
            self.remove_window(&window);
        }
        if !surface.is_override_redirect() {
            let _ = surface.set_mapped(false);
        }
    }

    fn destroyed_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        let window = self
            .space
            .elements()
            .find(|window| window.x11_surface() == Some(&surface))
            .cloned();
        if let Some(window) = window {
            self.remove_window(&window);
        }
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        _x: Option<i32>,
        _y: Option<i32>,
        width: Option<u32>,
        height: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        // Layout owns positions; accept the requested size and let arrange_views
        // apply the final geometry.
        let mut geometry = surface.last_configure();
        if let Some(width) = width {
            geometry.size.w = width as i32;
        }
        if let Some(height) = height {
            geometry.size.h = height as i32;
        }
        let _ = surface.configure(Some(geometry));
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        geometry: Rectangle<i32, Logical>,
        _above: Option<u32>,
    ) {
        if surface.is_override_redirect() {
            let window = self
                .space
                .elements()
                .find(|window| window.x11_surface() == Some(&surface))
                .cloned();
            if let Some(window) = window {
                self.space.map_element(window, geometry.loc, false);
            }
        } else {
            let _ = surface.configure(Some(Rectangle::new(
                surface.last_configure().loc,
                geometry.size,
            )));
        }
    }

    fn maximize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_maximized(true);
        self.set_x11_fullscreen(&surface, true);
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_maximized(false);
        self.set_x11_fullscreen(&surface, false);
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_fullscreen(true);
        self.set_x11_fullscreen(&surface, true);
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        let _ = surface.set_fullscreen(false);
        self.set_x11_fullscreen(&surface, false);
    }

    fn move_request(&mut self, _xwm: XwmId, surface: X11Surface, button: u32) {
        let window = self
            .space
            .elements()
            .find(|window| window.x11_surface() == Some(&surface))
            .cloned();
        let Some(window) = window else {
            return;
        };
        self.float_window(&window);
        self.focus_window(Some(window.clone()));
        let Some(content) = self.window_frame(&window).map(|frame| frame.content) else {
            return;
        };
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let start_data = smithay::input::pointer::GrabStartData {
            focus: None,
            button,
            location: self.pointer_location,
        };
        let grab = crate::grabs::MoveSurfaceGrab {
            start_data,
            window,
            initial_window_location: content.loc,
        };
        pointer.set_grab(
            self,
            grab,
            smithay::utils::SERIAL_COUNTER.next_serial(),
            smithay::input::pointer::Focus::Clear,
        );
    }

    fn resize_request(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        button: u32,
        edges: smithay::xwayland::xwm::ResizeEdge,
    ) {
        use smithay::xwayland::xwm::ResizeEdge;
        let window = self
            .space
            .elements()
            .find(|window| window.x11_surface() == Some(&surface))
            .cloned();
        let Some(window) = window else {
            return;
        };
        self.float_window(&window);
        self.focus_window(Some(window.clone()));
        let spec = match edges {
            ResizeEdge::Top => crate::grabs::ResizeSpec {
                top: true,
                ..Default::default()
            },
            ResizeEdge::Bottom => crate::grabs::ResizeSpec {
                bottom: true,
                ..Default::default()
            },
            ResizeEdge::Left => crate::grabs::ResizeSpec {
                left: true,
                ..Default::default()
            },
            ResizeEdge::Right => crate::grabs::ResizeSpec {
                right: true,
                ..Default::default()
            },
            ResizeEdge::TopLeft => crate::grabs::ResizeSpec {
                left: true,
                top: true,
                ..Default::default()
            },
            ResizeEdge::TopRight => crate::grabs::ResizeSpec {
                right: true,
                top: true,
                ..Default::default()
            },
            ResizeEdge::BottomLeft => crate::grabs::ResizeSpec {
                left: true,
                bottom: true,
                ..Default::default()
            },
            ResizeEdge::BottomRight => crate::grabs::ResizeSpec {
                right: true,
                bottom: true,
                ..Default::default()
            },
        };
        let start_data = smithay::input::pointer::GrabStartData {
            focus: None,
            button,
            location: self.pointer_location,
        };
        self.start_edge_resize(&window, spec, start_data);
    }
}

impl Kitwm {
    /// Marks an X11 window fullscreen/maximized in Kit's tag model.
    fn set_x11_fullscreen(&mut self, surface: &X11Surface, fullscreen: bool) {
        let window = self
            .space
            .elements()
            .find(|window| window.x11_surface() == Some(surface))
            .cloned();
        if let Some(window) = window {
            self.set_window_fullscreen(&window, fullscreen);
        }
    }
}

impl smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabHandler for Kitwm {
    fn keyboard_focus_for_xsurface(
        &self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) -> Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> {
        Some(surface.clone())
    }
}
