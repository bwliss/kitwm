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
        let x11_id = surface.window_id();
        // Match the existing space element by X11 window id: each
        // Window::new_x11_window call allocates a fresh Window identity.
        let existing = self.x11_window_for_id(x11_id);
        let window = if let Some(window) = existing {
            self.space.relocate_element(&window, location);
            window
        } else {
            let window = Window::new_x11_window(surface.clone());
            self.space.map_element(window.clone(), location, false);
            window
        };
        self.assign_or_workspace(&surface);
        // Apply recorded X11 stacking constraints; the whole OR band is
        // raised above managed clients in X11 order.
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
        // X11Surface's PartialEq requires both surfaces to be alive and
        // Smithay calls handle_destroyed() before this callback, so
        // comparing by surface value never matched a destroyed window.
        // Match by X11 window id instead; otherwise killed X11 apps left
        // permanent ghost client entries.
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
        above: Option<u32>,
    ) {
        if surface.is_override_redirect() {
            // Record the X11 stacking hint even before MapNotify (Wine
            // configures the splash/menu windows before mapping them).
            self.x11_or_above.insert(surface.window_id(), above);
            // ConfigureNotify fires before MapNotify for newly created
            // override-redirect windows; only update an already-mapped
            // element. Mapping on configure created duplicate elements and
            // let unmapped helper windows accumulate in the space.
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
            // Kit owns managed window geometry; arrange_views reconfigures
            // from layout. Echoing a configure on every ConfigureNotify
            // created a configure feedback loop with clients that resize
            // themselves in response (Wine/GTK/AE), starving input.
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
        let window = self.x11_window_for_id(surface.window_id());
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
        let window = self.x11_window_for_id(surface.window_id());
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
    /// Finds a managed or unmanaged window by its X11 window id. Never
    /// compares `X11Surface` values: that `PartialEq` requires both
    /// surfaces to still be alive and fails after `handle_destroyed()`.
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

    /// Records which workspace an override-redirect X11 window belongs to.
    /// Prefer the focused/latest managed window of the same process or
    /// class (so AE splash/menus stay with AE's window even if the user
    /// already switched away); fall back to the active workspace.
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

    /// Rebuilds the override-redirect X11 window band above managed clients
    /// in the order implied by recorded X11 `above_sibling` hints.
    pub(crate) fn reorder_or_windows(&mut self) {
        let mut ors: Vec<Window> = self
            .space
            .elements()
            .filter(|w| w.x11_surface().is_some_and(|s| s.is_override_redirect()))
            .cloned()
            .collect();
        let id_of = |w: &Window| w.x11_surface().map(|s| s.window_id());
        // Bounded relaxation of stacking constraints.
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
        // Raise the band above every managed element, preserving `ors`
        // bottom-to-top order.
        for window in ors {
            self.space.raise_element(&window, false);
        }
    }

    /// Marks an X11 window fullscreen/maximized in Kit's tag model.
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
