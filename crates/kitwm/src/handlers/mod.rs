mod compositor;
mod decoration;
pub mod ext_workspace;
pub mod hyprland;
pub mod window_export;
mod layer_shell;
pub mod screencopy;
mod session_lock;
mod xdg_shell;
mod xwayland;

use crate::Kitwm;

//
// Wl Seat
//

use smithay::input::dnd::{DnDGrab, DndGrabHandler, GrabType, Source};
use smithay::input::pointer::{Focus, PointerHandle};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Serial};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::pointer_constraints::{
    ConstraintRemove, PointerConstraint, PointerConstraintsHandler, with_pointer_constraint,
};
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::selection::data_device::{
    DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler, set_data_device_focus,
};

impl SeatHandler for Kitwm {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Kitwm> {
        &mut self.seat_state
    }

    fn cursor_image(
        &mut self,
        _seat: &Seat<Self>,
        image: smithay::input::pointer::CursorImageStatus,
    ) {
        // Smithay invokes this with the pointer-internal mutex held (the
        // leave branch of PointerInternal::motion, reached via set_grab),
        // so PointerHandle::current_focus() here would re-lock it and
        // self-deadlock the main thread. The input handler tracks the
        // focus surface in `pointer_focus_surface` instead.
        let mut changed = false;
        if let Some(surface) = &self.pointer_focus_surface {
            let same = self
                .client_cursor
                .as_ref()
                .is_some_and(|(known, status)| known == surface && status == &image);
            if !same {
                self.client_cursor = Some((surface.clone(), image.clone()));
                changed = true;
            }
        }
        if self.cursor_status != image {
            self.cursor_status = image;
            changed = true;
        }
        // Cursor-shape requests (wp_cursor_shape / wl_pointer.set_cursor,
        // including XWayland surfaces) arrive asynchronously after the
        // motion frame. Without a redraw the previous arrow stays on
        // screen over text fields and buttons.
        if changed {
            self.mark_dirty();
        }
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let dh = &self.display_handle;
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        set_data_device_focus(dh, seat, client);
    }
}

impl PointerConstraintsHandler for Kitwm {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        // Activate when the surface already has pointer focus, or when its
        // window owns keyboard focus (an X11 game that grabs the pointer on
        // click before a motion event refreshed pointer focus).
        let owns_focus = self
            .window_for_surface(surface)
            .is_some_and(|window| self.focused.as_ref() == Some(&window));
        let mut locked = false;
        if self.pointer_focus_surface.as_ref() == Some(surface) || owns_focus {
            with_pointer_constraint(surface, pointer, |constraint| {
                if let Some(constraint) = constraint {
                    if !constraint.is_active()
                        && matches!(&*constraint, PointerConstraint::Locked(_))
                    {
                        locked = true;
                    }
                    constraint.activate();
                }
            });
        }
        if locked {
            self.begin_pointer_lock(surface.clone());
        }
    }

    fn remove_constraint(
        &mut self,
        surface: &WlSurface,
        _pointer: &PointerHandle<Self>,
        _constraint_remove: ConstraintRemove,
    ) {
        let was_locked = self.locked_pointer_surface.as_ref() == Some(surface);
        if let Some((hint_surface, hint)) = self.cursor_position_hint.take()
            && &hint_surface == surface
            && let Some(window) = self.window_for_surface(surface)
            && let Some(frame) = self.window_frame(&window)
        {
            self.pointer_location = Point::from((
                f64::from(frame.content.loc.x) + hint.x,
                f64::from(frame.content.loc.y) + hint.y,
            ));
            self.mark_dirty();
        }
        if was_locked {
            self.end_pointer_lock();
        }
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        let active = with_pointer_constraint(surface, pointer, |constraint| {
            constraint.is_some_and(|constraint| constraint.is_active())
        });
        if active {
            self.cursor_position_hint = Some((surface.clone(), location));
        }
    }
}

