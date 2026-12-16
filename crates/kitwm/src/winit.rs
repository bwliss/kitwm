use std::time::Duration;

use smithay::{
    backend::{
        renderer::{
            damage::OutputDamageTracker, element::surface::WaylandSurfaceRenderElement,
            gles::GlesRenderer,
        },
        winit::{self, WinitEvent},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::EventLoop,
        winit::{
            dpi::{LogicalSize, PhysicalSize},
            window::WindowAttributes,
        },
    },
    utils::{Physical, Rectangle, Size, Transform},
};

use crate::{
    Kitwm,
    native_window::{NativeWindowEvent, NativeWindowLoop},
    winit_vk::VulkanNested,
};

/// Starts the nested backend, preferring Vulkan.
pub fn init_winit(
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
    init_gles(event_loop, state)
}

/// Vulkan-owned host window: no EGL surface is created.
fn init_vulkan(
    event_loop: &mut EventLoop<'static, Kitwm>,
    state: &mut Kitwm,
    window_size: Option<(u32, u32)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (width, height) = window_size.unwrap_or((1280, 800));
    let attributes = WindowAttributes::default()
        .with_surface_size(LogicalSize::new(
            f64::from(width.max(1)),
            f64::from(height.max(1)),
        ))
        .with_title("kit");
    let (window, native) = NativeWindowLoop::create(attributes)?;
    let surface: PhysicalSize<u32> = window.surface_size();
    let size: Size<i32, Physical> = (surface.width as i32, surface.height as i32).into();
    let mut vulkan = VulkanNested::new(window.as_ref(), size, &event_loop.handle())?;
    state.genie_enabled = true;
    state.maximize_capture_available = true;
    state.fade_capture_available = true;
    // Redraw pacing: the loop only requests redraws while frames are
    // needed (see the Redraw arm below). State changes that happen
    // outside input handling (client commits, dispatchers) ping this
    // source to re-arm a redraw; without it the static desktop would
    // stay frozen until the next input event.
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
    let output = make_output(state, mode, Transform::Normal);
    let mut damage_tracker = OutputDamageTracker::from_output(&output);

    // Register the dmabuf global before XWayland starts so its DRI3
    // path sees linux-dmabuf at startup (winit_vk owns the renderer).
    vulkan.ensure_dmabuf_global(state);
    // Nested XWayland is started at the end of init_vulkan after the
    // event sources are installed; doing it earlier raced setup.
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
                        match vulkan.render(window.as_ref(), state, &output, &mut damage_tracker) {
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
                    // Gate raced: wake layer clients waiting on a
                    // frame callback without a commit (unstall), but
                    // do not fire window callbacks: nothing was
                    // presented, and firing them advances client
                    // animations for frames never shown (strobe).
                    // The DRM idle path does the same (drm.rs).
                    state.send_layer_frames_paced(false);
                    finish_frame(state, &output, false);
                }
            }
            NativeWindowEvent::CloseRequested => state.loop_signal.stop(),
            NativeWindowEvent::Focus => {}
        })?;

    // Paced unstall for layer callbacks: when the host withholds
    // redraws (occluded nested window), callback-driven shell
    // animations would freeze until unrelated input arrives. Mirror
    // drm.rs's refresh-paced idle sends on a 16ms timer.
    {
        use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
        let timer = Timer::from_duration(Duration::from_millis(16));
        event_loop.handle().insert_source(
            timer,
            |_deadline, _, state: &mut Kitwm| {
                // Config poll lives here too: redraw-driven polling
                // starves on a static desktop (no presents -> no
                // poll -> edits apply only after unrelated activity).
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
                TimeoutAction::ToDuration(Duration::from_millis(16))
            },
        )?;
    }

    tracing::info!("nested renderer: Vulkan");
    state.start_xwayland(event_loop);
    Ok(())
}

/// Smithay's winit backend, kept for machines without hardware Vulkan.
fn init_gles(
    event_loop: &mut EventLoop<'static, Kitwm>,
    state: &mut Kitwm,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut backend, winit) = winit::init()?;
    let mode = Mode {
        size: backend.window_size(),
        refresh: 60_000,
    };
    let output = make_output(state, mode, Transform::Flipped180);
    let mut damage_tracker = OutputDamageTracker::from_output(&output);

    event_loop
        .handle()
        .insert_source(winit, move |event, _, state| match event {
            WinitEvent::Resized { size, .. } => {
                output.change_current_state(
                    Some(Mode {
                        size,
                        refresh: 60_000,
                    }),
                    None,
                    None,
                    None,
                );
            }
            WinitEvent::Input(event) => state.process_input_event(event),
            WinitEvent::Redraw => {
                let size = backend.window_size();
                let damage = Rectangle::from_size(size);
                {
                    let (renderer, mut framebuffer) = backend.bind().unwrap();
                    smithay::desktop::space::render_output::<
                        _,
                        WaylandSurfaceRenderElement<GlesRenderer>,
                        _,
                        _,
                    >(
                        &output,
                        renderer,
                        &mut framebuffer,
                        1.0,
                        0,
                        [&state.space],
                        &[],
                        &mut damage_tracker,
                        [0.055, 0.055, 0.065, 1.0],
                    )
                    .unwrap();
                }
                backend.submit(Some(&[damage])).unwrap();
                finish_frame(state, &output, true);
                backend.window().request_redraw();
            }
            WinitEvent::CloseRequested => state.loop_signal.stop(),
            _ => (),
        })?;

    tracing::info!("nested renderer: GLES");
    state.start_xwayland(event_loop);
    Ok(())
}

fn make_output(state: &mut Kitwm, mode: Mode, transform: Transform) -> Output {
    state.present_interval = std::time::Duration::from_nanos(
        (1_000_000_000_000u64 / mode.refresh.max(1) as u64).min(100_000_000),
    );
    state.last_present_at = std::time::Instant::now();
    let output = Output::new(
        "winit".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Kit".into(),
            model: "Winit".into(),
            serial_number: "Unknown".into(),
        },
    );
    let _global = output.create_global::<Kitwm>(&state.display_handle);
    output.change_current_state(Some(mode), Some(transform), None, Some((0, 0).into()));
    output.set_preferred(mode);
    state.add_output(output.clone());
    output
}

fn is_busy_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<copland::vulkan::NativeError>()
            .is_some_and(copland::vulkan::NativeError::is_busy)
    })
}

fn finish_frame(state: &mut Kitwm, output: &Output, callbacks_due: bool) {
    // Frame callbacks (windows AND layers) only for frames that were
    // actually presented; firing them for dropped presents consumes
    // client animation steps unseen (visible strobe in shells).
    // Layer callbacks for a presented frame are normally already
    // sent by the Vulkan path (winit_vk "present"); smithay drains
    // each callback once, so this call is then a no-op. It used to
    // run unconditionally, firing layer steps on Pending/Recreate
    // presents that never reached the screen.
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
