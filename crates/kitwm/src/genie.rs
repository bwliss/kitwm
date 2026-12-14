//! Shader-based Genie minimize and restore.
//!
//! mango folds a captured window into strips on the CPU. Kit captures the
//! window frame once, then warps the whole texture in one fragment shader:
//! every destination pixel is mapped back through the same lead/trail/absorb
//! curve the C implementation uses. The animation is drawn in its own
//! non-clearing frame after the scene, so the flying window always sits above
//! every other window and the cursor stays on top of it.
//!
//! The animation state is expressed as a native frame transform
//! ([`Animation::frame_transform`]): one clock started at launch, one eased
//! progress sampled per draw, and a rect lerped from the window rect to the
//! dock point-rect by that same progress (see [`crate::genie_warp`] for the
//! sheet-fold grid a mesh draw would consume). The per-frame capture exists
//! only because the Vulkan warp needs a texture; it never restarts the
//! clock. If the shader is not compiled yet the flight simply waits —
//! progress keeps advancing from the launch instant — and after three
//! durations the animation is force-completed so a stuck compile can never
//! strand the window outside the normal draw.

use std::time::{Duration, Instant};

use anyhow::Context as _;
use copland::vulkan::{NativeBlur, NativeRenderer, VulkanTexture};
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
use crate::genie_warp::RectF;

/// The one-quad genie warp. The interpolation of `clarion_v_coords` gives the
/// destination pixel position in the union rectangle; the shader inverts the
/// strip geometry and samples the captured frame.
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
    /// Launch instant. Set once when the fold/restore starts and never
    /// restarted afterwards — captures and shader waits included.
    started: Instant,
    /// Total duration.
    duration: Duration,
}

/// How long after launch an animation may live before it is
/// force-completed. Normal flights end at `duration`; the extra span only
/// covers a shader that is still compiling when the flight time runs out.
fn hard_timeout(duration: Duration) -> Duration {
    duration.checked_mul(3).unwrap_or(Duration::MAX)
}

/// Raw (uneased) progress at `now`: elapsed since launch over `duration`,
/// clamped to `[0, 1]`. A zero duration is instantly complete.
fn raw_progress_at(started: Instant, duration: Duration, now: Instant) -> f32 {
    if duration.is_zero() {
        return 1.0;
    }
    let elapsed = now.checked_duration_since(started).unwrap_or_default();
    (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
}

/// Whether the hard timeout has passed at `now`.
fn timed_out_at(started: Instant, duration: Duration, now: Instant) -> bool {
    let elapsed = now.checked_duration_since(started).unwrap_or_default();
    elapsed > hard_timeout(duration)
}

/// Whether an animation launched at `started` should still be considered
/// active at `now`. This holds until the hard timeout, not merely until
/// `duration`: when the shader is still compiling at `duration`, the
/// frame-needed gates must keep pumping frames so the timeout
/// force-completion in [`draw`] is actually reached. Normal flights are
/// removed from `state.genie` by the draw that completes them, so this
/// extension is only observable on the stuck-shader path.
fn active_at(started: Instant, duration: Duration, now: Instant) -> bool {
    !timed_out_at(started, duration, now)
}

/// Eased warp progress at `now` for a flight launched at `started`:
/// the raised cosine the original shader genie flew with
/// (`0.5 - 0.5*cos(pi*raw)`) while folding, its complement while
/// restoring, clamped to `[0, 1]`. The MD3-accelerate bezier that
/// briefly replaced it changed the flight's wall-clock feel without
/// touching the fold geometry; the cosine is the tuned behaviour.
fn warp_progress_at(started: Instant, duration: Duration, fold: bool, now: Instant) -> f32 {
    let raw = raw_progress_at(started, duration, now);
    let eased = 0.5 - 0.5 * (std::f32::consts::PI * raw).cos();
    let warp = if fold { eased } else { 1.0 - eased };
    warp.clamp(0.0, 1.0)
}

/// The per-frame geometry of an in-flight genie flight: the seam a native
/// `window_frame` integration consumes instead of skipping the window in
/// the live draw and warping a capture in a side path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GenieFrameTransform {
    /// Animated frame rect `(x, y, w, h)` in output coordinates: the window
    /// rect lerped toward the dock point-rect by `warp_progress`. At
    /// `warp_progress = 0` this is the full window rect; at `1` it has
    /// collapsed onto `dock`.
    pub rect: RectF,
    /// Eased warp amount: `0` = full window, `1` = fully folded into the
    /// dock. Follows the same curve as the rect so a mesh warp and the
    /// rect animation can never disagree within a frame.
    pub warp_progress: f64,
    /// Dock target point (icon centre) in output coordinates.
    pub dock: (f64, f64),
    /// True once the raw flight time has elapsed. The caller draws one
    /// final collapsed frame (if it needs to) and then finalizes the
    /// minimized/restored state.
    pub complete: bool,
}

