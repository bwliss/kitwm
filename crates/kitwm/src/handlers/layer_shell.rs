//! `wlr-layer-shell` integration.

use smithay::{
    desktop::{LayerSurface, Space, Window, WindowSurfaceType, layer_map_for_output},
    output::Output,
    reexports::wayland_server::protocol::{
        wl_output,
        wl_surface::{self, WlSurface},
    },
    wayland::{
        compositor::with_states,
        shell::wlr_layer::{
            Layer, LayerSurface as WlrLayerSurface, LayerSurfaceConfigure, LayerSurfaceData,
            WlrLayerShellHandler, WlrLayerShellState,
        },
    },
};

use crate::Kitwm;

/// Sends the initial configure for a layer surface after its first commit.
///
/// Smithay deliberately does not send an initial configure from `arrange()`;
/// the protocol requires it in response to the client's first commit, after
/// the client has had a chance to set its size and anchors.
pub fn handle_commit(space: &Space<Window>, surface: &WlSurface) {
    let Some(output) = space.outputs().find(|output| {
        layer_map_for_output(output)
            .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
            .is_some()
    }) else {
        return;
    };

    let initial_configure_sent = with_states(surface, |states| {
        states
            .data_map
            .get::<LayerSurfaceData>()
            .map(|data| data.lock().unwrap().initial_configure_sent)
    })
    .unwrap_or_default();

    let mut map = layer_map_for_output(output);
    map.arrange();
    if !initial_configure_sent
        && let Some(layer) = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
    {
        layer.layer_surface().send_configure();
    }
}

impl WlrLayerShellHandler for Kitwm {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        wl_output: Option<wl_output::WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let Some(output) = wl_output
            .as_ref()
            .and_then(Output::from_resource)
            .or_else(|| self.space.outputs().next().cloned())
        else {
            tracing::warn!("layer surface {namespace:?} arrived without an output");
            return;
        };

        tracing::info!(namespace, output = %output.name(), "new layer surface");
        let mut map = layer_map_for_output(&output);
        if let Err(err) = map.map_layer(&LayerSurface::new(surface, namespace)) {
            tracing::warn!(?err, "failed to map layer surface");
        }
        let changed = map.arrange();
        tracing::info!(
            changed,
            layers = map.layers().count(),
            output = %output.name(),
            "layer map arranged"
        );
        drop(map);
        if Kitwm::zdebug() {
            tracing::debug!(zorder = %self.layer_dump(), "after new_layer_surface");
        }
    }

    fn ack_configure(
        &mut self,
        surface: wl_surface::WlSurface,
        _configure: LayerSurfaceConfigure,
    ) {
        // Exclusive overlays (screenshot/lock UI) get keyboard focus as
        // soon as they are configured: waiting for the pointer to move
        // meant Escape did nothing until a motion event arrived.
        use smithay::wayland::shell::wlr_layer::KeyboardInteractivity;
        if self.layer_keyboard_interactivity(&surface) == Some(KeyboardInteractivity::Exclusive)
            && let Some(keyboard) = self.seat.get_keyboard()
        {
            let serial = smithay::utils::SERIAL_COUNTER.next_serial();
            keyboard.set_focus(self, Some(surface), serial);
        }
        self.arrange_layers();
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        if let Some((mut map, layer)) = self.space.outputs().find_map(|output| {
            let map = layer_map_for_output(output);
            let layer = map
                .layers()
                .find(|layer| layer.layer_surface() == &surface)
                .cloned()?;
            Some((map, layer))
        }) {
            map.unmap_layer(&layer);
            map.arrange();
        }
        // Restore keyboard focus to the focused window if the dead
        // surface held it (closed overlay).
        {
            use smithay::wayland::seat::WaylandFocus as _;
            let gone = surface.wl_surface().clone();
            if let Some(keyboard) = self.seat.get_keyboard()
                && keyboard.current_focus().as_ref() == Some(&gone)
            {
                let serial = smithay::utils::SERIAL_COUNTER.next_serial();
                let target = self
                    .focused
                    .as_ref()
                    .and_then(|w| w.wl_surface().map(|s| s.into_owned()));
                keyboard.set_focus(self, target, serial);
            }
        }
        if Kitwm::zdebug() {
            tracing::debug!(zorder = %self.layer_dump(), "after layer_destroyed");
        }
    }
}
