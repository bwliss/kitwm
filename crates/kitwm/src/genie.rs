//! Shader-based Genie minimize and restore.
//!
//! mango folds a captured window into strips on the CPU. Kit captures the
//! window frame once, then warps the whole texture in one fragment shader:
//! every destination pixel is mapped back through the same lead/trail/absorb
//! curve the C implementation uses. The animation is drawn in its own
//! non-clearing frame after the scene, so the flying window always sits above
//! every other window and the cursor stays on top of it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use copland::vulkan::{NativeBlur, NativeRenderer, Program, ProgramType, VulkanTexture};
use smithay::backend::{
    allocator::Fourcc,
    renderer::{
        Bind, Frame as _, Offscreen, Renderer as _,
        element::{
            Element, Kind, RenderElement, memory::MemoryRenderBufferRenderElement,
            surface::WaylandSurfaceRenderElement,
        },
        gles::{Uniform, UniformValue},
    },
};
use smithay::desktop::Window;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};

use crate::Kitwm;

/// The one-quad genie warp. The interpolation of `clarion_v_coords` gives the
/// destination pixel position in the union rectangle; the shader inverts the
/// strip geometry and samples the captured frame.
pub const GENIE_FRAGMENT: &str = r#"
precision mediump float;
uniform sampler2D clarion_tex;
uniform float progress;
uniform float frame_x;
uniform float frame_y;
uniform float frame_w;
uniform float frame_h;
uniform float icon_x;
uniform float icon_y;
uniform float icon_w;
uniform float icon_h;
uniform float lead;
uniform float trail;
uniform float absorb;
uniform float curvature;
uniform float tail_fade;
uniform float dst_w;
uniform float dst_h;
uniform float src_w;
uniform float src_h;

float saturate(float v) { return clamp(v, 0.0, 1.0); }
float smooth01(float v) { v = saturate(v); return v * v * (3.0 - 2.0 * v); }
float side_curve(float t, float c1, float c2) {
    float mt = 1.0 - t;
    return 3.0 * mt * mt * t * c1 + 3.0 * mt * t * t * c2 + t * t * t;
}

void main() {
    float p = saturate(progress);
    float s_lead = smooth01(saturate(p / max(lead, 0.001)));
    float s_trail = smooth01(saturate((p - trail) / max(1.0 - trail, 0.001)));
    float c1 = 0.04 + 0.10 * (1.0 - curvature);
    float c2 = 0.55 + (0.24 - 0.55) * curvature;

    float icon_rx = icon_x - frame_x;
    float icon_ry = icon_y - frame_y;
    float b_end = icon_ry + absorb * icon_h;
    float b_lead = frame_h + (b_end - frame_h) * s_lead;
    float b_trail = b_end * s_trail;
    float span = b_lead - b_trail;

    vec2 q = clarion_v_coords * vec2(dst_w, dst_h);
    float b0 = q.y - frame_y;
    float v = (b0 - b_trail) / max(span, 0.0001);

    float depth = max(1.0, icon_ry);
    float tau = saturate(b0 / depth);
    float curve = side_curve(tau, c1, c2) * s_lead;

    float a0 = icon_rx * curve;
    float a1 = frame_w + (icon_rx + icon_w - frame_w) * curve;
    float width = a1 - a0;
    float sx = (q.x - frame_x - a0) / max(width, 0.0001);

    vec2 uv = vec2(sx, v);
    // Screen-space footprint of the source coordinate. This gives the genie
    // contour one pixel of anti-aliasing and tells us when the texture is
    // being minified enough to need extra taps.
    vec2 footprint = max(vec2(fwidth(uv.x), fwidth(uv.y)), vec2(1e-6));
    float coverage = smoothstep(0.0, footprint.x, uv.x)
        * (1.0 - smoothstep(1.0 - footprint.x, 1.0, uv.x))
        * smoothstep(0.0, footprint.y, uv.y)
        * (1.0 - smoothstep(1.0 - footprint.y, 1.0, uv.y));
    if (coverage <= 0.0005 || span <= 0.0001 || width <= 0.0001) discard;

    vec4 color;
    float texels = max(footprint.x * src_w, footprint.y * src_h);
    if (texels > 1.35) {
        // Rotated-grid style four-tap average: cheap, GPU-resident and much
        // cleaner than a single bilinear fetch when the window collapses.
        vec2 offset = footprint * 0.5;
        color = 0.25 * (
            texture2D(clarion_tex, uv + vec2(-offset.x, -offset.y))
          + texture2D(clarion_tex, uv + vec2( offset.x, -offset.y))
          + texture2D(clarion_tex, uv + vec2(-offset.x,  offset.y))
          + texture2D(clarion_tex, uv + vec2( offset.x,  offset.y))
        );
    } else {
        color = texture2D(clarion_tex, uv);
    }
    float fade_start = 1.0 - tail_fade;
    float fade = 1.0 - smoothstep(fade_start, 1.0, p);
    gl_FragColor = color * (coverage * fade);
}
"#;

