//! Hyprland extensions Lucid depends on, plus wlr foreign toplevels.
//!
//! - `hyprland_focus_grab_v1`: click-outside dismissal for panels/menus.
//! - `hyprland_toplevel_export_v1`: per-window preview capture (Quickshell's
//!   `ScreencopyView` toplevel backend), resolved through wlr handles.
//! - `wlr-foreign-toplevel-management`: handle list QS matches previews by.
//!
//! Protocol types are generated from the fork's XMLs in `protocols/`.

use std::sync::{Arc, Mutex};

use smithay::{
    output::Output,
    reexports::wayland_server::{
        Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
        backend::GlobalId,
        protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
    },
    utils::IsAlive as _,
    wayland::{Dispatch2, GlobalDispatch2},
};

pub mod focus_gen {
    use wayland_server;
    #[allow(
        dead_code,
        non_camel_case_types,
        unused_imports,
        missing_docs,
        clippy::all
    )]
    pub mod __interfaces {
        use wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/hyprland-focus-grab-v1.xml");
    }
    use __interfaces::*;
    pub mod server {
        use super::__interfaces::*;
        use wayland_server;
        use wayland_server::protocol::*;
        wayland_scanner::generate_server_code!("protocols/hyprland-focus-grab-v1.xml");
    }
}

pub mod export_gen {
    pub use super::foreign_gen::server::zwlr_foreign_toplevel_handle_v1;
    use wayland_server;
    #[allow(
        dead_code,
        non_camel_case_types,
        unused_imports,
        missing_docs,
        clippy::all
    )]
    pub mod __interfaces {
        use super::super::foreign_gen::__interfaces::*;
        use wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/hyprland-toplevel-export-v1.xml");
    }
    use __interfaces::*;
    pub mod server {
        use super::__interfaces::*;
        pub use crate::handlers::hyprland::foreign_gen::server::zwlr_foreign_toplevel_handle_v1;
        use wayland_server;
        use wayland_server::protocol::*;
        wayland_scanner::generate_server_code!("protocols/hyprland-toplevel-export-v1.xml");
    }
}

pub mod foreign_gen {
    use wayland_server;
    #[allow(
        dead_code,
        non_camel_case_types,
        unused_imports,
        missing_docs,
        clippy::all
    )]
    pub mod __interfaces {
        use wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!(
            "protocols/wlr-foreign-toplevel-management-unstable-v1.xml"
        );
    }
    use __interfaces::*;
    pub mod server {
        use super::__interfaces::*;
        use wayland_server;
        use wayland_server::protocol::*;
        wayland_scanner::generate_server_code!(
            "protocols/wlr-foreign-toplevel-management-unstable-v1.xml"
        );
    }
}

pub use export_gen::server::hyprland_toplevel_export_frame_v1::HyprlandToplevelExportFrameV1;
pub use export_gen::server::hyprland_toplevel_export_manager_v1::HyprlandToplevelExportManagerV1;
pub use focus_gen::server::hyprland_focus_grab_manager_v1::HyprlandFocusGrabManagerV1;
pub use focus_gen::server::hyprland_focus_grab_v1::HyprlandFocusGrabV1;
pub use foreign_gen::server::zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1;
pub use foreign_gen::server::zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1;

/// Handler trait implemented by the compositor state.
pub trait HyprlandHandler {
    fn focus_grab_manager_state(&mut self) -> &mut FocusGrabManagerState;
    fn focus_grabs(&mut self) -> &mut Vec<Arc<Mutex<FocusGrabInner>>>;
    fn grab_commit(&mut self, grab: &Arc<Mutex<FocusGrabInner>>);
    fn grab_destroyed(&mut self, grab: &Arc<Mutex<FocusGrabInner>>);
    fn export_manager_state(&mut self) -> &mut ExportManagerState;
    fn export_resolve_handle(
        &self,
        handle: &ZwlrForeignToplevelHandleV1,
    ) -> (Option<smithay::desktop::Window>, Option<u64>, i32, i32);
    fn export_copy(
        &mut self,
        frame: HyprlandToplevelExportFrameV1,
        buffer: WlBuffer,
        ignore_damage: bool,
        window: smithay::desktop::Window,
        client_id: u64,
        width: i32,
        height: i32,
    );
    fn wlr_foreign_state(&mut self) -> &mut WlrForeignState;
    fn wlr_handle_request(&mut self, client_id: u64, request: WlrHandleRequest);
    fn wlr_foreign_bind(&mut self, manager: ZwlrForeignToplevelManagerV1);
}