//
// Wl Data Device
//

impl SelectionHandler for Kitwm {
    type SelectionUserData = ();
}

impl DataDeviceHandler for Kitwm {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}

impl DndGrabHandler for Kitwm {
    fn dropped(
        &mut self,
        _target: Option<smithay::input::dnd::DndTarget<'_, Self>>,
        _validated: bool,
        _seat: Seat<Self>,
        _location: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) {
        self.dnd_icon = None;
        self.mark_dirty();
    }

    fn cancelled(
        &mut self,
        _seat: Seat<Self>,
        _location: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) {
        self.dnd_icon = None;
        self.mark_dirty();
    }
}
impl WaylandDndGrabHandler for Kitwm {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        // The DnDGrab in this smithay version does not composite the
        // icon; keep it on the state and draw it above the window plane.
        self.dnd_icon = icon;
        self.mark_dirty();
        match type_ {
            GrabType::Pointer => {
                let ptr = seat.get_pointer().unwrap();
                let start_data = ptr.grab_start_data().unwrap();

                // create a dnd grab to start the operation
                let grab = DnDGrab::new_pointer(&self.display_handle, start_data, source, seat);
                ptr.set_grab(self, grab, serial, Focus::Keep);
            }
            GrabType::Touch => {
                if let Some(touch) = seat.get_touch()
                    && let Some(start_data) = touch.grab_start_data()
                {
                    let grab =
                        DnDGrab::new_touch(&self.display_handle, start_data, source, seat);
                    touch.set_grab(self, grab, serial);
                } else {
                    source.cancel();
                }
            }
        }
    }
}

//
// Wl Output & Xdg Output
//

impl OutputHandler for Kitwm {}

//
// Protocol bundle: fractional scale, idle, activation, foreign toplevels,
// data control, dmabuf, text input, security context
//

use smithay::wayland::{
    dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
    foreign_toplevel_list::{ForeignToplevelListHandler, ForeignToplevelListState},
    fractional_scale::FractionalScaleHandler,
    idle_inhibit::IdleInhibitHandler,
    idle_notify::{IdleNotifierHandler, IdleNotifierState},
    input_method::{InputMethodHandler, PopupSurface},
    keyboard_shortcuts_inhibit::{
        KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor,
    },
    security_context::{
        SecurityContext, SecurityContextHandler, SecurityContextListenerSource,
    },
    selection::{
        ext_data_control::{
            DataControlHandler as ExtDataControlHandler, DataControlState as ExtDataControlState,
        },
        primary_selection::{PrimarySelectionHandler, PrimarySelectionState},
        wlr_data_control::{
            DataControlHandler as WlrDataControlHandler, DataControlState as WlrDataControlState,
        },
    },
    text_input::TextInputActivation,
    xdg_activation::{
        XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
    },
};

impl FractionalScaleHandler for Kitwm {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        self.refresh_fractional_scale(&surface);
    }
}

impl IdleNotifierHandler for Kitwm {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

impl IdleInhibitHandler for Kitwm {
    fn inhibit(&mut self, surface: WlSurface) {
        if !self.idle_inhibited_surfaces.contains(&surface) {
            self.idle_inhibited_surfaces.push(surface);
        }
        self.idle_notifier_state.set_is_inhibited(true);
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.idle_inhibited_surfaces.retain(|s| s != &surface);
        let inhibited = !self.idle_inhibited_surfaces.is_empty();
        self.idle_notifier_state.set_is_inhibited(inhibited);
    }
}

impl XdgActivationHandler for Kitwm {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation_state
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        self.activation_state.remove_token(&token);
        let window = self
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| {
                crate::state::window_root_surface(&client.window).as_ref() == Some(&surface)
            })
            .map(|client| client.window.clone());
        if let Some(window) = window {
            let (_, class) = crate::state::window_title(&window);
            if !self.settings.input.focus_on_activate {
                tracing::debug!(%class, "ignoring activation request: focus_on_activate is off");
                return;
            }
            let requested_exe = token_data
                .app_id
                .as_deref()
                .is_some_and(crate::state::is_exe_class);
            if crate::state::is_exe_class(&class) || requested_exe {
                tracing::debug!(%class, "ignoring activation request for *.exe app");
                return;
            }
            let (target_tags, view_active) = self
                .views
                .first()
                .map(|view| {
                    let tags = view
                        .clients
                        .iter()
                        .find(|client| client.window == window)
                        .map(|client| client.tags);
                    (tags, view.active_tags)
                })
                .unwrap_or((None, 0));
            if let Some(tags) = target_tags {
                if tags != 0 && (tags & view_active) == 0 {
                    let ws_index = tags.trailing_zeros();
                    self.switch_tag(ws_index);
                }
            }
            self.focus_window(Some(window));
        }
    }
}

