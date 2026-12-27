//! Shader-based Genie minimize and restore.

use std::time::{Duration, Instant};

use anyhow::Context as _;
use glint::vulkan::{NativeBlur, NativeRenderer, VulkanTexture};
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

pub struct Animation {

    pub window: Window,

    pub frame: Rectangle<i32, Logical>,

    pub icon: Rectangle<i32, Logical>,

    pub fold: bool,

    started: Instant,

    duration: Duration,

    cached_snapshot: Option<(VulkanTexture, i32, i32, u64)>,

    cached_shadow: Option<(VulkanTexture, i32, i32, u64, u32, [u32; 3], i32)>,
}

fn hard_timeout(duration: Duration) -> Duration {
    duration.checked_mul(3).unwrap_or(Duration::MAX)
}

fn raw_progress_at(started: Instant, duration: Duration, now: Instant) -> f32 {
    if duration.is_zero() {
        return 1.0;
    }
    let elapsed = now.checked_duration_since(started).unwrap_or_default();
    (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
}

fn timed_out_at(started: Instant, duration: Duration, now: Instant) -> bool {
    let elapsed = now.checked_duration_since(started).unwrap_or_default();
    elapsed > hard_timeout(duration)
}

fn active_at(started: Instant, duration: Duration, now: Instant) -> bool {
    !timed_out_at(started, duration, now)
}

fn warp_progress_at(started: Instant, duration: Duration, fold: bool, now: Instant) -> f32 {
    let raw = raw_progress_at(started, duration, now);
    let eased = 0.5 - 0.5 * (std::f32::consts::PI * raw).cos();
    let warp = if fold { eased } else { 1.0 - eased };
    warp.clamp(0.0, 1.0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GenieFrameTransform {

    pub rect: RectF,

    pub warp_progress: f64,

    pub dock: (f64, f64),

    pub complete: bool,
}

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

    #[must_use]
    pub fn is_active(&self) -> bool {
        active_at(self.started, self.duration, Instant::now())
    }

    #[must_use]
    pub fn raw_progress(&self, now: Instant) -> f32 {
        raw_progress_at(self.started, self.duration, now)
    }

    #[must_use]
    pub fn progress(&self, now: Instant) -> f32 {
        warp_progress_at(self.started, self.duration, self.fold, now)
    }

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

fn target_for(state: &Kitwm, window: &Window) -> Option<Rectangle<i32, Logical>> {
    let (_, app_id) = crate::state::window_title(window);
    state
        .genie_targets
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(&app_id))
        .map(|(_, rect)| *rect)
}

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

fn finish_in_flight(state: &mut Kitwm) {
    let Some(animation) = state.genie.take() else {
        return;
    };
    finalize(state, animation);
}

pub fn minimize(state: &mut Kitwm, window: &Window) {
    finish_in_flight(state);
    state.pending_minimize = None;
    let client_info = state.views.first().and_then(|view| {
        view.clients
            .iter()
            .find(|client| &client.window == window)
            .map(|client| {
                (
                    client.minimized,
                    client.special.clone(),
                    client.tags,
                    view.client_visible_on(client, view.active_tags),
                    view.active_special.clone(),
                )
            })
    });
    if let Some((minimized, special, tags, visible, active_special)) = client_info {
        if minimized {
            return;
        }
        if let Some(name) = special {
            if active_special.as_deref() != Some(name.as_str()) {
                state.register_special(&name);
                if let Some(view) = state.views.first_mut() {
                    view.active_special = Some(name);
                }
                state.arrange_views();
            }
        } else if tags != 0 && (!visible || active_special.is_some()) {
            if active_special.is_some() {
                if let Some(view) = state.views.first_mut() {
                    view.active_special = None;
                }
                state.arrange_views();
            }
            if !visible {
                state.pending_minimize = Some(window.clone());
                state.switch_tag(tags.trailing_zeros());
                if state.workspace_transition.is_some() || state.pending_workspace_switch.is_some()
                {
                    state.mark_dirty();
                    return;
                }
                state.pending_minimize = None;
            }
        }
    }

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
        cached_snapshot: None,
        cached_shadow: None,
    });
}