/// Requests arriving on a wlr foreign toplevel handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WlrHandleRequest {
    SetMaximized,
    UnsetMaximized,
    SetMinimized,
    UnsetMinimized,
    Activate,
    SetFullscreen,
    UnsetFullscreen,
    Close,
}

// ============================================================================
// Focus grab
// ============================================================================

/// Inner state of one focus grab.
#[derive(Debug)]
pub struct FocusGrabInner {
    pub resource: Option<HyprlandFocusGrabV1>,
    pub committed: Vec<WlSurface>,
    pub pending_add: Vec<WlSurface>,
    pub pending_remove: Vec<WlSurface>,
    pub active: bool,
}

impl FocusGrabInner {
    pub fn new() -> Self {
        Self {
            resource: None,
            committed: Vec::new(),
            pending_add: Vec::new(),
            pending_remove: Vec::new(),
            active: false,
        }
    }

    /// Drops refs to dead surfaces; returns true if the grab cleared.
    pub fn prune_dead(&mut self) -> bool {
        self.committed.retain(|s| s.alive());
        if self.committed.is_empty() && self.active {
            self.active = false;
            if let Some(resource) = &self.resource {
                resource.cleared();
            }
            return true;
        }
        false
    }

    pub fn clear(&mut self) {
        if self.active {
            self.active = false;
            if let Some(resource) = &self.resource {
                resource.cleared();
            }
        }
    }

    pub fn whitelists(&self, surface: &WlSurface) -> bool {
        self.committed.iter().any(|s| s == surface)
    }
}

/// User data for a focus grab object.
#[derive(Debug, Clone)]
pub struct FocusGrabData {
    pub inner: Arc<Mutex<FocusGrabInner>>,
}

/// Manager delegate state.
#[derive(Debug)]
pub struct FocusGrabManagerState {
    global: GlobalId,
}

impl FocusGrabManagerState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<HyprlandFocusGrabManagerV1, FocusGrabGlobalData>,
        D: Dispatch<HyprlandFocusGrabManagerV1, FocusGrabGlobalData>,
        D: Dispatch<HyprlandFocusGrabV1, FocusGrabData>,
        D: 'static,
    {
        let global =
            display.create_global::<D, HyprlandFocusGrabManagerV1, _>(1, FocusGrabGlobalData);
        Self { global }
    }

    pub fn global(&self) -> GlobalId {
        self.global.clone()
    }
}

#[derive(Debug)]
pub struct FocusGrabGlobalData;

impl<D> GlobalDispatch2<HyprlandFocusGrabManagerV1, D> for FocusGrabGlobalData
where
    D: Dispatch<HyprlandFocusGrabManagerV1, FocusGrabGlobalData> + 'static,
{
    fn bind(
        &self,
        _state: &mut D,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<HyprlandFocusGrabManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, FocusGrabGlobalData);
    }
}

impl<D> Dispatch2<HyprlandFocusGrabManagerV1, D> for FocusGrabGlobalData
where
    D: HyprlandHandler + Dispatch<HyprlandFocusGrabV1, FocusGrabData> + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _manager: &HyprlandFocusGrabManagerV1,
        request: focus_gen::server::hyprland_focus_grab_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            focus_gen::server::hyprland_focus_grab_manager_v1::Request::CreateGrab { grab } => {
                let inner = Arc::new(Mutex::new(FocusGrabInner::new()));
                let resource = data_init.init(
                    grab,
                    FocusGrabData {
                        inner: inner.clone(),
                    },
                );
                inner.lock().unwrap().resource = Some(resource);
                state.focus_grabs().push(inner);
            }
            focus_gen::server::hyprland_focus_grab_manager_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch2<HyprlandFocusGrabV1, D> for FocusGrabData