impl ForeignToplevelListHandler for Kitwm {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevel_state
    }
}

impl KeyboardShortcutsInhibitHandler for Kitwm {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.shortcuts_inhibit_state
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        inhibitor.activate();
        self.shortcuts_inhibitors.push(inhibitor);
    }

    fn inhibitor_destroyed(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        let surface = inhibitor.wl_surface().clone();
        self.shortcuts_inhibitors
            .retain(|i| i.wl_surface() != &surface);
    }
}

impl PrimarySelectionHandler for Kitwm {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.primary_selection_state
    }
}

impl ExtDataControlHandler for Kitwm {
    fn data_control_state(&mut self) -> &mut ExtDataControlState {
        &mut self.ext_data_control_state
    }
}

impl WlrDataControlHandler for Kitwm {
    fn data_control_state(&mut self) -> &mut WlrDataControlState {
        &mut self.wlr_data_control_state
    }
}

impl DmabufHandler for Kitwm {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: smithay::backend::allocator::dmabuf::Dmabuf,
        notifier: ImportNotifier,
    ) {
        // Imported by the backend at the next frame; see poll_dmabuf_imports.
        self.pending_dmabuf_imports.push((dmabuf, notifier));
    }
}

impl TextInputActivation for Kitwm {}

impl InputMethodHandler for Kitwm {
    fn new_popup(&mut self, surface: PopupSurface) {
        self.im_popups.push(surface);
    }

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        let wl_surface = surface.wl_surface().clone();
        self.im_popups.retain(|p| p.wl_surface() != &wl_surface);
    }

    fn popup_repositioned(&mut self, _surface: PopupSurface) {}

    fn parent_geometry(
        &self,
        parent: &WlSurface,
    ) -> smithay::utils::Rectangle<i32, smithay::utils::Logical> {
        for view in &self.views {
            for client in &view.clients {
                if crate::state::window_root_surface(&client.window).as_ref() == Some(parent) {
                    if let Some(frame) = &client.frame {
                        return frame.content;
                    }
                }
            }
        }
        smithay::utils::Rectangle::from_size(smithay::utils::Size::from((1, 1)))
    }
}

impl smithay::input::tablet::TabletSeatHandler for Kitwm {
    type ToolFocus = WlSurface;
}

impl SecurityContextHandler for Kitwm {
    fn context_created(&mut self, source: SecurityContextListenerSource, _context: SecurityContext) {
        let Some(handle) = self.loop_handle.clone() else {
            tracing::warn!("security context listener created before event loop handle");
            return;
        };
        if let Err(err) = handle.insert_source(source, |client_stream, _, data| {
            tracing::info!("wayland client connected (security context)");
            if let Err(err) = data.display_handle.insert_client(
                client_stream,
                std::sync::Arc::new(crate::state::ClientState::default()),
            ) {
                tracing::warn!(?err, "security context client insertion failed");
            }
        }) {
            tracing::warn!(?err, "security context listener insertion failed");
        }
    }
}

smithay::delegate_dispatch2!(Kitwm);
