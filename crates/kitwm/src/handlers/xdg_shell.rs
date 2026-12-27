use smithay::{
    desktop::{
        PopupKind, PopupManager, Space, Window, find_popup_root_surface, get_popup_toplevel_coords,
    },
    input::{
        Seat,
        pointer::{Focus, GrabStartData as PointerGrabStartData},
    },
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Resource,
            protocol::{wl_output, wl_seat, wl_surface::WlSurface},
        },
    },
    utils::{Rectangle, Serial},
    wayland::{
        compositor::with_states,
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
            XdgToplevelSurfaceData,
        },
    },
};

use crate::{
    Kitwm,
    grabs::{MoveSurfaceGrab, ResizeSurfaceGrab},
};

impl XdgShellHandler for Kitwm {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn client_pong(&mut self, client: smithay::wayland::shell::xdg::ShellClient) {
        self.handle_wayland_pong(&client);
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        tracing::info!("new xdg toplevel");
        let window = Window::new_wayland_window(surface);
        self.add_window(window);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let root_surface = surface.wl_surface().clone();
        let active_popups: Vec<_> = PopupManager::popups_for_surface(&root_surface)
            .map(|(popup, _)| popup)
            .collect();
        for popup in active_popups {
            if let PopupKind::Xdg(xdg) = popup {
                xdg.send_popup_done();
            }
        }
        let window = self
            .space
            .elements()
            .find(|window| window.toplevel() == Some(&surface))
            .cloned();
        if let Some(window) = window {
            self.remove_window(&window);
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            let geometry = positioner.get_geometry();
            state.geometry = geometry;
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::from_resource(&seat) else {
            return;
        };

        let wl_surface = surface.wl_surface();

        if let Some(start_data) = check_grab(&seat, wl_surface, serial) {
            let Some(pointer) = seat.get_pointer() else {
                return;
            };

            let Some(window) = self
                .space
                .elements()
                .find(|w| {
                    w.toplevel()
                        .is_some_and(|t| t.wl_surface() == wl_surface)
                })
                .cloned()
            else {
                return;
            };

            let initial_window_location = self.window_frame(&window).map_or_else(
                || self.space.element_location(&window).unwrap_or_default(),
                |frame| frame.content.loc,
            );

            let grab = MoveSurfaceGrab {
                start_data,
                window,
                initial_window_location,
            };

            pointer.set_grab(self, grab, serial, Focus::Clear);
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        let Some(seat) = Seat::from_resource(&seat) else {
            return;
        };

        let wl_surface = surface.wl_surface();

        if let Some(start_data) = check_grab(&seat, wl_surface, serial) {
            let Some(pointer) = seat.get_pointer() else {
                return;
            };

            let window = self
                .space
                .elements()
                .find(|w| {
                    w.toplevel()
                        .is_some_and(|t| t.wl_surface() == wl_surface)
                })
                .cloned();
            let Some(window) = window else {
                return;
            };

            if crate::state::window_uses_buffer_content_size(&window) {
                return;
            }
            self.float_window(&window);
            self.focus_window(Some(window.clone()));
            let Some(initial_window_location) = self.space.element_location(&window) else {
                return;
            };
            let initial_window_size = crate::state::toplevel_geometry(&window).size;

            surface.with_pending_state(|state| {
                state.states.set(xdg_toplevel::State::Resizing);
            });

            surface.send_pending_configure();

            let grab = ResizeSurfaceGrab::start(
                start_data,
                window.clone(),
                edges.into(),
                Rectangle::new(initial_window_location, initial_window_size),
            );

            pointer.set_grab(self, grab, serial, Focus::Clear);

            self.edge_resize_active = true;
            self.set_window_resizing(&window, true);
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        let window = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface.wl_surface()))
            .cloned();
        if let Some(window) = window {
            if crate::state::window_uses_buffer_content_size(&window) {
                surface.send_pending_configure();
                return;
            }
            self.set_window_maximized(&window, true);
        } else {
            surface.send_pending_configure();
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        let window = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface.wl_surface()))
            .cloned();
        if let Some(window) = window {
            if crate::state::window_uses_buffer_content_size(&window) {
                surface.send_pending_configure();
                return;
            }
            self.set_window_maximized(&window, false);
        } else {
            surface.send_pending_configure();
        }
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<wl_output::WlOutput>) {
        let window = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface.wl_surface()))
            .cloned();
        if let Some(window) = window {
            if crate::state::window_uses_buffer_content_size(&window) {
                surface.send_pending_configure();
                return;
            }
            self.set_window_fullscreen(&window, true);
            self.focus_window(Some(window));
        } else {
            surface.send_pending_configure();
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        let window = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface.wl_surface()))
            .cloned();
        if let Some(window) = window {
            if crate::state::window_uses_buffer_content_size(&window) {
                surface.send_pending_configure();
                return;
            }
            self.set_window_fullscreen(&window, false);
        } else {
            surface.send_pending_configure();
        }
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        let window = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface.wl_surface()))
            .cloned();
        if let Some(window) = window {
            crate::genie::minimize(self, &window);
        }
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: wl_seat::WlSeat, _serial: Serial) {

    }
}

fn check_grab(
    seat: &Seat<Kitwm>,
    surface: &WlSurface,
    serial: Serial,
) -> Option<PointerGrabStartData<Kitwm>> {
    let pointer = seat.get_pointer()?;

    if !pointer.has_grab(serial) {
        return None;
    }

    let start_data = pointer.grab_start_data()?;

    let (focus, _) = start_data.focus.as_ref()?;

    if !focus.id().same_client_as(&surface.id()) {
        return None;
    }

    Some(start_data)
}

pub fn handle_commit(popups: &mut PopupManager, space: &Space<Window>, surface: &WlSurface) {

    use smithay::wayland::seat::WaylandFocus as _;
    if let Some(window) = space
        .elements()
        .find(|window| {
            window
                .wl_surface()
                .is_some_and(|candidate| candidate.as_ref() == surface)
        })
        .cloned()
    {
        let initial_configure_sent = with_states(surface, |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|data| data.lock().ok().map(|guard| guard.initial_configure_sent))
        })
        .unwrap_or(true);
        if let Some(toplevel) = window.toplevel()
            && !initial_configure_sent
        {
            toplevel.send_configure();
        }
    }

    popups.commit(surface);
    if let Some(popup) = popups.find_popup(surface) {
        match popup {
            PopupKind::Xdg(ref xdg) => {
                if !xdg.is_initial_configure_sent() {
                    if let Err(err) = xdg.send_configure() {
                        tracing::warn!(?err, "popup initial configure failed");
                    }
                }
            }
            PopupKind::InputMethod(ref _input_method) => {}
        }
    }
}

impl Kitwm {
    fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Ok(root) = find_popup_root_surface(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        use smithay::wayland::seat::WaylandFocus as _;
        let Some(window) = self.space.elements().find(|window| {
            window
                .wl_surface()
                .is_some_and(|candidate| candidate.as_ref() == &root)
        }) else {
            return;
        };

        let Some(output) = self.space.outputs().next() else {
            return;
        };
        let Some(output_geo) = self.space.output_geometry(output) else {
            return;
        };
        let Some(window_geo) = self.space.element_geometry(window) else {
            return;
        };

        let mut target = output_geo;
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        target.loc -= window_geo.loc;

        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}
