//! Screenshot / screencast capture.

use smithay::{
    output::{Output, WeakOutput},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Buffer as BufferCoords, Rectangle, Size},
    wayland::{
        image_capture_source::{
            ImageCaptureSource, ImageCaptureSourceHandler, OutputCaptureSourceHandler,
            OutputCaptureSourceState, ToplevelCaptureSourceHandler, ToplevelCaptureSourceState,
        },
        image_copy_capture::{
            BufferConstraints, CaptureFailureReason, Frame, ImageCopyCaptureHandler,
            ImageCopyCaptureState, Session, SessionRef,
        },
    },
};

use crate::Kitwm;

pub struct PendingCapture {
    pub frame: Frame,
    pub output: Output,

    pub attempts: u8,
}

pub(crate) fn output_for_source(state: &Kitwm, source: &ImageCaptureSource) -> Option<Output> {
    if let Some(weak) = source.user_data().get::<WeakOutput>() {
        if let Some(output) = weak.upgrade() {
            return Some(output);
        }
    }

    if let Some(handle) = source
        .user_data()
        .get::<smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle>()
    {
        let identifier = handle.identifier();
        let _ = identifier;

    }
    state.space.outputs().next().cloned()
}

pub(crate) fn constraints_for(
    output: &Output,
    dma: Option<&smithay::wayland::image_copy_capture::DmabufConstraints>,
) -> Option<BufferConstraints> {
    let mode = output.current_mode()?;
    Some(BufferConstraints {
        size: Size::<i32, BufferCoords>::from((mode.size.w, mode.size.h)),
        shm: vec![
            smithay::reexports::wayland_server::protocol::wl_shm::Format::Argb8888,
            smithay::reexports::wayland_server::protocol::wl_shm::Format::Xrgb8888,
        ],

        dma: dma.cloned(),
    })
}

impl ImageCaptureSourceHandler for Kitwm {}

impl OutputCaptureSourceHandler for Kitwm {
    fn output_capture_source_state(&mut self) -> &mut OutputCaptureSourceState {
        &mut self.output_capture_source_state
    }

    fn output_source_created(&mut self, source: ImageCaptureSource, output: &Output) {
        source.user_data().insert_if_missing(|| output.downgrade());
    }
}

impl ToplevelCaptureSourceHandler for Kitwm {
    fn toplevel_capture_source_state(&mut self) -> &mut ToplevelCaptureSourceState {
        &mut self.toplevel_capture_source_state
    }

    fn toplevel_source_created(
        &mut self,
        source: ImageCaptureSource,
        handle: smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle,
    ) {
        source.user_data().insert_if_missing(|| handle);
    }
}

impl ImageCopyCaptureHandler for Kitwm {
    fn image_copy_capture_state(&mut self) -> &mut ImageCopyCaptureState {
        &mut self.image_copy_capture_state
    }

    fn capture_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        let output = output_for_source(self, source)?;
        constraints_for(&output, self.capture_dmabuf.as_ref())
    }

    fn new_session(&mut self, session: Session) {
        self.capture_sessions.push(session);
    }

    fn frame(&mut self, session: &SessionRef, frame: Frame) {
        let Some(output) = output_for_source(self, &session.source()) else {
            frame.fail(CaptureFailureReason::Unknown);
            return;
        };
        self.pending_captures.push(PendingCapture {
            frame,
            output,
            attempts: 0,
        });
        if let Some(ping) = &self.redraw_ping {
            ping.ping();
        }
    }

    fn session_destroyed(&mut self, session: SessionRef) {
        self.capture_sessions.retain(|s| s != &session);
    }
}

pub type CaptureRegion = Rectangle<i32, BufferCoords>;

#[allow(unused)]
fn _surface_marker(_: &WlSurface) {}

use std::sync::Mutex;

use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    backend::GlobalId,
    protocol::{wl_buffer::WlBuffer, wl_output::WlOutput},
};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

#[derive(Debug)]
pub struct ScreencopyGlobalData;
use wayland_protocols_wlr::screencopy::v1::server::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
};

pub struct PendingWlrCapture {
    pub frame: ZwlrScreencopyFrameV1,
    pub buffer: WlBuffer,
    pub region: CaptureRegion,
    pub output: Output,

    pub with_damage: bool,

    pub attempts: u8,
}

#[derive(Debug)]
pub struct ScreencopyState {
    global: GlobalId,
}

impl ScreencopyState {
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<ZwlrScreencopyManagerV1, ScreencopyGlobalData>,
        D: Dispatch<ZwlrScreencopyManagerV1, ScreencopyGlobalData>,
        D: Dispatch<ZwlrScreencopyFrameV1, WlrFrameData>,
        D: 'static,
    {
        let global =
            display.create_global::<D, ZwlrScreencopyManagerV1, _>(3, ScreencopyGlobalData);
        Self { global }
    }

    pub fn global(&self) -> GlobalId {
        self.global.clone()
    }
}

#[derive(Debug)]
pub struct WlrFrameData {
    pub output: WeakOutput,
    pub region: CaptureRegion,
    buffer: Mutex<Option<(WlBuffer, bool)>>,
}

impl WlrFrameData {
    pub fn take_buffer(&self) -> Option<(WlBuffer, bool)> {
        self.buffer.lock().unwrap().take()
    }
}