pub fn restore(state: &mut Kitwm, window: &Window, icon: Option<Rectangle<i32, Logical>>) {
    finish_in_flight(state);
    state.pending_minimize = None;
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
        cached_snapshot: None,
        cached_shadow: None,
    });
}

fn backdrop_pullback_vertices(
    grid: &[[f32; 2]],
    segs: usize,
    bbox: Rectangle<i32, Logical>,
    destination: Rectangle<i32, Physical>,
    source_rect: Rectangle<i32, Physical>,
) -> Vec<glint::vulkan::MeshGpuVertex> {
    let stride = segs + 1;
    let bw = f64::from(bbox.size.w.max(1));
    let bh = f64::from(bbox.size.h.max(1));
    let src_w = f64::from(source_rect.size.w.max(1));
    let src_h = f64::from(source_rect.size.h.max(1));
    let vertex = |index: usize| -> glint::vulkan::MeshGpuVertex {
        let row = index / stride;
        let col = index % stride;
        let g = grid[index];
        let nx = (f64::from(g[0]) - f64::from(bbox.loc.x)) / bw;
        let ny = (f64::from(g[1]) - f64::from(bbox.loc.y)) / bh;
        let sx = f64::from(destination.loc.x) + nx * f64::from(destination.size.w);
        let sy = f64::from(destination.loc.y) + ny * f64::from(destination.size.h);
        let u = ((sx - f64::from(source_rect.loc.x)) / src_w) as f32;
        let v = ((sy - f64::from(source_rect.loc.y)) / src_h) as f32;
        glint::vulkan::MeshGpuVertex {
            position: [col as f32 / segs as f32, row as f32 / segs as f32],
            uv: [u, v],
        }
    };
    let mut vertices = Vec::with_capacity(segs * segs * 6);
    for row in 0..segs {
        for col in 0..segs {
            let a = row * stride + col;
            let b = a + 1;
            let c = a + stride;
            let d = c + 1;
            vertices.extend([vertex(a), vertex(b), vertex(c), vertex(b), vertex(d), vertex(c)]);
        }
    }
    vertices
}