where
    D: HyprlandHandler + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _grab: &HyprlandFocusGrabV1,
        request: focus_gen::server::hyprland_focus_grab_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            focus_gen::server::hyprland_focus_grab_v1::Request::AddSurface { surface } => {
                self.inner.lock().unwrap().pending_add.push(surface);
            }
            focus_gen::server::hyprland_focus_grab_v1::Request::RemoveSurface { surface } => {
                self.inner.lock().unwrap().pending_remove.push(surface);
            }
            focus_gen::server::hyprland_focus_grab_v1::Request::Commit => {
                let inner = self.inner.clone();
                state.grab_commit(&inner);
            }
            focus_gen::server::hyprland_focus_grab_v1::Request::Destroy => {
                let inner = self.inner.clone();
                state.grab_destroyed(&inner);
            }
            _ => unreachable!(),
        }
    }
}

// ============================================================================
// Toplevel export
// ============================================================================

/// Frame user data for toplevel export.
#[derive(Debug, Clone)]
pub struct ExportFrameData {
    pub window: Option<smithay::desktop::Window>,
    pub client_id: Option<u64>,
    pub width: i32,
    pub height: i32,
}

/// Manager delegate state.
#[derive(Debug)]
pub struct ExportManagerState {
    global: GlobalId,
}

impl ExportManagerState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<HyprlandToplevelExportManagerV1, ExportGlobalData>,
        D: Dispatch<HyprlandToplevelExportManagerV1, ExportGlobalData>,
        D: Dispatch<HyprlandToplevelExportFrameV1, ExportFrameData>,
        D: 'static,
    {
        let global =
            display.create_global::<D, HyprlandToplevelExportManagerV1, _>(2, ExportGlobalData);
        Self { global }
    }

    pub fn global(&self) -> GlobalId {
        self.global.clone()
    }
}

#[derive(Debug)]
pub struct ExportGlobalData;

impl<D> GlobalDispatch2<HyprlandToplevelExportManagerV1, D> for ExportGlobalData
where
    D: Dispatch<HyprlandToplevelExportManagerV1, ExportGlobalData> + 'static,
{
    fn bind(
        &self,
        _state: &mut D,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<HyprlandToplevelExportManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, ExportGlobalData);
    }
}

impl<D> Dispatch2<HyprlandToplevelExportManagerV1, D> for ExportGlobalData
where
    D: HyprlandHandler + Dispatch<HyprlandToplevelExportFrameV1, ExportFrameData> + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _manager: &HyprlandToplevelExportManagerV1,
        request: export_gen::server::hyprland_toplevel_export_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            export_gen::server::hyprland_toplevel_export_manager_v1::Request::CaptureToplevelWithWlrToplevelHandle {
                frame: frame_id,
                overlay_cursor: _,
                handle,
            } => {
                let (window, client_id, width, height) =
                    state.export_resolve_handle(&handle);
                let frame = data_init.init(
                    frame_id,
                    ExportFrameData {
                        window: window.clone(),
                        client_id,
                        width,
                        height,
                    },
                );
                if window.is_some() && width > 0 && height > 0 {
                    frame.buffer(
                        smithay::reexports::wayland_server::protocol::wl_shm::Format::Argb8888,
                        width as u32,
                        height as u32,
                        (width as u32) * 4,
                    );
                    frame.buffer_done();
                } else {
                    frame.failed();
                }
            }
            // Legacy hyprland-address capture: fork always fails it.
            export_gen::server::hyprland_toplevel_export_manager_v1::Request::CaptureToplevel {
                frame: frame_id,
                overlay_cursor: _,
                handle: _,
            } => {
                let frame = data_init.init(
                    frame_id,
                    ExportFrameData {
                        window: None,
                        client_id: None,
                        width: 0,
                        height: 0,
                    },
                );
                frame.failed();
            }
            export_gen::server::hyprland_toplevel_export_manager_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch2<HyprlandToplevelExportFrameV1, D> for ExportFrameData