/// One in-flight genie animation.
pub struct Animation {
    /// Window being folded or unfolded.
    pub window: Window,
    /// Full frame rectangle in output coordinates.
    pub frame: Rectangle<i32, Logical>,
    /// Dock icon rectangle in output coordinates.
    pub icon: Rectangle<i32, Logical>,
    /// True while minimizing.
    pub fold: bool,
    /// Animation start.
    started: Instant,
    /// Total duration.
    duration: Duration,
    /// First live capture done (clock restarted then).
    captured_once: bool,
}

impl Animation {
    /// Whether the animation is still progressing.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.started.elapsed() < self.duration
    }
}

/// Genie parameters read from the titlebar configuration section.
pub struct Params {
    pub fold_ms: u64,
    pub unfold_ms: u64,
    pub lead: f32,
    pub trail: f32,
    pub absorb: f32,
    pub curvature: f32,
    pub tail_fade: f32,
}

impl Params {
    #[must_use]
    pub fn from_settings(settings: &crate::settings::Settings) -> Self {
        let genie = &settings.effects.genie;
        Self {
            fold_ms: genie.fold_ms.max(1),
            unfold_ms: genie.unfold_ms.max(1),
            lead: genie.lead,
            trail: genie.trail,
            absorb: genie.absorb,
            curvature: genie.curvature,
            tail_fade: genie.tail_fade,
        }
    }
}

fn default_icon(state: &Kitwm) -> Rectangle<i32, Logical> {
    let output = state
        .space
        .outputs()
        .next()
        .and_then(|output| state.space.output_geometry(output));
    match output {
        Some(geometry) => {
            let size = 56;
            Rectangle::new(
                (
                    geometry.loc.x + 16,
                    geometry.loc.y + geometry.size.h - size - 16,
                )
                    .into(),
                (size, size).into(),
            )
        }
        None => Rectangle::new((16, 16).into(), (56, 56).into()),
    }
}

/// Finds the configured dock target for a window, if any.
fn target_for(state: &Kitwm, window: &Window) -> Option<Rectangle<i32, Logical>> {
    let (_, app_id) = crate::state::window_title(window);
    state
        .genie_targets
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(&app_id))
        .map(|(_, rect)| *rect)
}

/// Snap-completes any in-flight animation before a new one takes the
/// single genie slot. Without this, a second restore issued during an
/// unfold (repeated dock clicks) silently drops the first animation:
/// its genie_minimized entry was already removed at restore start, so
/// the window stayed minimized with no way back but another restore.
fn finish_in_flight(state: &mut Kitwm) {
    let Some(animation) = state.genie.take() else {
        return;
    };
    if animation.fold {
        state.set_minimized(&animation.window, true);
        state
            .genie_minimized
            .retain(|entry| entry.window != animation.window);
        state.genie_minimized.push(crate::state::MinimizedGenie {
            window: animation.window.clone(),
            frame: animation.frame,
            icon: animation.icon,
        });
        notify_done(state, &animation.window, false);
    } else {
        state
            .genie_minimized
            .retain(|entry| entry.window != animation.window);
        state.set_minimized(&animation.window, false);
        state.focus_window(Some(animation.window.clone()));
        notify_done(state, &animation.window, true);
    }
}

