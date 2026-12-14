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
        // Unknown clients must not take the compositor down. This is a
        // conservative fallback; known Wayland and XWayland clients use their
        // own state above.
        static FALLBACK: std::sync::OnceLock<CompositorClientState> = std::sync::OnceLock::new();
        FALLBACK.get_or_init(CompositorClientState::default)
    }

    fn commit(&mut self, surface: &WlSurface) {
        self.mark_dirty();
        self.note_backdrop_commit(surface);
        on_commit_buffer_handler::<Self>(surface);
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
                // Window content changed: glass frost below/above it
                // must recapture next present (the scene stamp only
                // folds geometry, so content-only commits otherwise
                // left dock frost stale until the next move).
                self.layer_backdrop_version =
                    self.layer_backdrop_version.wrapping_add(1);
                self.note_window_title(&window);
            }
            self.update_floating_geometry(&root);
        }

        layer_shell::handle_commit(&self.space, surface);
        xdg_shell::handle_commit(&mut self.popups, &self.space, surface);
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
