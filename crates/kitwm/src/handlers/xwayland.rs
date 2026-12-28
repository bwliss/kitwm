//! XWayland integration.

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

        let unnamed_tiny = {
            let geo = surface.last_configure();
            surface.title().is_empty()
                && surface.class().is_empty()
                && geo.size.w <= 64
                && geo.size.h <= 64
        };
        if surface.opacity() == Some(0) || unnamed_tiny {
            // Overlays map an invisible window to learn which screen is in use,
            // and read the answer from where it is placed.
            let mut geometry = surface.last_configure();
            if let Some(output) = self
                .space
                .outputs()
                .next()
                .and_then(|output| self.space.output_geometry(output))
            {
                geometry.loc.x = output.loc.x + (output.size.w - geometry.size.w) / 2;
                geometry.loc.y = output.loc.y + (output.size.h - geometry.size.h) / 2;
            }
            let _ = surface.set_mapped(true);
            let _ = surface.configure(Some(geometry));
            return;
        }
        let _ = surface.set_mapped(true);
        self.add_window(Window::new_x11_window(surface));
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        let location = surface.last_configure().loc;
        let x11_id = surface.window_id();

        let existing = self.x11_window_for_id(x11_id);
        if let Some(window) = existing {
            self.space.relocate_element(&window, location);
        } else {
            let window = Window::new_x11_window(surface.clone());
            self.space.map_element(window.clone(), location, false);
        }
        self.assign_or_workspace(&surface);

        self.reorder_or_windows();
        self.mark_dirty();
    }

    fn unmapped_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        let id = surface.window_id();
        let managed = self
            .x11_window_for_id(id)
            .filter(|window| self.window_is_managed(window));
        if let Some(window) = managed {
            self.remove_window(&window);
        }
        if surface.is_override_redirect() {
            self.x11_or_above.remove(&id);
            self.x11_or_workspaces.remove(&id);
            if let Some(window) = self.x11_window_for_id(id) {
                if !self.window_is_managed(&window) {
                    self.space.unmap_elem(&window);
                }
            }
            self.reorder_or_windows();
            self.mark_dirty();
        } else {
            let _ = surface.set_mapped(false);
        }
    }

    fn destroyed_window(&mut self, _xwm: XwmId, surface: X11Surface) {
        let id = surface.window_id();
        self.x11_or_above.remove(&id);
        self.x11_or_workspaces.remove(&id);

        let managed = self
            .x11_window_for_id(id)
            .filter(|window| self.window_is_managed(window));
        if let Some(window) = managed {
            self.remove_window(&window);
        } else if let Some(window) = self.x11_window_for_id(id) {
            self.space.unmap_elem(&window);
        }
        self.reorder_or_windows();
        self.mark_dirty();
    }

    fn active_window_request(
        &mut self,
        _xwm: XwmId,
        surface: X11Surface,
        _timestamp: u32,
        _currently_active_window: Option<X11Surface>,
    ) {
        let class = surface.class();
        if crate::state::is_exe_class(&class) {
            tracing::debug!(%class, "ignoring activation request from *.exe window");
            return;
        }
        let Some(window) = self.x11_window_for_id(surface.window_id()) else {
            return;
        };
        let visible = self.views.first().is_some_and(|view| {
            view.clients
                .iter()
                .find(|client| client.window == window)
                .is_some_and(|client| {
                    !client.minimized && view.client_visible_on(client, view.active_tags)
                })
        });
        if visible {
            self.focus_window(Some(window));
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
        let mut geometry = surface.last_configure();
        // The layout owns the size of anything that isn't floating.
        if self.x11_window_for_id(surface.window_id()).is_some_and(|window| {
            self.window_frame(&window).is_some()
                && (self.window_is_tiled(&window) || surface.is_fullscreen())
        }) {
            let _ = surface.configure(Some(geometry));
            return;
        }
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
        above: Option<u32>,
    ) {
        if surface.is_override_redirect() {

            self.x11_or_above.insert(surface.window_id(), above);

            let window = self
                .space
                .elements()
                .find(|window| {
                    window
                        .x11_surface()
                        .is_some_and(|s| s.window_id() == surface.window_id())
                })
                .cloned();
            if let Some(window) = window {
                self.space.relocate_element(&window, geometry.loc);
                self.reorder_or_windows();
            }
            self.mark_dirty();
        } else {

        }
    }

    fn maximize_request(&mut self, _xwm: XwmId, surface: X11Surface) {
        if self
            .x11_window_for_id(surface.window_id())
            .is_some_and(|window| self.ignores_startup_maximize(&window))
        {
            let _ = surface.set_maximized(false);
            return;
        }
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
        let window = self.x11_window_for_id(surface.window_id());
        let Some(window) = window else {
            return;
        };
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
        let window = self.x11_window_for_id(surface.window_id());
        let Some(window) = window else {
            return;
        };
        if self.window_is_tiled(&window) {
            return;
        }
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

    fn ping_acked(&mut self, _xwm: XwmId, surface: X11Surface, _timestamp: u32) {
        self.handle_x11_pong(surface.window_id());
    }

    fn disconnected(&mut self, _xwm: XwmId) {
        self.xwm = None;
        self.x11_or_above.clear();
        self.x11_or_workspaces.clear();
        self.rearm_lazy_xwayland();
    }
}

impl Kitwm {

    pub(crate) fn x11_window_for_id(&self, id: u32) -> Option<Window> {
        self.views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| {
                client
                    .window
                    .x11_surface()
                    .is_some_and(|surface| surface.window_id() == id)
            })
            .map(|client| client.window.clone())
            .or_else(|| {
                self.space
                    .elements()
                    .find(|window| {
                        window
                            .x11_surface()
                            .is_some_and(|surface| surface.window_id() == id)
                    })
                    .cloned()
            })
    }

    fn assign_or_workspace(&mut self, surface: &X11Surface) {
        let id = surface.window_id();
        if self.x11_or_workspaces.contains_key(&id) {
            return;
        }
        let pid = surface.pid();
        let class = surface.class();
        let mut pick: Option<(u8, crate::state::X11OrWorkspace)> = None;
        for view in &self.views {
            for client in &view.clients {
                let (_, app_id) = crate::state::window_title(&client.window);
                let pid_match = pid.is_some()
                    && client
                        .window
                        .x11_surface()
                        .and_then(|s| s.pid())
                        == pid;
                let class_match =
                    !class.is_empty() && app_id.eq_ignore_ascii_case(&class);
                if !pid_match && !class_match {
                    continue;
                }
                let priority = if self.focused.as_ref() == Some(&client.window) {
                    0
                } else if view.client_visible_on(client, view.active_tags) {
                    1
                } else {
                    2
                };
                if pick.as_ref().is_none_or(|(best, _)| priority < *best) {
                    pick = Some((
                        priority,
                        crate::state::X11OrWorkspace {
                            tags: client.tags,
                            special: client.special.clone(),
                        },
                    ));
                }
                if priority == 0 {
                    break;
                }
            }
            if pick.as_ref().is_some_and(|(best, _)| *best == 0) {
                break;
            }
        }
        let owner = pick.map(|(_, ws)| ws).unwrap_or_else(|| {
            let view = self.views.first();
            crate::state::X11OrWorkspace {
                tags: view.map_or(1, |view| view.active_tags),
                special: view.and_then(|view| view.active_special.clone()),
            }
        });
        self.x11_or_workspaces.insert(id, owner);
    }

    pub(crate) fn reorder_or_windows(&mut self) {
        let mut ors: Vec<Window> = self
            .space
            .elements()
            .filter(|w| w.x11_surface().is_some_and(|s| s.is_override_redirect()))
            .cloned()
            .collect();
        let id_of = |w: &Window| w.x11_surface().map(|s| s.window_id());

        for _ in 0..(ors.len() * ors.len() + 1) {
            let mut moved = false;
            for i in 0..ors.len() {
                let Some(id) = id_of(&ors[i]) else {
                    continue;
                };
                let Some(above) = self.x11_or_above.get(&id).copied() else {
                    continue;
                };
                match above {
                    Some(above_id) => {
                        let Some(j) = ors
                            .iter()
                            .position(|w| id_of(w) == Some(above_id))
                        else {
                            continue;
                        };
                        if i < j {
                            let w = ors.remove(i);
                            let nj = ors
                                .iter()
                                .position(|w| id_of(w) == Some(above_id))
                                .unwrap_or(ors.len());
                            ors.insert(nj + 1, w);
                            moved = true;
                            break;
                        }
                    }
                    None if i > 0 => {
                        let w = ors.remove(i);
                        ors.insert(0, w);
                        moved = true;
                        break;
                    }
                    None => {}
                }
            }
            if !moved {
                break;
            }
        }

        for window in ors {
            self.space.raise_element(&window, false);
        }
    }

    fn set_x11_fullscreen(&mut self, surface: &X11Surface, fullscreen: bool) {
        if let Some(window) = self.x11_window_for_id(surface.window_id()) {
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