/// Starts folding a window into its dock target.
pub fn minimize(state: &mut Kitwm, window: &Window) {
    finish_in_flight(state);
    // Focus the window before its flight so the in-genie window is the
    // focused one throughout (synchronous seat focus — no roundtrip,
    // keeps the gesture snappy). Focus transfers on landing via
    // set_minimized, only if it is still focused then.
    state.focus_window(Some(window.clone()));
    if !state.genie_enabled {
        state.set_minimized(window, true);
        return;
    }
    let Some(frame) = state.window_frame(window) else {
        state.set_minimized(window, true);
        return;
    };
    let icon = target_for(state, window).unwrap_or_else(|| default_icon(state));
    let params = Params::from_settings(&state.settings);
    state.genie = Some(Animation {
        window: window.clone(),
        frame: frame.outer(),
        icon,
        fold: true,
        started: Instant::now(),
        duration: Duration::from_millis(params.fold_ms),
        captured_once: false,
    });
}

/// Starts unfolding a minimized window from a dock target.
pub fn restore(state: &mut Kitwm, window: &Window, icon: Option<Rectangle<i32, Logical>>) {
    finish_in_flight(state);
    if !state.genie_enabled {
        state.set_minimized(window, false);
        return;
    }
    let Some(index) = state
        .genie_minimized
        .iter()
        .position(|entry| &entry.window == window)
    else {
        state.set_minimized(window, false);
        return;
    };
    let entry = state.genie_minimized.remove(index);
    // Measure the frame the layout would assign *now* (it may have
    // changed since minimize: other windows opened/closed). Landing
    // on the stale entry frame snapped back at unfold end.
    let fresh_frame = {
        for view in &mut state.views {
            for client in &mut view.clients {
                if &client.window == window {
                    client.minimized = false;
                }
            }
        }
        state.arrange_views();
        let measured = state.window_frame(window).map(|frame| frame.outer());
        for view in &mut state.views {
            for client in &mut view.clients {
                if &client.window == window {
                    client.minimized = true;
                }
            }
        }
        state.arrange_views();
        measured
    };
    let params = Params::from_settings(&state.settings);
    state.genie = Some(Animation {
        window: entry.window,
        frame: fresh_frame.unwrap_or(entry.frame),
        icon: icon.unwrap_or(entry.icon),
        fold: false,
        started: Instant::now(),
        duration: Duration::from_millis(params.unfold_ms),
        captured_once: false,
    });
}