/// Computes the frame transform for a flight with the given launch state.
/// Returns `None` once the hard timeout passes, signalling the caller to
/// force-complete without drawing.
#[allow(clippy::too_many_arguments)]
fn compute_frame_transform(
    frame: Rectangle<i32, Logical>,
    icon: Rectangle<i32, Logical>,
    fold: bool,
    started: Instant,
    duration: Duration,
    now: Instant,
) -> Option<GenieFrameTransform> {
    if timed_out_at(started, duration, now) {
        return None;
    }
    let warp = f64::from(warp_progress_at(started, duration, fold, now));
    let dock = (
        f64::from(icon.loc.x) + f64::from(icon.size.w) * 0.5,
        f64::from(icon.loc.y) + f64::from(icon.size.h) * 0.5,
    );
    let from = (
        f64::from(frame.loc.x),
        f64::from(frame.loc.y),
        f64::from(frame.size.w.max(0)),
        f64::from(frame.size.h.max(0)),
    );
    Some(GenieFrameTransform {
        rect: crate::genie_warp::lerp_rect_f(from, (dock.0, dock.1, 0.0, 0.0), warp),
        warp_progress: warp,
        dock,
        complete: raw_progress_at(started, duration, now) >= 1.0,
    })
}

impl Animation {
    /// Whether the animation is still progressing, measured from the
    /// launch instant (which is never restarted). See [`active_at`] for
    /// why this extends to the hard timeout rather than `duration`.
    #[must_use]
    pub fn is_active(&self) -> bool {
        active_at(self.started, self.duration, Instant::now())
    }

    /// Raw (uneased) progress at `now`, clamped to `[0, 1]`.
    #[must_use]
    pub fn raw_progress(&self, now: Instant) -> f32 {
        raw_progress_at(self.started, self.duration, now)
    }

    /// Eased warp progress at `now`: `0` = full window, `1` = folded into
    /// the dock. Pure in `now` — repeated calls with the same instant
    /// return the same value, so one sample per draw is enough.
    #[must_use]
    pub fn progress(&self, now: Instant) -> f32 {
        warp_progress_at(self.started, self.duration, self.fold, now)
    }

