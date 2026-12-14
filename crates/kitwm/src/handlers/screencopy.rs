//! Screenshot / screencast capture.
//!
//! `ext-image-copy-capture-v1` (Smithay-driven) plus a hand-rolled
//! `wlr-screencopy-unstable-v1` global for clients that only speak that
//! (grim, wf-recorder, xdg-desktop-portal-wlr). Capture requests never block
//! the compositor: frames are queued and fulfilled from the live target
//! texture at the end of the current render — the last presented frame,
//! never a torn mix.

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

/// A queued ext-image-copy-capture frame, fulfilled after the next render.
pub struct PendingCapture {
    pub frame: Frame,
    pub output: Output,
    /// Presents deferred because the batched dmabuf capture frame was
    /// busy; capped in `fulfill_captures` so a wedged GPU queue fails
    /// the frame instead of stalling the client forever.
    pub attempts: u8,
}

/// Resolves the output a capture source refers to.
pub(crate) fn output_for_source(state: &Kitwm, source: &ImageCaptureSource) -> Option<Output> {
    if let Some(weak) = source.user_data().get::<WeakOutput>() {
        if let Some(output) = weak.upgrade() {
            return Some(output);
        }
    }
    // Toplevel sources: match by foreign handle identifier.
    if let Some(handle) = source
        .user_data()
        .get::<smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle>()
    {
        let identifier = handle.identifier();
        let _ = identifier;
        // Handles are stored on clients; fall through to the first output.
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
        // Portal backends (xdg-desktop-portal-wlr / -hyprland) allocate
        // dmabuf buffers for PipeWire screencasts whenever the compositor
        // advertises them, and fail/black-frame the stream when a dmabuf
        // buffer is attached to a session that only advertised SHM (or
        // vice versa). Advertise the renderer's real dmabuf
        // format/modifier pairs (render node + formats are cached in
        // `Kitwm::capture_dmabuf` once the dmabuf global is created) so
        // the negotiated buffer type always matches a fulfilled type.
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

/// Rectangle alias used by wlr-screencopy regions.
pub type CaptureRegion = Rectangle<i32, BufferCoords>;

#[allow(unused)]
fn _surface_marker(_: &WlSurface) {}

// ============================================================================
// wlr-screencopy-unstable-v1 (hand-rolled; Smithay has no state for it)
// ============================================================================

use std::sync::Mutex;

use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    backend::GlobalId,
    protocol::{wl_buffer::WlBuffer, wl_output::WlOutput},
};
use smithay::wayland::{Dispatch2, GlobalData, GlobalDispatch2};

/// Global user data for the wlr-screencopy manager (local type so the
/// Dispatch2 impls satisfy the orphan rule).
#[derive(Debug)]
pub struct ScreencopyGlobalData;
use wayland_protocols_wlr::screencopy::v1::server::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
};

/// A queued wlr-screencopy copy, fulfilled after the next render.
pub struct PendingWlrCapture {
    pub frame: ZwlrScreencopyFrameV1,
    pub buffer: WlBuffer,
    pub region: CaptureRegion,
    pub output: Output,
    /// True for `copy_with_damage` (v2+): a `damage` event must precede
    /// `ready`. Plain `copy` frames carry no damage event.
    pub with_damage: bool,
    /// Presents deferred because the batched dmabuf capture frame was
    /// busy; see `PendingCapture::attempts`.
    pub attempts: u8,
}

/// Delegate state for the wlr-screencopy manager global.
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

/// Per-frame user data for wlr-screencopy frames.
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

/// Handler trait the Dispatch2 impls delegate to.
pub trait ScreencopyHandler {
    fn screencopy_state(&mut self) -> &mut ScreencopyState;
    fn request_wlr_copy(&mut self, frame: ZwlrScreencopyFrameV1);
    /// Whether dmabuf capture is available (drives the v3
    /// `linux_dmabuf` frame event).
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
            // Future requests: ignore rather than abort the compositor.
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
        // v3 additions. The global is advertised at v3, and strict v3
        // clients (portal-wlr's wlr fallback, wf-recorder) wait for
        // `buffer_done` before sending `copy`/`copy_with_damage`;
        // without it they never capture (black PipeWire stream).
        // Gate on the bound version so v1/v2 clients never receive
        // events newer than they negotiated.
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
            // Continuous-capture clients (portal-wlr wlr fallback,
            // wf-recorder) always use this. It must not be treated as
            // unreachable: that aborted the whole compositor.
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => {
                *self.buffer.lock().unwrap() = Some((buffer, true));
                state.request_wlr_copy(frame.clone());
            }
            zwlr_screencopy_frame_v1::Request::Destroy => {}
            // Future requests: ignore rather than abort the compositor.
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