/// Renders one window and its titlebar into a transparent offscreen texture.
///
/// Capturing the output would bake the wallpaper into the rounded bar corners
/// and could include overlapping windows. A dedicated pass gives the genie a
/// clean premultiplied window with real transparency.
fn capture_window(
    renderer: &mut NativeRenderer,
    target: &VulkanTexture,
    state: &Kitwm,
    animation: &Animation,
    scale: f64,
    blur: &mut NativeBlur,
) -> anyhow::Result<VulkanTexture> {
    let frame_rect = animation.frame;
    let phys = |v: i32| (v as f64 * scale).round() as i32;
    let texture_size =
        Size::<i32, Buffer>::from((phys(frame_rect.size.w), phys(frame_rect.size.h)));
    let render_size =
        Size::<i32, Physical>::from((phys(frame_rect.size.w), phys(frame_rect.size.h)));
    let format = smithay::backend::renderer::Texture::format(target).unwrap_or(Fourcc::Abgr8888);
    let mut texture = renderer
        .create_buffer(format, texture_size)
        .context("allocating the genie snapshot")?;
    let scale = Scale::from(scale);

    let client_facts = state
        .views
        .iter()
        .flat_map(|view| view.clients.iter())
        .find(|client| client.window == animation.window)
        .map(|client| {
            // Minimized clients have frame=None (arrange clears it);
            // synthesize outer/content from the animation frame so
            // restore captures keep the titlebar and bar offset.
            let synthesized = (animation.frame, {
                let outer = animation.frame;
                let bar_h = if client.titlebar_visible && state.settings.titlebar.attached {
                    state.titlebar_style.reserved()
                } else {
                    0
                };
                smithay::utils::Rectangle::new(
                    (outer.loc.x, outer.loc.y + bar_h).into(),
                    (
                        outer.size.w,
                        (outer.size.h - bar_h).max(1),
                    )
                        .into(),
                )
            });
            (
                client.id,
                Some(
                    client
                        .frame
                        .as_ref()
                        .map(|frame| (frame.outer(), frame.content))
                        .unwrap_or(synthesized),
                ),
                client.shadow.clone(),
                client.border.clone(),
            )
        });
    let bar_data = state
        .views
        .iter()
        .flat_map(|view| view.clients.iter())
        .find(|client| client.window == animation.window)
        .and_then(|client| {
            let bar = match client.frame.as_ref().and_then(|frame| frame.bar) {
                Some(bar) => bar,
                None => {
                    if !client.titlebar_visible || !state.settings.titlebar.attached {
                        return None;
                    }
                    let outer = animation.frame;
                    let bar_h = state.titlebar_style.reserved();
                    if bar_h <= 0 {
                        return None;
                    }
                    smithay::utils::Rectangle::new(
                        outer.loc,
                        (outer.size.w, bar_h).into(),
                    )
                }
            };
            Some((
                client.titlebar.buffer.clone(),
                client.titlebar.pad,
                bar,
                client.titlebar.texture_size(),
            ))
        });

    // Window origin in texture coords: live origin is
    // content.loc + geometry inset; texture origin is outer.loc.
    // Omitting the inset shifted Electron snapshots by its margin.
    let inset = crate::state::window_inset(&animation.window);
    let (off_x, off_y) = client_facts
        .as_ref()
        .and_then(|(_, frame, _, _)| *frame)
        .map_or((0, 0), |(outer, content)| {
            (
                content.loc.x - outer.loc.x,
                content.loc.y - outer.loc.y,
            )
        });
    let content_offset = Point::<i32, Physical>::from((phys(off_x - inset.x), phys(off_y - inset.y)));
    let elements: Vec<WaylandSurfaceRenderElement<NativeRenderer>> =
        smithay::backend::renderer::element::AsRenderElements::render_elements(
            &animation.window,
            renderer,
            content_offset,
            scale,
            1.0,
        );

    let bar_element = if let Some((buffer, pad, bar, tex_size)) = &bar_data {
        let location =
            Point::<f64, Physical>::from((f64::from(phys(-*pad)), f64::from(phys(-*pad))));
        let size = smithay::utils::Size::<i32, smithay::utils::Logical>::from((
            bar.size.w + pad * 2,
            bar.size.h + pad * 2,
        ));
        Some(
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                location,
                buffer,
                None,
                Some(smithay::utils::Rectangle::from_size(
                    smithay::utils::Size::from((
                        f64::from(tex_size.w.max(1)),
                        f64::from(tex_size.h.max(1)),
                    )),
                )),
                Some(size),
                Kind::Unspecified,
            )
            .context("importing the genie titlebar")?,
        )
    } else {
        None
    };

    // Bake the blurred backdrop behind the window into the snapshot
    // (frozen for the flight) so the genie carries its glass with it
    // instead of showing the sharp scene through transparent corners
    // and a translucent titlebar background. Realtime blur resumes
    // on the live window when it lands.
    let backdrop: Option<(
        VulkanTexture,
        Rectangle<i32, Physical>,
        Size<i32, Physical>,
    )> = if state.settings.effects.blur_enabled {
            let game = state
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .find(|client| client.window == animation.window)
                .is_some_and(|client| client.game_mode_active());
            if game {
                None
            } else {
                let outer_phys = Rectangle::new(
                    Point::<i32, Physical>::from((
                        phys(frame_rect.loc.x),
                        phys(frame_rect.loc.y),
                    )),
                    Size::<i32, Physical>::from((
                        phys(frame_rect.size.w),
                        phys(frame_rect.size.h),
                    )),
                );
                let target_rect = Rectangle::from_size(Size::<i32, Physical>::from((
                    target.width as i32,
                    target.height as i32,
                )));
                outer_phys
                    .intersection(target_rect)
                    .filter(|clamped| clamped.size.w > 0 && clamped.size.h > 0)
                    .and_then(|clamped| {
                        let mut capture = renderer
                            .create_buffer(
                                format,
                                Size::<i32, Buffer>::from((
                                    clamped.size.w,
                                    clamped.size.h,
                                )),
                            )
                            .ok()?;
                        let mut target_clone = target.clone();
                        crate::scene::capture_target_region(
                            renderer,
                            &mut target_clone,
                            &capture,
                            (clamped.loc.x, clamped.loc.y).into(),
                        )
                        .ok()?;
                        let (output, _sync) = blur
                            .render(
                                renderer,
                                &capture,
                                copland::vulkan::BlurOptions {
                                    passes: state.settings.effects.blur_passes,
                                    offset: state.settings.effects.blur_radius,
                                    downsample: state.settings.effects.blur_downsample,
                                    noise: state.settings.effects.blur_noise,
                                    noise_mono: state.settings.effects.blur_noise_mono,
                                },
                            )
                            .ok()?;
                        Some((
                            output,
                            Rectangle::new(
                                (
                                    clamped.loc.x - phys(frame_rect.loc.x),
                                    clamped.loc.y - phys(frame_rect.loc.y),
                                )
                                    .into(),
                                clamped.size,
                            ),
                            clamped.size,
                        ))
                    })
            }
        } else {
            None
        };

    // Shadow + border baked in: without them the flight start/end
    // pops chrome in/out against the live window.
    let shadow_element = client_facts
        .as_ref()
        .and_then(|(_, frame, shadow, _)| {
            let shadow = shadow.as_ref()?;
            let (outer, content) = (*frame)?;
            let loc_logical: Point<i32, Logical> = (
                content.loc.x + shadow.offset.x - outer.loc.x,
                content.loc.y + shadow.offset.y - outer.loc.y,
            )
                .into();
            let p: Point<i32, Physical> = loc_logical.to_physical_precise_round(scale.x);
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                Point::<f64, Physical>::from((f64::from(p.x), f64::from(p.y))),
                &shadow.buffer,
                None,
                None,
                Some(Size::<i32, Logical>::from((
                    (shadow.size.w + content.size.w - shadow.built_content.w).max(1),
                    (shadow.size.h + content.size.h - shadow.built_content.h).max(1),
                ))),
                Kind::Unspecified,
            )
            .ok()
        });
    let border_elem = client_facts.as_ref().and_then(|(_, frame, _, border)| {
        let border = border.as_ref()?;
        let (outer, content) = (*frame)?;
        crate::scene::border_element(
            renderer,
            Rectangle::new(
                (content.loc.x - outer.loc.x, content.loc.y - outer.loc.y).into(),
                content.size,
            ),
            border,
            scale.x,
        )
    });

    let mut framebuffer = renderer
        .bind(&mut texture)
        .context("binding the genie snapshot")?;
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, render_size, Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(err) => return Err(err).context("starting the genie snapshot frame"),
        }
    };
    let full = Rectangle::<i32, Physical>::from_size((render_size.w, render_size.h).into());
    frame
        .clear([0.0, 0.0, 0.0, 0.0].into(), &[full])
        .context("clearing the genie snapshot")?;
    if let Some((backdrop, dest, src_size)) = &backdrop {
        let source = Rectangle::<f64, Buffer>::from_size((
            f64::from(src_size.w),
            f64::from(src_size.h),
        )
            .into());
        let _ = frame.render_texture_from_to(
            backdrop,
            source,
            *dest,
            &[full],
            &[],
            Transform::Normal,
            1.0,
        );
    }
    if let Some(element) = &shadow_element {
        let geometry = element.geometry(scale);
        element
            .draw(
                &mut frame,
                element.src(),
                geometry,
                &[Rectangle::from_size(geometry.size)],
                &[],
                None,
            )
            .context("drawing the shadow into the genie snapshot")?;
    }
    for element in &elements {
        let geometry = element.geometry(scale);
        element
            .draw(
                &mut frame,
                element.src(),
                geometry,
                &[Rectangle::from_size(geometry.size)],
                &[],
                None,
            )
            .context("drawing a window into the genie snapshot")?;
    }
    if let Some(element) = &bar_element {
        let geometry = element.geometry(scale);
        element
            .draw(
                &mut frame,
                element.src(),
                geometry,
                &[Rectangle::from_size(geometry.size)],
                &[],
                None,
            )
            .context("drawing the titlebar into the genie snapshot")?;
    }
    if let Some(element) = &border_elem {
        let geometry = element.geometry(scale);
        element
            .draw(
                &mut frame,
                element.src(),
                geometry,
                &[Rectangle::from_size(geometry.size)],
                &[],
                None,
            )
            .context("drawing the border into the genie snapshot")?;
    }
    let sync = frame.finish().context("submitting the genie snapshot")?;
    wait_frame(renderer, &sync);
    Ok(texture)
}