pub trait ScreencopyHandler {
    fn screencopy_state(&mut self) -> &mut ScreencopyState;
    fn request_wlr_copy(&mut self, frame: ZwlrScreencopyFrameV1);

    fn screencopy_dmabuf_supported(&mut self) -> bool {
        false
    }
}

impl<D> GlobalDispatch2<ZwlrScreencopyManagerV1, D> for ScreencopyGlobalData
where
    D: Dispatch<ZwlrScreencopyManagerV1, ScreencopyGlobalData> + 'static,
{
    fn bind(
        &self,
        _state: &mut D,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, ScreencopyGlobalData);
    }
}

impl<D> Dispatch2<ZwlrScreencopyManagerV1, D> for ScreencopyGlobalData
where
    D: ScreencopyHandler + Dispatch<ZwlrScreencopyFrameV1, WlrFrameData> + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        _manager: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            zwlr_screencopy_manager_v1::Request::CaptureOutput {
                output,
                frame,
                overlay_cursor: _,
            } => {
                let dmabuf_supported = state.screencopy_dmabuf_supported();
                Self::create_frame(output, None, data_init, frame, dmabuf_supported);
            }
            zwlr_screencopy_manager_v1::Request::CaptureOutputRegion {
                output,
                x,
                y,
                width,
                height,
                frame,
                overlay_cursor: _,
            } => {
                let dmabuf_supported = state.screencopy_dmabuf_supported();
                Self::create_frame(
                    output,
                    Some(Rectangle::new((x, y).into(), (width, height).into())),
                    data_init,
                    frame,
                    dmabuf_supported,
                );
            }
            zwlr_screencopy_manager_v1::Request::Destroy => {}

            _ => {}
        }
    }
}

impl ScreencopyGlobalData {
    fn create_frame<D>(
        output_resource: WlOutput,
        region: Option<Rectangle<i32, BufferCoords>>,
        data_init: &mut DataInit<'_, D>,
        frame_id: New<ZwlrScreencopyFrameV1>,
        dmabuf_supported: bool,
    ) where
        D: Dispatch<ZwlrScreencopyFrameV1, WlrFrameData> + 'static,
    {
        let Some(output) = Output::from_resource(&output_resource) else {
            let frame = data_init.init(
                frame_id,
                WlrFrameData {
                    output: WeakOutput::default(),
                    region: Rectangle::from_size((1, 1).into()),
                    buffer: Mutex::new(None),
                },
            );
            frame.failed();
            return;
        };
        let Some(mode) = output.current_mode() else {
            let frame = data_init.init(
                frame_id,
                WlrFrameData {
                    output: output.downgrade(),
                    region: Rectangle::from_size((1, 1).into()),
                    buffer: Mutex::new(None),
                },
            );
            frame.failed();
            return;
        };
        let full =
            Rectangle::from_size(Size::<i32, BufferCoords>::from((mode.size.w, mode.size.h)));
        let region = region.and_then(|r| r.intersection(full)).unwrap_or(full);
        let frame = data_init.init(
            frame_id,
            WlrFrameData {
                output: output.downgrade(),
                region,
                buffer: Mutex::new(None),
            },
        );
        frame.buffer(
            smithay::reexports::wayland_server::protocol::wl_shm::Format::Argb8888,
            region.size.w.max(1) as u32,
            region.size.h.max(1) as u32,
            (region.size.w.max(1) * 4) as u32,
        );

        if frame.version() >= 3 {
            if dmabuf_supported {
                frame.linux_dmabuf(
                    smithay::backend::allocator::Fourcc::Argb8888 as u32,
                    region.size.w.max(1) as u32,
                    region.size.h.max(1) as u32,
                );
            }
            frame.buffer_done();
        }
    }
}

impl<D> Dispatch2<ZwlrScreencopyFrameV1, D> for WlrFrameData
where
    D: ScreencopyHandler + 'static,
{
    fn request(
        &self,
        state: &mut D,
        _client: &Client,
        frame: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer } => {
                *self.buffer.lock().unwrap() = Some((buffer, false));
                state.request_wlr_copy(frame.clone());
            }

            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => {
                *self.buffer.lock().unwrap() = Some((buffer, true));
                state.request_wlr_copy(frame.clone());
            }
            zwlr_screencopy_frame_v1::Request::Destroy => {}

            _ => {}
        }
    }
}

impl ScreencopyHandler for Kitwm {
    fn screencopy_state(&mut self) -> &mut ScreencopyState {
        &mut self.screencopy_state
    }

    fn request_wlr_copy(&mut self, frame: ZwlrScreencopyFrameV1) {
        let Some(data) = frame.data::<WlrFrameData>() else {
            frame.failed();
            return;
        };
        let Some((buffer, with_damage)) = data.take_buffer() else {
            frame.failed();
            return;
        };
        let Some(output) = data.output.upgrade() else {
            frame.failed();
            return;
        };
        let region = data.region;
        self.pending_wlr_captures.push(PendingWlrCapture {
            frame,
            buffer,
            region,
            output,
            with_damage,
            attempts: 0,
        });
        if let Some(ping) = &self.redraw_ping {
            ping.ping();
        }
    }

    fn screencopy_dmabuf_supported(&mut self) -> bool {
        self.capture_dmabuf.is_some()
    }
}