    /// This frame's native transform at `now`, or `None` once the hard
    /// timeout has passed and the flight must be force-completed without
    /// drawing. This is the single progress computation for a draw: the
    /// rect and `warp_progress` always describe the same instant.
    #[must_use]
    pub fn frame_transform(&self, now: Instant) -> Option<GenieFrameTransform> {
        compute_frame_transform(
            self.frame,
            self.icon,
            self.fold,
            self.started,
            self.duration,
            now,
        )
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

/// Lands an animation in its final state: a fold ends minimized with a
/// `genie_minimized` entry for the later unfold, an unfold ends restored
/// and focused. Used for normal completion, snap-completion of a
/// superseded flight, and hard-timeout force-completion so every path
/// leaves identical state behind.
fn finalize(state: &mut Kitwm, animation: Animation) {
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

/// Snap-completes any in-flight animation before a new one takes the
/// single genie slot. Without this, a second restore issued during an
/// unfold (repeated dock clicks) silently drops the first animation:
/// its genie_minimized entry was already removed at restore start, so
/// the window stayed minimized with no way back but another restore.
fn finish_in_flight(state: &mut Kitwm) {
    let Some(animation) = state.genie.take() else {
        return;
    };
    finalize(state, animation);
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
    // Bake at the live mapped opacity: the snapshot must match the
    // window as drawn (translucent clients stay translucent over
    // the baked frost), not an opaque copy that pops at flight start.
    let live_alpha = state
        .views
        .iter()
        .flat_map(|view| view.clients.iter())
        .find(|client| client.window == animation.window)
        .map_or(1.0, |client| {
            let focused = state.focused.as_ref() == Some(&animation.window);
            let base = if focused {
                state.settings.appearance.active_opacity
            } else {
                state.settings.appearance.inactive_opacity
            };
            let (_, eff_opacity, _) = crate::decor::effective_light(&state.settings, client);
            (base * eff_opacity).clamp(0.0, 1.0)
        });
    let elements: Vec<WaylandSurfaceRenderElement<NativeRenderer>> =
        smithay::backend::renderer::element::AsRenderElements::render_elements(
            &animation.window,
            renderer,
            content_offset,
            scale,
            live_alpha,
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
        frame.set_corner_radii([0.0; 4]);
    }
    frame.set_content_alpha(live_alpha);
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
    frame.set_content_alpha(1.0);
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
    frame.set_content_alpha(live_alpha);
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
    frame.set_content_alpha(1.0);
    let sync = frame.finish().context("submitting the genie snapshot")?;
    wait_frame(renderer, &sync);
    // Final silhouette mask: every baked layer above is a square
    // raster. Copy the snapshot through the corner-radius clip at
    // the full snapshot rect so no square corner survives into the
    // warp (radii are dst-relative).
    let radii = {
        let base = state
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.window == animation.window)
            .map_or(state.settings.appearance.border_radius.max(0), |client| {
                crate::decor::effective_light(&state.settings, client)
                    .0
                    .max(0)
            });
        let attached = state
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.window == animation.window)
            .is_some_and(|client| {
                client.titlebar_visible
                    && client
                        .frame
                        .as_ref()
                        .is_some_and(|frame| frame.bar.is_some())
                    && state.settings.titlebar.attached
            });
        let top = if attached {
            state.settings.titlebar.radius.max(0)
        } else {
            base
        };
        [top, top, base, base].map(|r| r as f32 * scale.x as f32)
    };
    let mut masked = renderer
        .create_buffer(format, texture_size)
        .context("allocating the genie mask target")?;
    let mut fb = renderer
        .bind(&mut masked)
        .context("binding the genie mask target")?;
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut mframe = loop {
        match renderer.render(&mut fb, render_size, Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(err) => return Err(err).context("starting the genie mask frame"),
        }
    };
    mframe.set_corner_radii(radii);
    mframe
        .render_texture_from_to(
            &texture,
            Rectangle::<f64, Buffer>::from_size((
                f64::from(render_size.w),
                f64::from(render_size.h),
            )
                .into()),
            full,
            &[full],
            &[],
            Transform::Normal,
            1.0,
        )
        .context("masking the genie snapshot")?;
    let sync = mframe.finish().context("submitting the genie mask")?;
    wait_frame(renderer, &sync);
    Ok(masked)
}

fn wait_frame(renderer: &mut NativeRenderer, sync: &smithay::backend::renderer::sync::SyncPoint) {
    let deadline = Instant::now() + Duration::from_millis(500);
}

/// Draws the active genie animation, if any.
/// Renders the genie's warped silhouette as a solid shadow colour into
/// an offscreen texture, blurs it, and returns the texture plus the
/// screen rect it must be drawn at. This is the shape copy the sheet
/// itself uses, so the shadow follows the fold instead of staying a
/// rectangle behind it.
#[allow(clippy::too_many_arguments)]
fn build_warped_shadow(
    renderer: &mut NativeRenderer,
    blur: &mut NativeBlur,
    grid: &[[f32; 2]],
    segs: usize,
    scale: f64,
    spec: &crate::decor::GpuShadowSpec,
    format: Fourcc,
    snapshot: &VulkanTexture,
) -> Option<(
    copland::vulkan::VulkanTexture,
    Rectangle<i32, Physical>,
    Vec<copland::vulkan::MeshGpuVertex>,
)> {
    use smithay::backend::renderer::Frame as _;
    let ox = f64::from(spec.offset_x) * scale;
    let oy = f64::from(spec.offset_y) * scale;
    let pad = 2;
    let padx = pad + ox.abs().ceil() as i32;
    let pady = pad + oy.abs().ceil() as i32;
    // Union of the warped vertices, rounded out and expanded for the
    // blur support plus the drop offset.
    let (mut x0, mut y0, mut x1, mut y1) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for v in grid {
        x0 = x0.min(f64::from(v[0]));
        y0 = y0.min(f64::from(v[1]));
        x1 = x1.max(f64::from(v[0]));
        y1 = y1.max(f64::from(v[1]));
    }
    let loc: Point<i32, Physical> = Point::<i32, Logical>::from((
        x0.floor() as i32,
        y0.floor() as i32,
    ))
    .to_physical_precise_round(scale);
    let end: Point<i32, Physical> = Point::<i32, Logical>::from((
        x1.ceil() as i32,
        y1.ceil() as i32,
    ))
    .to_physical_precise_round(scale);
    let dest = Rectangle::<i32, Physical>::new(
        (loc.x - padx, loc.y - pady).into(),
        (
            (end.x - loc.x) + 2 * padx,
            (end.y - loc.y) + 2 * pady,
        )
            .into(),
    );
    if dest.size.w <= 0 || dest.size.h <= 0 {
        return None;
    }
    let w = dest.size.w as f64;
    let h = dest.size.h as f64;
    let vertex = |index: usize| -> copland::vulkan::MeshGpuVertex {
        let row = index / (segs + 1);
        let col = index % (segs + 1);
        let g = grid[index];
        copland::vulkan::MeshGpuVertex {
            position: [
                ((f64::from(g[0]) * scale + ox - f64::from(dest.loc.x)) / w) as f32,
                ((f64::from(g[1]) * scale + oy - f64::from(dest.loc.y)) / h) as f32,
            ],
            uv: [col as f32 / segs as f32, row as f32 / segs as f32],
        }
    };
    let mut vertices = Vec::with_capacity(segs * segs * 6);
    for row in 0..segs {
        for col in 0..segs {
            let a = row * (segs + 1) + col;
            let b = a + 1;
            let c = a + segs + 1;
            let d = c + 1;
            vertices.extend([vertex(a), vertex(b), vertex(c), vertex(b), vertex(d), vertex(c)]);
        }
    }
    // Shadow-silhouette texture: the masked snapshot drawn with
    // the shadow colour as tint, so its alpha carries the rounded
    // silhouette through the mesh (a solid quad showed square
    // corners past the rounded sheet).
    let snap_size: Size<i32, Buffer> =
        Size::from((snapshot.width as i32, snapshot.height as i32));
    let mut shadow_tex = renderer.create_buffer(format, snap_size).ok()?;
    {
        let render_size: Size<i32, Physical> =
            Size::from((snapshot.width as i32, snapshot.height as i32));
        let mut fb = renderer.bind(&mut shadow_tex).ok()?;
        let mut frame = renderer
            .render(&mut fb, render_size, Transform::Normal)
            .ok()?;
        let full = [Rectangle::from_size(render_size)];
        frame.clear([0.0, 0.0, 0.0, 0.0].into(), &full).ok()?;
        frame
            .render_texture_from_to_tinted(
                snapshot,
                Rectangle::<f64, Buffer>::from_size((
                    f64::from(snapshot.width),
                    f64::from(snapshot.height),
                )
                    .into()),
                Rectangle::from_size(render_size),
                &full,
                Transform::Normal,
                1.0,
                [spec.color[0], spec.color[1], spec.color[2], 1.0],
            )
            .ok()?;
        let _ = frame.finish().ok()?;
    }
    // Soften the silhouette with the realtime blur chain (same
    // texture rect the mesh samples, so no banding or drift):
    // a hard-edged solid shadow read as a flat cutout in flight.
    let shadow_tex = match blur.render(
        renderer,
        &shadow_tex,
        copland::vulkan::BlurOptions {
            passes: 3,
            offset: f64::from(spec.blur),
            downsample: false,
            noise: 0.0,
            noise_mono: false,
        },
    ) {
        Ok((output, _sync)) => output,
        Err(err) => {
            tracing::warn!(?err, "genie shadow blur failed; using hard silhouette");
            shadow_tex
        }
    };
    Some((shadow_tex, dest, vertices))
}

pub fn draw(
    renderer: &mut NativeRenderer,
    target: &mut VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
    blur: &mut NativeBlur,
) -> anyhow::Result<()> {
    let Some(animation) = state.genie.take() else {
        return Ok(());
    };
    let size: Size<i32, Physical> = (target.width as i32, target.height as i32).into();
    // One clock sample drives capture, warp, and completion for the whole
    // draw. The launch instant is never restarted.
    let now = Instant::now();
    let Some(transform) = animation.frame_transform(now) else {
        // Hard timeout (three durations): force-complete into the same
        // state a landed flight would leave.
        tracing::warn!("genie animation timed out; force-completing");
        finalize(state, animation);
        return Ok(());
    };
    // Live every frame: elements + realtime backdrop blur are
    // re-rendered from the current scene, then mesh-warped. No stored
    // snapshot; the window itself is skipped by the window draws
    // while this runs, so the warp is the only copy on screen.
    let snapshot = match capture_window(renderer, target, state, &animation, scale, blur) {
        Ok(texture) => texture,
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

    let frame_rect = animation.frame;
    let icon = animation.icon;
    let params = Params::from_settings(&state.settings);
    let shader_params = crate::genie_warp::GenieShaderParams {
        lead: f64::from(params.lead),
        trail: f64::from(params.trail),
        absorb: f64::from(params.absorb),
        curvature: f64::from(params.curvature),
    };
    // Forward mesh warp: grid vertices are exact shader-model screen
    // positions (see genie_warp::warp_grid_shader), rasterized as a
    // triangle mesh over the captured frame texture. This replaces
    // the inverse-warp fragment shader: same fold profile and
    // parameters, no per-pixel shader compile gate, no one-quad
    // interpolation of a nonlinear warp.
    // 64 rows keep the mesh-vs-shader silhouette error under ~1.3px at
    // the tau=1 kink (24 rows was visibly faceted mid-flight).
    const SEGS: usize = 64;
    let grid = crate::genie_warp::warp_grid_shader(
        crate::rules::layout_semantics::IRect::new(
            frame_rect.loc.x,
            frame_rect.loc.y,
            frame_rect.size.w,
            frame_rect.size.h,
        ),
        crate::rules::layout_semantics::IRect::new(icon.loc.x, icon.loc.y, icon.size.w, icon.size.h),
        f64::from(transform.warp_progress),
        SEGS,
        &shader_params,
    );
    let (mut bx0, mut by0, mut bx1, mut by1) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for v in &grid {
        bx0 = bx0.min(f64::from(v[0]));
        by0 = by0.min(f64::from(v[1]));
        bx1 = bx1.max(f64::from(v[0]));
        by1 = by1.max(f64::from(v[1]));
    }
    let bbox = Rectangle::new(
        (bx0.floor() as i32, by0.floor() as i32).into(),
        (
            ((bx1.ceil() - bx0.floor()) as i32).max(1),
            ((by1.ceil() - by0.floor()) as i32).max(1),
        )
            .into(),
    );
    let bbox_loc: Point<i32, Physical> = bbox.loc.to_physical_precise_round(scale);
    let bbox_end: Point<i32, Physical> =
        (bbox.loc + bbox.size).to_physical_precise_round(scale);
    let destination = Rectangle::<i32, Physical>::new(
        bbox_loc,
        Size::from((
            (bbox_end.x - bbox_loc.x).max(1),
            (bbox_end.y - bbox_loc.y).max(1),
        )),
    );
    let bw = f64::from(bbox.size.w.max(1));
    let bh = f64::from(bbox.size.h.max(1));
    let vertex = |index: usize| -> copland::vulkan::MeshGpuVertex {
        let row = index / (SEGS + 1);
        let col = index % (SEGS + 1);
        let g = grid[index];
        copland::vulkan::MeshGpuVertex {
            position: [
                ((f64::from(g[0]) - f64::from(bbox.loc.x)) / bw) as f32,
                ((f64::from(g[1]) - f64::from(bbox.loc.y)) / bh) as f32,
            ],
            uv: [
                col as f32 / SEGS as f32,
                row as f32 / SEGS as f32,
            ],
        }
    };
    let mut vertices = Vec::with_capacity(SEGS * SEGS * 6);
    for row in 0..SEGS {
        for col in 0..SEGS {
            let a = row * (SEGS + 1) + col;
            let b = a + 1;
            let c = a + SEGS + 1;
            let d = c + 1;
            vertices.extend([vertex(a), vertex(b), vertex(c), vertex(b), vertex(d), vertex(c)]);
        }
    }
    let alpha = crate::genie_warp::tail_alpha(
        f64::from(transform.warp_progress),
        f64::from(params.tail_fade),
    ) as f32;
    // Rect-based spec: unfold flights have no live frame (the window is
    // minimized), so the frame-bound builder would return None.
    let genie_spec = state
        .views
        .iter()
        .flat_map(|view| view.clients.iter())
        .find(|client| client.window == animation.window)
        .and_then(|client| {
            crate::decor::gpu_shadow_spec_rect(
                &state.settings,
                client,
                state.focused.as_ref() == Some(&animation.window),
                bbox,
            )
        });
    let shadow_alpha = genie_spec
        .as_ref()
        .map_or(0.0, |spec| spec.opacity * alpha);
    let warped_shadow = genie_spec.as_ref().and_then(|spec| {
        let format = smithay::backend::renderer::Texture::format(target)
            .unwrap_or(Fourcc::Abgr8888);
        build_warped_shadow(renderer, blur, &grid, SEGS, scale, spec, format, &snapshot)
    });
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
        // The shadow is the same warped mesh carrying the masked
        // snapshot's silhouette in the shadow colour. No offscreen
        // blur, so it cannot band or drift; it folds with the sheet.
        if let Some((solid, dest, shadow_vertices)) = &warped_shadow {
            frame
                .draw_mesh_texture(
                    solid,
                    *dest,
                    &[Rectangle::from_size(dest.size)],
                    shadow_vertices.clone(),
                    [1.0, 1.0],
                    shadow_alpha,
                )
                .context("drawing the genie shadow")?;
        }
        frame
            .draw_mesh_texture(
                &snapshot,
                destination,
                &[Rectangle::from_size(destination.size)],
                vertices,
                [1.0, 1.0],
                alpha,
            )
            .context("drawing the genie mesh")?;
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

    if transform.complete {
        finalize(state, animation);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn at(started: Instant, ms: u64) -> Instant {
        started + Duration::from_millis(ms)
    }

    #[test]
    fn raw_progress_measures_from_launch_and_clamps() {
        let started = Instant::now();
        let duration = Duration::from_millis(400);
        assert_eq!(raw_progress_at(started, duration, started), 0.0);
        assert_eq!(raw_progress_at(started, duration, at(started, 200)), 0.5);
        assert_eq!(raw_progress_at(started, duration, at(started, 400)), 1.0);
        assert_eq!(raw_progress_at(started, duration, at(started, 4_000)), 1.0);
        // An instant before launch saturates to zero instead of panicking.
        assert_eq!(
            raw_progress_at(at(started, 100), duration, started),
            0.0
        );
        // Zero duration is instantly complete.
        assert_eq!(raw_progress_at(started, Duration::ZERO, started), 1.0);
    }

    #[test]
    fn warp_progress_flies_the_original_cosine() {
        let started = Instant::now();
        let duration = Duration::from_millis(400);
        // Endpoints.
        assert_eq!(warp_progress_at(started, duration, true, started), 0.0);
        assert_eq!(
            warp_progress_at(started, duration, true, at(started, 400)),
            1.0
        );
        assert_eq!(warp_progress_at(started, duration, false, started), 1.0);
        assert_eq!(
            warp_progress_at(started, duration, false, at(started, 400)),
            0.0
        );
        // The raised cosine the original shader genie flew with:
        // exactly 0.5 at the temporal midpoint.
        let mid = at(started, 200);
        let warp = warp_progress_at(started, duration, true, mid);
        assert!((warp - 0.5).abs() < 1e-6, "warp {warp} != cosine 0.5");
        // Restore is the exact complement at the same instant.
        let restore = warp_progress_at(started, duration, false, mid);
        assert!((restore - (1.0 - warp)).abs() < 1e-6);
    }

    #[test]
    fn warp_progress_is_pure_in_now() {
        // The single-computation contract: sampling the same instant more
        // than once (the old draw sampled twice, after a clock restart)
        // cannot change the answer, and sampling is measured from launch
        // regardless of how many earlier samples happened.
        let started = Instant::now();
        let duration = Duration::from_millis(400);
        let now = at(started, 150);
        let first = warp_progress_at(started, duration, true, now);
        let _ = warp_progress_at(started, duration, true, at(started, 50));
        let _ = warp_progress_at(started, duration, true, at(started, 300));
        assert_eq!(first, warp_progress_at(started, duration, true, now));
        // Monotonic in now for a fold.
        let mut previous = 0.0f32;
        for ms in (0..=400).step_by(25) {
            let warp = warp_progress_at(started, duration, true, at(started, ms));
            assert!(warp >= previous, "warp went backwards at {ms}ms");
            previous = warp;
        }
        assert_eq!(previous, 1.0);
    }

    #[test]
    fn hard_timeout_bounds_a_stuck_flight() {
        let started = Instant::now();
        let duration = Duration::from_millis(100);
        assert_eq!(hard_timeout(duration), Duration::from_millis(300));
        // Active through the nominal flight and the shader-wait span...
        assert!(active_at(started, duration, started));
        assert!(active_at(started, duration, at(started, 100)));
        assert!(active_at(started, duration, at(started, 299)));
        assert!(active_at(started, duration, at(started, 300)));
        // ...and inactive once the timeout passes, so the frame-needed
        // gates in state/drm/winit_vk cannot stay blocked forever.
        assert!(!active_at(started, duration, at(started, 301)));
        assert!(!active_at(started, duration, at(started, 10_000)));
        assert!(timed_out_at(started, duration, at(started, 301)));
        assert!(!timed_out_at(started, duration, at(started, 300)));
    }

    #[test]
    fn frame_transform_collapses_rect_to_dock() {
        let frame = Rectangle::new((10, 20).into(), (200, 100).into());
        let icon = Rectangle::new((500, 900).into(), (56, 56).into());
        let started = Instant::now();
        let duration = Duration::from_millis(400);

        // Fold at launch: full rect, no warp, not complete.
        let start = compute_frame_transform(frame, icon, true, started, duration, started)
            .expect("in flight at launch");
        assert_eq!(start.rect, (10.0, 20.0, 200.0, 100.0));
        assert_eq!(start.warp_progress, 0.0);
        assert_eq!(start.dock, (528.0, 928.0));
        assert!(!start.complete);

        // Fold at the end: collapsed onto the dock point, complete.
        let end = compute_frame_transform(frame, icon, true, started, duration, at(started, 400))
            .expect("in flight at duration");
        assert_eq!(end.warp_progress, 1.0);
        assert_eq!(end.rect, (528.0, 928.0, 0.0, 0.0));
        assert!(end.complete);

        // Restore runs the same transform backwards.
        let restore_start =
            compute_frame_transform(frame, icon, false, started, duration, started)
                .expect("restoring at launch");
        assert_eq!(restore_start.warp_progress, 1.0);
        assert_eq!(restore_start.rect, (528.0, 928.0, 0.0, 0.0));
        let restore_end =
            compute_frame_transform(frame, icon, false, started, duration, at(started, 400))
                .expect("restoring at duration");
        assert_eq!(restore_end.warp_progress, 0.0);
        assert_eq!(restore_end.rect, (10.0, 20.0, 200.0, 100.0));
        assert!(restore_end.complete);

        // Mid-flight the rect has shrunk toward the dock by the warp amount.
        let mid = compute_frame_transform(frame, icon, true, started, duration, at(started, 200))
            .expect("mid flight");
        assert!(mid.warp_progress > 0.0 && mid.warp_progress < 1.0);
        assert!(mid.rect.2 < 200.0 && mid.rect.3 < 100.0, "rect shrank: {:?}", mid.rect);
        assert!(!mid.complete);

        // Past the hard timeout there is no transform: force-complete.
        assert!(compute_frame_transform(
            frame,
            icon,
            true,
            started,
            duration,
            at(started, 1_201)
        )
        .is_none());
    }
}