where
    D: HyprlandHandler + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        frame: &HyprlandToplevelExportFrameV1,
        request: export_gen::server::hyprland_toplevel_export_frame_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            export_gen::server::hyprland_toplevel_export_frame_v1::Request::Copy {
                buffer,
                ignore_damage,
            } => match (&self.window, self.client_id) {
                (Some(window), Some(client_id)) => {
                    state.export_copy(
                        frame.clone(),
                        buffer,
                        ignore_damage != 0,
                        window.clone(),
                        client_id,
                        self.width,
                        self.height,
                    );
                }
                _ => frame.failed(),
            },
            export_gen::server::hyprland_toplevel_export_frame_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

// ============================================================================
// wlr foreign toplevel management
// ============================================================================

/// Manager delegate state: bound manager resources + the global.
#[derive(Debug, Default)]
pub struct WlrForeignState {
    global: Option<GlobalId>,
    pub managers: Vec<smithay::reexports::wayland_server::Weak<ZwlrForeignToplevelManagerV1>>,
}

impl WlrForeignState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<ZwlrForeignToplevelManagerV1, WlrForeignGlobalData>,
        D: Dispatch<ZwlrForeignToplevelManagerV1, WlrForeignGlobalData>,
        D: Dispatch<ZwlrForeignToplevelHandleV1, WlrHandleData>,
        D: 'static,
    {
        let global =
            display.create_global::<D, ZwlrForeignToplevelManagerV1, _>(3, WlrForeignGlobalData);
        Self {
            global: Some(global),
            managers: Vec::new(),
        }
    }

    pub fn global(&self) -> Option<GlobalId> {
        self.global.clone()
    }
}

#[derive(Debug)]
pub struct WlrForeignGlobalData;

/// Per-handle user data.
#[derive(Debug, Clone)]
pub struct WlrHandleData {
    pub client_id: u64,
}

impl<D> GlobalDispatch2<ZwlrForeignToplevelManagerV1, D> for WlrForeignGlobalData
where
    D: HyprlandHandler + Dispatch<ZwlrForeignToplevelManagerV1, WlrForeignGlobalData> + 'static,
{
    fn bind(
        &self,
        state: &mut D,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrForeignToplevelManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        let manager = data_init.init(resource, WlrForeignGlobalData);
        state.wlr_foreign_bind(manager);
    }
}

impl<D> Dispatch2<ZwlrForeignToplevelManagerV1, D> for WlrForeignGlobalData
where
    D: HyprlandHandler + 'static,
{
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        _manager: &ZwlrForeignToplevelManagerV1,
        request: foreign_gen::server::zwlr_foreign_toplevel_manager_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            foreign_gen::server::zwlr_foreign_toplevel_manager_v1::Request::Stop => {}
            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch2<ZwlrForeignToplevelHandleV1, D> for WlrHandleData
where
    D: HyprlandHandler + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _handle: &ZwlrForeignToplevelHandleV1,
        request: foreign_gen::server::zwlr_foreign_toplevel_handle_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        use foreign_gen::server::zwlr_foreign_toplevel_handle_v1::Request;
        let mapped = match request {
            Request::SetMaximized => Some(WlrHandleRequest::SetMaximized),
            Request::UnsetMaximized => Some(WlrHandleRequest::UnsetMaximized),
            Request::SetMinimized => Some(WlrHandleRequest::SetMinimized),
            Request::UnsetMinimized => Some(WlrHandleRequest::UnsetMinimized),
            Request::Activate { .. } => Some(WlrHandleRequest::Activate),
            Request::SetFullscreen { .. } => Some(WlrHandleRequest::SetFullscreen),
            Request::UnsetFullscreen { .. } => Some(WlrHandleRequest::UnsetFullscreen),
            Request::Close => Some(WlrHandleRequest::Close),
            Request::SetRectangle { .. } => None,
            Request::Destroy => None,
            _ => unreachable!(),
        };
        if let Some(request) = mapped {
            state.wlr_handle_request(self.client_id, request);
        }
    }
}

/// A queued toplevel-export copy, fulfilled after the next render.
pub struct PendingExport {
    pub frame: HyprlandToplevelExportFrameV1,
    pub buffer: WlBuffer,
    pub ignore_damage: bool,
    pub window: smithay::desktop::Window,
    pub client_id: u64,
    pub width: i32,
    pub height: i32,
}

#[allow(unused)]
fn _output_marker(_: Option<Output>) {}