fn wait_frame(renderer: &mut NativeRenderer, sync: &smithay::backend::renderer::sync::SyncPoint) {
    let deadline = Instant::now() + Duration::from_millis(500);
}

/// Draws the active genie animation, if any.
pub fn draw(
    renderer: &mut NativeRenderer,
    target: &mut VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
    blur: &mut NativeBlur,
) -> anyhow::Result<()> {
    let Some(mut animation) = state.genie.take() else {
        return Ok(());
    };
    let size: Size<i32, Physical> = (target.width as i32, target.height as i32).into();
    let elapsed = animation.started.elapsed();
    let t = (elapsed.as_secs_f32() / animation.duration.as_secs_f32()).clamp(0.0, 1.0);
    let ease = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
    let progress = if animation.fold { ease } else { 1.0 - ease };

    // Live every frame: elements + realtime backdrop blur are
    // re-rendered from the current scene, then warped. No stored
    // snapshot; the window itself is skipped by the window draws
    // while this runs, so the warp is the only copy on screen.
    let snapshot = match capture_window(renderer, target, state, &animation, scale, blur) {
        Ok(texture) => {
            if !animation.captured_once {
                animation.captured_once = true;
                // First capture time must not consume flight progress.
                animation.started = Instant::now();
            }
            texture
        }
        Err(err) => {
            tracing::warn!("genie capture failed: {err:#}");
            if animation.fold {
                state.set_minimized(&animation.window, true);
            } else {
                state
                    .genie_minimized
                    .retain(|entry| entry.window != animation.window);
                state.set_minimized(&animation.window, false);
            }
            return Ok(());
        }
    };

    // Recompute progress after any capture clock restart above.
    let elapsed = animation.started.elapsed();
    let t = (elapsed.as_secs_f32() / animation.duration.as_secs_f32()).clamp(0.0, 1.0);
    let ease = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
    let progress = if animation.fold { ease } else { 1.0 - ease };

    let frame_rect = animation.frame;
    let icon = animation.icon;
    let union = {
        let min_x = frame_rect.loc.x.min(icon.loc.x);
        let min_y = frame_rect.loc.y.min(icon.loc.y);
        let max_x = (frame_rect.loc.x + frame_rect.size.w).max(icon.loc.x + icon.size.w);
        let max_y = (frame_rect.loc.y + frame_rect.size.h).max(icon.loc.y + icon.size.h);
        Rectangle::new(
            (min_x, min_y).into(),
            ((max_x - min_x).max(1), (max_y - min_y).max(1)).into(),
        )
    };
    if !renderer.animation_program_ready(ProgramType::Open, GENIE_FRAGMENT) {
        // Trigger preparation in case this backend never warmed it at
        // init (nested only warmed it via drm.rs before). The fallback
        // open shader has a different geometry contract. Keep the
        // animation waiting (progress is time based) until ours is installed,
        // restarting its clock so the flight does not lose the wait.
        let _ = renderer.animation_program(ProgramType::Open, GENIE_FRAGMENT);
        animation.started = Instant::now();
        state.genie = Some(animation);
        return Ok(());
    }
    let params = Params::from_settings(&state.settings);
    let program: std::sync::Arc<Program> = renderer
        .animation_program(ProgramType::Open, GENIE_FRAGMENT)
        .context("compiling the genie shader")?;
    let mut textures = HashMap::new();
    textures.insert("clarion_tex".to_owned(), snapshot);
    let uniforms = [
        Uniform::new("progress", UniformValue::_1f(progress)),
        Uniform::new(
            "frame_x",
            UniformValue::_1f((frame_rect.loc.x - union.loc.x) as f32),
        ),
        Uniform::new(
            "frame_y",
            UniformValue::_1f((frame_rect.loc.y - union.loc.y) as f32),
        ),
        Uniform::new("frame_w", UniformValue::_1f(frame_rect.size.w as f32)),
        Uniform::new("frame_h", UniformValue::_1f(frame_rect.size.h as f32)),
        Uniform::new(
            "icon_x",
            UniformValue::_1f((icon.loc.x - union.loc.x) as f32),
        ),
        Uniform::new(
            "icon_y",
            UniformValue::_1f((icon.loc.y - union.loc.y) as f32),
        ),
        Uniform::new("icon_w", UniformValue::_1f(icon.size.w as f32)),
        Uniform::new("icon_h", UniformValue::_1f(icon.size.h as f32)),
        Uniform::new("lead", UniformValue::_1f(params.lead)),
        Uniform::new("trail", UniformValue::_1f(params.trail)),
        Uniform::new("absorb", UniformValue::_1f(params.absorb)),
        Uniform::new("curvature", UniformValue::_1f(params.curvature)),
        Uniform::new("tail_fade", UniformValue::_1f(params.tail_fade)),
        Uniform::new(
            "dst_w",
            UniformValue::_1f((union.size.w as f64 * scale) as f32),
        ),
        Uniform::new(
            "dst_h",
            UniformValue::_1f((union.size.h as f64 * scale) as f32),
        ),
        Uniform::new(
            "src_w",
            UniformValue::_1f((frame_rect.size.w as f64 * scale) as f32),
        ),
        Uniform::new(
            "src_h",
            UniformValue::_1f((frame_rect.size.h as f64 * scale) as f32),
        ),
    ];

    let source = Rectangle::<f64, Buffer>::new((0.0, 0.0).into(), (1.0, 1.0).into());
    let union_loc: Point<i32, Physical> = union.loc.to_physical_precise_round(scale);
    let union_end: Point<i32, Physical> = (union.loc + union.size).to_physical_precise_round(scale);
    let destination = Rectangle::<i32, Physical>::new(
        union_loc,
        Size::from((
            (union_end.x - union_loc.x).max(1),
            (union_end.y - union_loc.y).max(1),
        )),
    );
    let draw = (|| -> anyhow::Result<()> {
        let mut framebuffer = renderer.bind(target).context("binding the genie target")?;
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut frame = loop {
            match renderer.render(&mut framebuffer, size, Transform::Normal) {
                Ok(frame) => break frame,
                Err(err) if err.is_busy() && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(err) => return Err(err).context("starting the genie frame"),
            }
        };
        frame
            .draw_animation_shader(
                &program,
                &textures,
                &uniforms,
                source,
                destination,
                &[Rectangle::from_size(destination.size)],
            )
            .context("drawing the genie")?;
        let sync = frame.finish().context("submitting the genie frame")?;
        wait_frame(renderer, &sync);
        Ok(())
    })();
    if let Err(err) = draw {
        tracing::warn!("genie draw failed: {err:#}");
        if animation.fold {
            state.set_minimized(&animation.window, true);
        } else {
            state.set_minimized(&animation.window, false);
        }
        return Ok(());
    }

    if t >= 1.0 {
        if animation.fold {
            state.set_minimized(&animation.window, true);
            notify_done(state, &animation.window, false);
            state.genie_minimized.push(crate::state::MinimizedGenie {
                window: animation.window,
                frame: frame_rect,
                icon,
            });
        } else {
            state.set_minimized(&animation.window, false);
            state.focus_window(Some(animation.window.clone()));
            notify_done(state, &animation.window, true);
        }
        return Ok(());
    }
    state.genie = Some(animation);
    Ok(())
}

/// Publishes mango-compatible `watch genie` completion event.
fn notify_done(state: &Kitwm, window: &Window, restore: bool) {
    let Some(server) = state.ipc.as_ref() else {
        return;
    };
    let Some(client) = state
        .views
        .iter()
        .flat_map(|view| view.clients.iter())
        .find(|client| &client.window == window)
    else {
        return;
    };
    let (_, app_id) = crate::state::window_title(window);
    let event = serde_json::json!({
        "event": "done",
        "id": client.id,
        "appid": app_id,
        "restore": restore,
    });
    server.events().publish(event.to_string());
}
