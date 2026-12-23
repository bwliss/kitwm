//! Framed per-window export protocol (`kit_window_export_v1`): delivers
//! unclipped RGBA window pixels (content + SSD titlebar + border + rounding)
//! along with exact geometry, radii and shadow specs so clients can apply live
//! compositor-matched blur through transparent regions.

use smithay::{
    reexports::wayland_server::{
        Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New,
        backend::GlobalId,
        protocol::{wl_buffer::WlBuffer, wl_shm},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

#[allow(unused_imports)]
pub mod export_gen {
    pub use crate::handlers::hyprland::foreign_gen::server::zwlr_foreign_toplevel_handle_v1;
    use wayland_server;
    #[allow(
        dead_code,
        non_camel_case_types,
        unused_imports,
        missing_docs,
        clippy::all
    )]
    pub mod __interfaces {
        use crate::handlers::hyprland::foreign_gen::__interfaces::*;
        use wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/kit-window-export-v1.xml");
    }
    use __interfaces::*;
    pub mod server {
        use super::__interfaces::*;
        pub use crate::handlers::hyprland::foreign_gen::server::zwlr_foreign_toplevel_handle_v1;
        use wayland_server;
        use wayland_server::protocol::*;
        wayland_scanner::generate_server_code!("protocols/kit-window-export-v1.xml");
    }
}

pub use export_gen::server::kit_window_export_frame_v1::KitWindowExportFrameV1;
pub use export_gen::server::kit_window_export_manager_v1::KitWindowExportManagerV1;
pub use export_gen::server::zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1;

#[derive(Clone, Debug)]
pub struct WindowExportMeta {
    pub client_id: u64,
    pub outer: [i32; 4],
    pub content: [i32; 4],
    pub radii: [f32; 4],
    pub shadow_enabled: bool,
    pub shadow_blur: f32,
    pub shadow_offset: [f32; 2],
    pub shadow_color: [u8; 3],
    pub shadow_opacity: f32,
    pub opaque: bool,
    pub titlebar_height: i32,
    pub has_border: bool,
    pub width: i32,
    pub height: i32,
}

pub struct PendingWindowExport {
    pub frame: KitWindowExportFrameV1,
    pub buffer: WlBuffer,
    pub meta: WindowExportMeta,
}

pub trait WindowExportHandler {
    fn window_export_resolve(
        &self,
        handle: &ZwlrForeignToplevelHandleV1,
    ) -> Option<WindowExportMeta>;

    fn window_export_copy(
        &mut self,
        frame: KitWindowExportFrameV1,
        buffer: WlBuffer,
        meta: WindowExportMeta,
    );
}

#[derive(Debug)]
pub struct WindowExportManagerState {
    global: GlobalId,
}

impl WindowExportManagerState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<KitWindowExportManagerV1, WindowExportGlobalData>,
        D: Dispatch<KitWindowExportManagerV1, WindowExportGlobalData>,
        D: Dispatch<KitWindowExportFrameV1, WindowExportFrameData>,
        D: 'static,
    {
        let global = display.create_global::<D, KitWindowExportManagerV1, _>(
            1,
            WindowExportGlobalData,
        );
        Self { global }
    }

    pub fn global(&self) -> GlobalId {
        self.global.clone()
    }
}

#[derive(Debug)]
pub struct WindowExportGlobalData;

#[derive(Clone, Debug)]
pub struct WindowExportFrameData {
    meta: Option<WindowExportMeta>,
}

impl<D> GlobalDispatch2<KitWindowExportManagerV1, D> for WindowExportGlobalData
where
    D: Dispatch<KitWindowExportManagerV1, WindowExportGlobalData> + 'static,
{
    fn bind(
        &self,
        _state: &mut D,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<KitWindowExportManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, WindowExportGlobalData);
    }
}

impl<D> Dispatch2<KitWindowExportManagerV1, D> for WindowExportGlobalData
where
    D: WindowExportHandler + Dispatch<KitWindowExportFrameV1, WindowExportFrameData> + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _manager: &KitWindowExportManagerV1,
        request: export_gen::server::kit_window_export_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            export_gen::server::kit_window_export_manager_v1::Request::CaptureFramed {
                frame: frame_id,
                handle,
            } => {
                let meta = state.window_export_resolve(&handle);
                let frame = data_init.init(
                    frame_id,
                    WindowExportFrameData { meta: meta.clone() },
                );
                if let Some(meta) = meta {
                    if meta.width > 0 && meta.height > 0 {
                        frame.geometry(
                            meta.outer[0],
                            meta.outer[1],
                            meta.outer[2],
                            meta.outer[3],
                            meta.content[0],
                            meta.content[1],
                            meta.content[2],
                            meta.content[3],
                        );
                        frame.radii(
                            f64::from(meta.radii[0]),
                            f64::from(meta.radii[1]),
                            f64::from(meta.radii[2]),
                            f64::from(meta.radii[3]),
                        );
                        frame.shadow(
                            u32::from(meta.shadow_enabled),
                            f64::from(meta.shadow_blur),
                            f64::from(meta.shadow_offset[0]),
                            f64::from(meta.shadow_offset[1]),
                            u32::from(meta.shadow_color[0]),
                            u32::from(meta.shadow_color[1]),
                            u32::from(meta.shadow_color[2]),
                            f64::from(meta.shadow_opacity),
                        );
                        frame.blur_flags(
                            u32::from(meta.opaque),
                            meta.titlebar_height,
                            u32::from(meta.has_border),
                        );
                        frame.buffer(
                            wl_shm::Format::Argb8888 as u32,
                            meta.width as u32,
                            meta.height as u32,
                            (meta.width as u32) * 4,
                        );
                        frame.buffer_done();
                        return;
                    }
                }
                frame.failed();
            }
            export_gen::server::kit_window_export_manager_v1::Request::Destroy => {}
        }
    }
}

impl<D> Dispatch2<KitWindowExportFrameV1, D> for WindowExportFrameData
where
    D: WindowExportHandler + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        frame: &KitWindowExportFrameV1,
        request: export_gen::server::kit_window_export_frame_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            export_gen::server::kit_window_export_frame_v1::Request::Copy { buffer } => match &self.meta {
                Some(meta) => state.window_export_copy(frame.clone(), buffer, meta.clone()),
                None => frame.failed(),
            },
            export_gen::server::kit_window_export_frame_v1::Request::Destroy => {}
        }
    }
}