fn capture_window(
    renderer: &mut NativeRenderer,
    target: &VulkanTexture,
    state: &Kitwm,
    animation: &Animation,
    scale: f64,
    live_backdrop: Option<(&VulkanTexture, &[glint::vulkan::MeshGpuVertex])>,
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

    let gpu_border = state
        .views
        .iter()
        .flat_map(|view| view.clients.iter())
        .find(|client| client.window == animation.window)
        .and_then(|client| {
            let focused = state.focused.as_ref() == Some(&animation.window);

            let spec = crate::decor::gpu_border_spec_rect(
                &state.settings,
                client,
                focused,
                bar_data.is_some(),
            )?;
            let (outer, content) = client_facts.as_ref().and_then(|(_, frame, _, _)| *frame)?;
            let dst_logical = if spec.include_titlebar {
                Rectangle::new((0, 0).into(), outer.size)
            } else {
                Rectangle::new(
                    (content.loc.x - outer.loc.x, content.loc.y - outer.loc.y).into(),
                    content.size,
                )
            };
            let dst = Rectangle::<i32, Physical>::new(
                (phys(dst_logical.loc.x), phys(dst_logical.loc.y)).into(),
                (phys(dst_logical.size.w), phys(dst_logical.size.h)).into(),
            );
            Some((spec, dst))
        });

    let mut framebuffer = renderer
        .bind(&mut texture)
        .context("binding the genie snapshot")?;
    let deadline = Instant::now() + Duration::from_millis(100);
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
    if let Some((backdrop_tex, pullback_vertices)) = live_backdrop {
        frame.set_corner_radii([0.0; 4]);
        frame
            .draw_mesh_texture(
                backdrop_tex,
                Rectangle::<i32, Physical>::from_size((render_size.w, render_size.h).into()),
                &[full],
                pullback_vertices.to_vec(),
                [1.0, 1.0],
                1.0,
            )
            .context("drawing the live genie backdrop")?;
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
    let content_rect = client_facts
        .as_ref()
        .and_then(|(_, frame, _, _)| *frame)
        .map_or(frame_rect, |(_, content)| content);
    let buffer_geo = crate::state::toplevel_geometry(&animation.window);
    let buf_phys_w = phys(buffer_geo.size.w).max(1);
    let buf_phys_h = phys(buffer_geo.size.h).max(1);
    let content_phys_w = phys(content_rect.size.w).max(1);
    let content_phys_h = phys(content_rect.size.h).max(1);
    let scale_x = if (buf_phys_w - content_phys_w).abs() > 2 {
        content_phys_w as f64 / buf_phys_w as f64
    } else {
        1.0
    };
    let scale_y = if (buf_phys_h - content_phys_h).abs() > 2 {
        content_phys_h as f64 / buf_phys_h as f64
    } else {
        1.0
    };
    let origin_x = phys(off_x);
    let origin_y = phys(off_y);

    frame.set_content_alpha(1.0);
    for element in elements.iter().rev() {
        let mut geometry = element.geometry(scale);
        if (scale_x - 1.0).abs() > 0.001 || (scale_y - 1.0).abs() > 0.001 {
            let rel_x = f64::from(geometry.loc.x - origin_x);
            let rel_y = f64::from(geometry.loc.y - origin_y);
            geometry.loc.x = origin_x + (rel_x * scale_x).round() as i32;
            geometry.loc.y = origin_y + (rel_y * scale_y).round() as i32;
            geometry.size.w = (f64::from(geometry.size.w) * scale_x).round().max(1.0) as i32;
            geometry.size.h = (f64::from(geometry.size.h) * scale_y).round().max(1.0) as i32;
        }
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
    if let Some((spec, dst)) = &gpu_border {
        if let Err(err) = crate::scene::draw_gpu_border(&mut frame, spec, *dst, scale.x, live_alpha)
        {
            tracing::warn!("genie bake gpu border draw failed; skipping border: {err:#}");
        }
    } else if let Some(element) = &border_elem {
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
            state.settings.titlebar_effective_radii().0 as i32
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
    let deadline = Instant::now() + Duration::from_millis(100);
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

fn wait_frame(
    _renderer: &mut NativeRenderer,
    _sync: &smithay::backend::renderer::sync::SyncPoint,
) {
}

pub const SHADOW_BLUR_FRAGMENT: &str = r#"
precision mediump float;
uniform sampler2D clarion_tex;
uniform vec2 tap_step;
uniform vec4 shadow_color;
uniform float alpha;
uniform float finalize;
void main() {
    vec2 uv = clarion_v_coords;
    float sum = 0.0;
    float total = 0.0;
    for (int i = -16; i <= 16; i++) {
        float t = float(i) * 0.25;
        float w = exp(-0.5 * t * t);
        sum += texture2D(clarion_tex, uv + tap_step * float(i)).a * w;
        total += w;
    }
    float coverage = sum / total;
    if (finalize > 0.5) {
        vec3 lit = shadow_color.rgb * (coverage * alpha);
        gl_FragColor = vec4(lit, coverage * alpha);
    } else {
        gl_FragColor = vec4(0.0, 0.0, 0.0, coverage);
    }
}
"#;

#[allow(clippy::too_many_arguments)]
fn gaussian_shadow_pass(
    renderer: &mut NativeRenderer,
    program: &std::sync::Arc<glint::vulkan::Program>,
    source: &VulkanTexture,
    format: Fourcc,
    width: i32,
    height: i32,
    sigma: f32,
    finalize: bool,
    color: [f32; 3],
    alpha: f32,
) -> Option<VulkanTexture> {
    use smithay::backend::renderer::Frame as _;
    let buffer_size: Size<i32, Buffer> = Size::from((width.max(1), height.max(1)));
    let mut output = renderer.create_buffer(format, buffer_size).ok()?;
    let render_size: Size<i32, Physical> = Size::from((width.max(1), height.max(1)));
    {
        let mut fb = renderer.bind(&mut output).ok()?;
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut frame = loop {
            match renderer.render(&mut fb, render_size, Transform::Normal) {
                Ok(frame) => break frame,
                Err(err) if err.is_busy() && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(_) => return None,
            }
        };
        let full = [Rectangle::from_size(render_size)];
        frame.clear([0.0, 0.0, 0.0, 0.0].into(), &full).ok()?;
        let step = if finalize {
            [0.0, sigma / (4.0 * render_size.h.max(1) as f32)]
        } else {
            [sigma / (4.0 * render_size.w.max(1) as f32), 0.0]
        };
        let mut textures = std::collections::HashMap::new();
        textures.insert("clarion_tex".to_owned(), source.clone());
        let uniforms = [
            Uniform::new("tap_step", UniformValue::_2f(step[0], step[1])),
            Uniform::new(
                "shadow_color",
                UniformValue::_4f(color[0], color[1], color[2], 1.0),
            ),
            Uniform::new("alpha", UniformValue::_1f(alpha)),
            Uniform::new(
                "finalize",
                UniformValue::_1f(if finalize { 1.0 } else { 0.0 }),
            ),
        ];
        frame
            .draw_animation_shader(
                program,
                &textures,
                &uniforms,
                Rectangle::<f64, Buffer>::new((0.0, 0.0).into(), (1.0, 1.0).into()),
                Rectangle::<i32, Physical>::from_size(render_size),
                &full,
            )
            .ok()?;
        let _ = frame.finish().ok()?;
    }
    Some(output)
}

fn build_cached_shadow(
    renderer: &mut NativeRenderer,
    format: Fourcc,
    scale: f64,
    spec: &crate::decor::GpuShadowSpec,
    snapshot: &VulkanTexture,
) -> Option<(VulkanTexture, i32)> {
    use smithay::backend::renderer::Frame as _;
    let sigma = (f64::from(spec.blur).max(0.0) * scale) as f32;
    let pad = (4.0 * sigma).ceil() as i32 + 2;
    let full_w = (snapshot.width as i32 + pad * 2).max(1);
    let full_h = (snapshot.height as i32 + pad * 2).max(1);
    let program = if renderer.animation_program_ready(
        glint::vulkan::ProgramType::Resize,
        SHADOW_BLUR_FRAGMENT,
    ) {
        renderer
            .animation_program(glint::vulkan::ProgramType::Resize, SHADOW_BLUR_FRAGMENT)
            .ok()?
    } else {
        let _ = renderer.animation_program(
            glint::vulkan::ProgramType::Resize,
            SHADOW_BLUR_FRAGMENT,
        );
        return None;
    };

    let canvas_size: Size<i32, Buffer> = Size::from((full_w, full_h));
    let mut padded = renderer.create_buffer(format, canvas_size).ok()?;
    {
        let render_size: Size<i32, Physical> = Size::from((full_w, full_h));
        let mut fb = renderer.bind(&mut padded).ok()?;
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut frame = loop {
            match renderer.render(&mut fb, render_size, Transform::Normal) {
                Ok(frame) => break frame,
                Err(err) if err.is_busy() && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(_) => return None,
            }
        };
        let full = [Rectangle::from_size(render_size)];
        frame.clear([0.0, 0.0, 0.0, 0.0].into(), &full).ok()?;
        let dst = Rectangle::<i32, Physical>::new(
            (pad, pad).into(),
            (snapshot.width as i32, snapshot.height as i32).into(),
        );
        let vertices = [
            glint::vulkan::MeshGpuVertex { position: [0.0, 0.0], uv: [0.0, 0.0] },
            glint::vulkan::MeshGpuVertex { position: [1.0, 0.0], uv: [1.0, 0.0] },
            glint::vulkan::MeshGpuVertex { position: [0.0, 1.0], uv: [0.0, 1.0] },
            glint::vulkan::MeshGpuVertex { position: [1.0, 0.0], uv: [1.0, 0.0] },
            glint::vulkan::MeshGpuVertex { position: [1.0, 1.0], uv: [1.0, 1.0] },
            glint::vulkan::MeshGpuVertex { position: [0.0, 1.0], uv: [0.0, 1.0] },
        ]
        .to_vec();
        frame
            .draw_mesh_texture(snapshot, dst, &[dst], vertices, [1.0, 1.0], 1.0)
            .ok()?;
        let _ = frame.finish().ok()?;
    }

    let horizontal = gaussian_shadow_pass(
        renderer, &program, &padded, format, full_w, full_h, sigma, false, spec.color, 1.0,
    );
    renderer.recycle_offscreen(padded);
    let horizontal = horizontal?;
    let blurred = gaussian_shadow_pass(
        renderer, &program, &horizontal, format, full_w, full_h, sigma, true, spec.color, 1.0,
    );
    renderer.recycle_offscreen(horizontal);
    Some((blurred?, pad))
}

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

    let now = Instant::now();
    let Some(transform) = animation.frame_transform(now) else {

        tracing::warn!("genie animation timed out; force-completing");
        finalize(state, animation);
        return Ok(());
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

    const SEGS: usize = 32;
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
    let vertex = |index: usize| -> glint::vulkan::MeshGpuVertex {
        let row = index / (SEGS + 1);
        let col = index % (SEGS + 1);
        let g = grid[index];
        glint::vulkan::MeshGpuVertex {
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
    let scale_bits = scale.to_bits();
    let tex_w = (frame_rect.size.w as f64 * scale).round() as i32;
    let tex_h = (frame_rect.size.h as f64 * scale).round() as i32;
    let reuse_cached = live_alpha >= 0.999
        && animation
            .cached_snapshot
            .as_ref()
            .is_some_and(|(_, cw, ch, cs)| *cw == tex_w && *ch == tex_h && *cs == scale_bits);

    let snapshot = if reuse_cached {
        animation.cached_snapshot.as_ref().unwrap().0.clone()
    } else {
        let live_backdrop = if live_alpha < 0.999 && state.settings.effects.blur_enabled {
            let game = state
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .find(|client| client.window == animation.window)
                .is_some_and(|client| client.game_mode_active());
            if game {
                None
            } else {
                let target_rect = Rectangle::<i32, Physical>::from_size(
                    (target.width as i32, target.height as i32).into(),
                );
                destination.intersection(target_rect).and_then(|rect| {
                    let blurred = crate::scene::live_blur_region(
                        renderer,
                        target,
                        rect,
                        blur,
                        &state.settings,
                    )?;
                    let vertices =
                        backdrop_pullback_vertices(&grid, SEGS, bbox, destination, rect);
                    Some((blurred, vertices))
                })
            }
        } else {
            None
        };
        let captured = match capture_window(
            renderer,
            target,
            state,
            &animation,
            scale,
            live_backdrop
                .as_ref()
                .map(|(texture, vertices)| (texture, vertices.as_slice())),
        ) {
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
        if live_alpha >= 0.999 {
            animation.cached_snapshot = Some((captured.clone(), tex_w, tex_h, scale_bits));
        }
        captured
    };
    let alpha = crate::genie_warp::tail_alpha(
        f64::from(transform.warp_progress),
        f64::from(params.tail_fade),
    ) as f32;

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
        .map_or(0.0, |spec| spec.opacity * alpha * live_alpha);
    let cached_shadow = genie_spec.as_ref().and_then(|spec| {
        let blur_bits = spec.blur.to_bits();
        let color_bits = [
            spec.color[0].to_bits(),
            spec.color[1].to_bits(),
            spec.color[2].to_bits(),
        ];
        let snap_w = snapshot.width as i32;
        let snap_h = snapshot.height as i32;
        let reuse = animation.cached_shadow.as_ref().is_some_and(
            |(_, cw, ch, cs, cb, cc, _)| {
                *cw == snap_w
                    && *ch == snap_h
                    && *cs == scale_bits
                    && *cb == blur_bits
                    && *cc == color_bits
            },
        );
        if reuse {
            let entry = animation.cached_shadow.as_ref().unwrap();
            Some((entry.0.clone(), entry.6, spec.offset_x, spec.offset_y))
        } else {
            let format = smithay::backend::renderer::Texture::format(target)
                .unwrap_or(Fourcc::Abgr8888);
            let (tex, pad_px) = build_cached_shadow(renderer, format, scale, spec, &snapshot)?;
            animation.cached_shadow = Some((
                tex.clone(),
                snap_w,
                snap_h,
                scale_bits,
                blur_bits,
                color_bits,
                pad_px,
            ));
            Some((tex, pad_px, spec.offset_x, spec.offset_y))
        }
    });
    let shadow_mesh = cached_shadow.map(|(tex, pad_px, ox, oy)| {
        let pad_log = (f64::from(pad_px) / scale).round() as i32;
        let s_rect = crate::rules::layout_semantics::IRect::new(
            frame_rect.loc.x - pad_log + ox.round() as i32,
            frame_rect.loc.y - pad_log + oy.round() as i32,
            frame_rect.size.w + pad_log * 2,
            frame_rect.size.h + pad_log * 2,
        );
        let s_grid = crate::genie_warp::warp_grid_shader(
            s_rect,
            crate::rules::layout_semantics::IRect::new(
                icon.loc.x,
                icon.loc.y,
                icon.size.w,
                icon.size.h,
            ),
            f64::from(transform.warp_progress),
            SEGS,
            &shader_params,
        );
        let (mut sx0, mut sy0, mut sx1, mut sy1) = (
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        );
        for v in &s_grid {
            sx0 = sx0.min(f64::from(v[0]));
            sy0 = sy0.min(f64::from(v[1]));
            sx1 = sx1.max(f64::from(v[0]));
            sy1 = sy1.max(f64::from(v[1]));
        }
        let s_bbox = Rectangle::new(
            (sx0.floor() as i32, sy0.floor() as i32).into(),
            (
                ((sx1.ceil() - sx0.floor()) as i32).max(1),
                ((sy1.ceil() - sy0.floor()) as i32).max(1),
            )
                .into(),
        );
        let s_loc: Point<i32, Physical> = s_bbox.loc.to_physical_precise_round(scale);
        let s_end: Point<i32, Physical> =
            (s_bbox.loc + s_bbox.size).to_physical_precise_round(scale);
        let s_dest = Rectangle::<i32, Physical>::new(
            s_loc,
            Size::from(((s_end.x - s_loc.x).max(1), (s_end.y - s_loc.y).max(1))),
        );
        let sw = f64::from(s_bbox.size.w.max(1));
        let sh = f64::from(s_bbox.size.h.max(1));
        let s_vertex = |index: usize| -> glint::vulkan::MeshGpuVertex {
            let row = index / (SEGS + 1);
            let col = index % (SEGS + 1);
            let g = s_grid[index];
            glint::vulkan::MeshGpuVertex {
                position: [
                    ((f64::from(g[0]) - f64::from(s_bbox.loc.x)) / sw) as f32,
                    ((f64::from(g[1]) - f64::from(s_bbox.loc.y)) / sh) as f32,
                ],
                uv: [col as f32 / SEGS as f32, row as f32 / SEGS as f32],
            }
        };
        let mut s_verts = Vec::with_capacity(SEGS * SEGS * 6);
        for row in 0..SEGS {
            for col in 0..SEGS {
                let a = row * (SEGS + 1) + col;
                let b = a + 1;
                let c = a + SEGS + 1;
                let d = c + 1;
                s_verts.extend([
                    s_vertex(a),
                    s_vertex(b),
                    s_vertex(c),
                    s_vertex(b),
                    s_vertex(d),
                    s_vertex(c),
                ]);
            }
        }
        (tex, s_dest, s_verts)
    });
    let draw = (|| -> anyhow::Result<()> {
        let mut framebuffer = renderer.bind(target).context("binding the genie target")?;
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut frame = loop {
            match renderer.render(&mut framebuffer, size, Transform::Normal) {
                Ok(frame) => break frame,
                Err(err) if err.is_busy() && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(err) => return Err(err).context("starting the genie frame"),
            }
        };

        if let Some((shadow_tex, s_dest, s_verts)) = shadow_mesh {
            frame
                .draw_mesh_texture(
                    &shadow_tex,
                    s_dest,
                    &[Rectangle::from_size(s_dest.size)],
                    s_verts,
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

fn notify_done(state: &Kitwm, window: &Window, restore: bool) {
    let Some(client) = state
        .views
        .iter()
        .flat_map(|view| view.clients.iter())
        .find(|client| &client.window == window)
    else {
        return;
    };
    let (_, app_id) = crate::state::window_title(window);
    if let Some(atomical) = state.atomical.as_ref() {
        if let Ok(mut writer) = atomical.lock() {
            writer.push_genie_done(client.id, restore, &app_id);
        }
    }
    if let Some(server) = state.ipc.as_ref() {
        let event = serde_json::json!({
            "event": "done",
            "id": client.id,
            "appid": app_id,
            "restore": restore,
        });
        server.events().publish(event.to_string());
    }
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

        assert_eq!(
            raw_progress_at(at(started, 100), duration, started),
            0.0
        );

        assert_eq!(raw_progress_at(started, Duration::ZERO, started), 1.0);
    }

    #[test]
    fn warp_progress_flies_the_original_cosine() {
        let started = Instant::now();
        let duration = Duration::from_millis(400);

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

        let mid = at(started, 200);
        let warp = warp_progress_at(started, duration, true, mid);
        assert!((warp - 0.5).abs() < 1e-6, "warp {warp} != cosine 0.5");

        let restore = warp_progress_at(started, duration, false, mid);
        assert!((restore - (1.0 - warp)).abs() < 1e-6);
    }

    #[test]
    fn warp_progress_is_pure_in_now() {

        let started = Instant::now();
        let duration = Duration::from_millis(400);
        let now = at(started, 150);
        let first = warp_progress_at(started, duration, true, now);
        let _ = warp_progress_at(started, duration, true, at(started, 50));
        let _ = warp_progress_at(started, duration, true, at(started, 300));
        assert_eq!(first, warp_progress_at(started, duration, true, now));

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

        assert!(active_at(started, duration, started));
        assert!(active_at(started, duration, at(started, 100)));
        assert!(active_at(started, duration, at(started, 299)));
        assert!(active_at(started, duration, at(started, 300)));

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

        let start = compute_frame_transform(frame, icon, true, started, duration, started)
            .expect("in flight at launch");
        assert_eq!(start.rect, (10.0, 20.0, 200.0, 100.0));
        assert_eq!(start.warp_progress, 0.0);
        assert_eq!(start.dock, (528.0, 928.0));
        assert!(!start.complete);

        let end = compute_frame_transform(frame, icon, true, started, duration, at(started, 400))
            .expect("in flight at duration");
        assert_eq!(end.warp_progress, 1.0);
        assert_eq!(end.rect, (528.0, 928.0, 0.0, 0.0));
        assert!(end.complete);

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

        let mid = compute_frame_transform(frame, icon, true, started, duration, at(started, 200))
            .expect("mid flight");
        assert!(mid.warp_progress > 0.0 && mid.warp_progress < 1.0);
        assert!(mid.rect.2 < 200.0 && mid.rect.3 < 100.0, "rect shrank: {:?}", mid.rect);
        assert!(!mid.complete);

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
