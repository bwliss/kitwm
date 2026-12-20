//! Nested compositor backend hosted in an SDL3 window (Vulkan primary path).
//! The Smithay/winit GLES fallback is compiled only with the optional
//! `winit-gles` feature.

use std::time::Duration;

use smithay::{
    backend::renderer::damage::OutputDamageTracker,
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::EventLoop,
    utils::{Physical, Size, Transform},
};

use crate::{
    Kitwm,
    native_window::{NativeWindowEvent, NativeWindowLoop},
    nested_vk::VulkanNested,
};

/// Starts the nested backend in an SDL3 host window, preferring Vulkan.
pub fn init_nested(
    event_loop: &mut EventLoop<'static, Kitwm>,
    state: &mut Kitwm,
    window_size: Option<(u32, u32)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let force_gles = std::env::var_os("KIT_GLES").is_some();
    if !force_gles {
        match init_vulkan(event_loop, state, window_size) {
            Ok(()) => return Ok(()),
            Err(err) => {
                tracing::warn!(?err, "hardware Vulkan unavailable; falling back to GLES");
            }
        }
    }
    #[cfg(feature = "winit-gles")]
    {
        return crate::winit_gles::init_gles(event_loop, state);
    }
    #[cfg(not(feature = "winit-gles"))]
    {
        let _ = (event_loop, state, force_gles);
        Err(Box::new(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "hardware Vulkan unavailable and the optional `winit-gles` fallback is not enabled",
        )))
    }
}

/// SDL3-owned host window: no EGL surface is created; presentation goes
/// through the Vulkan swapchain on the SDL3 window's raw surface.
fn init_vulkan(
    event_loop: &mut EventLoop<'static, Kitwm>,
    state: &mut Kitwm,
    window_size: Option<(u32, u32)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (width, height) = window_size.unwrap_or((1280, 800));
    let (window, native) = NativeWindowLoop::create("kit", width, height)?;
    let size: Size<i32, Physical> = window.surface_size();
    let mut vulkan = VulkanNested::new(&window, size, &event_loop.handle())?;
    state.genie_enabled = true;
    state.maximize_capture_available = true;
    state.fade_capture_available = true;

    // Redraw pacing: wake the loop whenever state becomes dirty and request a
    // redraw on the SDL3 host. State changes outside input handling ping this
    // source to re-arm rendering on a static desktop.
    let (redraw_ping, ping_source) = smithay::reexports::calloop::ping::make_ping()?;
    state.redraw_ping = Some(redraw_ping);
    let ping_window = window.clone();
    event_loop.handle().insert_source(
        ping_source,
        move |(), _, state: &mut Kitwm| {
            if state.frame_needed() {
                ping_window.request_redraw();
            }
        },
    )?;

    let mode = Mode {
        size,
        refresh: 60_000,
    };
    let output = make_output(state, mode, Transform::Normal, "sdl3", "SDL3");
    let mut damage_tracker = OutputDamageTracker::from_output(&output);

    // Register the dmabuf global before XWayland starts so its DRI3 path sees
    // linux-dmabuf at startup.
    vulkan.ensure_dmabuf_global(state);

    event_loop
        .handle()
        .insert_source(native, move |event, _, state| match event {
            NativeWindowEvent::Resized(new_size) => {
                output.change_current_state(
                    Some(Mode {
                        size: new_size,
                        refresh: 60_000,
                    }),
                    None,
                    None,
                    None,
                );
                if let Err(err) = vulkan.resize(new_size) {
                    tracing::error!(?err, "Vulkan resize failed");
                }
            }
            NativeWindowEvent::Input(event) => {
                state.process_input_event(event);
                if state.frame_needed() {
                    window.request_redraw();
                }
            }
            NativeWindowEvent::Redraw => {
                if state.frame_needed() {
                    let (callbacks_due, retry_delay) =
                        match vulkan.render(&window, state, &output, &mut damage_tracker) {
                            Ok(due) => (due, None),
                            Err(err) => {
                                if is_busy_error(&err) {
                                    tracing::debug!(?err, "Vulkan frame deferred");
                                    (false, Some(Duration::from_millis(1)))
                                } else {
                                    tracing::error!(?err, "Vulkan frame failed");
                                    (false, Some(Duration::from_millis(16)))
                                }
                            }
                        };
                    finish_frame(state, &output, callbacks_due);
                    if state.frame_needed() {
                        if let Some(delay) = retry_delay {
                            std::thread::sleep(delay);
                        }
                        window.request_redraw();
                    }
                } else {
                    state.send_layer_frames_paced(false);
                    finish_frame(state, &output, false);
                }
            }
            NativeWindowEvent::CloseRequested => state.loop_signal.stop(),
            NativeWindowEvent::Focus => {}
        })?;

    // Fast periodic wake for SDL3 event polling and paced layer callbacks.
    {
        use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
        let timer = Timer::from_duration(Duration::from_millis(4));
        event_loop.handle().insert_source(
            timer,
            |_deadline, _, state: &mut Kitwm| {
                state.poll_config();
                if state
                    .backdrop_retry_at
                    .is_some_and(|at| at <= std::time::Instant::now())
                {
                    state.mark_dirty();
                }
                if state.layer_callbacks_pending() && state.send_layer_frames_paced(false) {
                    let _ = state.display_handle.flush_clients();
                }
                TimeoutAction::ToDuration(Duration::from_millis(4))
            },
        )?;
    }

    tracing::info!("nested renderer: Vulkan (SDL3 host)");
    state.start_xwayland(event_loop);
    Ok(())
}

pub(super) fn make_output(
    state: &mut Kitwm,
    mode: Mode,
    transform: Transform,
    name: &str,
    model: &str,
) -> Output {
    state.present_interval = std::time::Duration::from_nanos(
        (1_000_000_000_000u64 / mode.refresh.max(1) as u64).min(100_000_000),
    );
    state.last_present_at = std::time::Instant::now();
    let output = Output::new(
        name.to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Kit".into(),
            model: model.into(),
            serial_number: "Unknown".into(),
        },
    );
    let _global = output.create_global::<Kitwm>(&state.display_handle);
    output.change_current_state(Some(mode), Some(transform), None, Some((0, 0).into()));
    output.set_preferred(mode);
    state.add_output(output.clone());
    output
}

pub(super) fn is_busy_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<glint::vulkan::NativeError>()
            .is_some_and(glint::vulkan::NativeError::is_busy)
    })
}

pub(super) fn finish_frame(state: &mut Kitwm, output: &Output, callbacks_due: bool) {
    if callbacks_due {
        state.space.elements().for_each(|window| {
            window.send_frame(
                output,
                state.start_time.elapsed(),
                Some(Duration::ZERO),
                |_, _| Some(output.clone()),
            )
        });
        state.send_layer_frames_paced(false);
    }
    state.space.refresh();
    state.popups.cleanup();
    let _ = state.display_handle.flush_clients();
}
