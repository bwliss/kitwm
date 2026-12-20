//! Optional legacy GLES nested fallback built on Smithay's winit backend.
//! Compiled only with `--features winit-gles`; SDL3 + Vulkan is the default
//! nested path.

use std::time::Duration;

use smithay::{
    backend::{
        renderer::{
            damage::OutputDamageTracker, element::surface::WaylandSurfaceRenderElement,
            gles::GlesRenderer,
        },
        winit::{self, WinitEvent},
    },
    output::Mode,
    reexports::calloop::EventLoop,
    utils::{Rectangle, Transform},
};

use crate::{Kitwm, nested::{finish_frame, make_output}};

pub fn init_gles(
    event_loop: &mut EventLoop<'static, Kitwm>,
    state: &mut Kitwm,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut backend, winit) = winit::init()?;
    let mode = Mode {
        size: backend.window_size(),
        refresh: 60_000,
    };
    let output = make_output(state, mode, Transform::Flipped180, "winit", "Winit");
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

    tracing::info!("nested renderer: GLES (legacy winit fallback)");
    state.start_xwayland(event_loop);
    Ok(())
}
