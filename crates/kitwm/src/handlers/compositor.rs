use crate::{Kitwm, grabs::resize_grab, state::ClientState};
use smithay::{
    backend::renderer::utils::on_commit_buffer_handler,
    reexports::wayland_server::{
        Client,
        protocol::{wl_buffer, wl_surface::WlSurface},
    },
    wayland::{
        buffer::BufferHandler,
        compositor::{
            CompositorClientState, CompositorHandler, CompositorState, get_parent,
            is_sync_subsurface,
        },
        shm::{ShmHandler, ShmState},
    },
};

use super::{layer_shell, xdg_shell};

impl CompositorHandler for Kitwm {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        if let Some(state) = client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &state.compositor_state;
        }
        if let Some(state) = client.get_data::<ClientState>() {
            return &state.compositor_state;
        }

        static FALLBACK: std::sync::OnceLock<CompositorClientState> = std::sync::OnceLock::new();
        FALLBACK.get_or_init(CompositorClientState::default)
    }

    fn commit(&mut self, surface: &WlSurface) {
        if !self.surface_commit_is_hidden_window(surface) && !self.is_pacing_surface(surface) {
            self.mark_dirty();
            self.note_backdrop_commit(surface);
        }
        let had_buffer = crate::scene::surface_has_buffer(surface);
        on_commit_buffer_handler::<Self>(surface);
        let hidden = had_buffer && !crate::scene::surface_has_buffer(surface);
        crate::cursor::follow_cursor_offset(self, surface);
        let toplevel = self.managed_window_for_surface(surface);
        if let Some(window) = &toplevel {
            self.update_window_constraints(window);
        }
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            use smithay::wayland::seat::WaylandFocus as _;
            let found = self
                .space
                .elements()
                .find(|w| {
                    w.wl_surface()
                        .is_some_and(|surface| surface.as_ref() == &root)
                })
                .cloned();
            if let Some(window) = found {
                window.on_commit();
                if let Some(client) = self
                    .views
                    .iter_mut()
                    .flat_map(|view| view.clients.iter_mut())
                    .find(|client| client.window == window)
                {
                    client.last_look.stale = true;
                }
                self.follow_window_inset(&window);
                self.hold_layout_size(&window);
                self.note_window_title(&window);
            }
            self.update_floating_geometry(&root);
        }

        layer_shell::handle_commit(&self.space, surface);
        xdg_shell::handle_commit(&mut self.popups, toplevel.as_ref(), surface, hidden);
        resize_grab::handle_commit(&mut self.space, surface);
    }
}

impl BufferHandler for Kitwm {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for Kitwm {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}
