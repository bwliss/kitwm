//! Vulkan rendering for the nested SDL3 host window.

use anyhow::{Context as _, anyhow, bail};
use glint::vulkan::{
    ColorDescription, NativeBlur, NativeRenderer, PresentResult, VulkanContext,
    VulkanRenderer, VulkanSurfaceHandle, VulkanWsi,
};
use smithay::{
    backend::{
        renderer::{Bind, Frame, Offscreen as _, Renderer, Texture},
    },
    output::Output,
    reexports::calloop::LoopHandle,
    utils::{Physical, Rectangle, Size, Transform},
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

use crate::{Kitwm, native_window::HostWindow};

pub struct VulkanNested {
    renderer: NativeRenderer,
    wsi: VulkanWsi,
    _context: std::sync::Arc<VulkanContext>,
    target: Option<glint::vulkan::VulkanTexture>,
    blur: NativeBlur,

    awaiting_present: bool,
    last_present_at: Option<std::time::Instant>,

    clean_target: Option<glint::vulkan::VulkanTexture>,
    scene_revision: Option<SceneRevision>,

    awaiting_cursor_only: bool,

    capture_dir: Option<std::path::PathBuf>,
    capture_trigger: Option<std::path::PathBuf>,
    capture_every: u64,
    capture_limit: u64,
    capture_index: u64,
    frame_number: u64,
}

type SurfaceRevision = (
    smithay::reexports::wayland_server::backend::ObjectId,
    u8,
    Option<smithay::reexports::wayland_server::backend::ObjectId>,
    Option<smithay::utils::Point<i32, smithay::utils::Logical>>,
    i32,
    String,
    Vec<(u8, i32, i32, i32, i32)>,
);

#[derive(PartialEq)]
struct SceneRevision {
    surfaces: Vec<SurfaceRevision>,
    windows: Vec<(
        u64,
        Option<Rectangle<i32, smithay::utils::Logical>>,
        Option<Rectangle<i32, smithay::utils::Logical>>,
    )>,
    layers: Vec<(
        smithay::reexports::wayland_server::backend::ObjectId,
        Option<Rectangle<i32, smithay::utils::Logical>>,
    )>,
    focused: Option<smithay::reexports::wayland_server::backend::ObjectId>,
    hovered: Option<smithay::reexports::wayland_server::backend::ObjectId>,
    titlebar_hovers: Vec<Option<usize>>,
    dmabuf_pending: usize,
    dmabuf_global: bool,
}

fn scene_revision(state: &Kitwm) -> (SceneRevision, usize) {
    use smithay::reexports::wayland_server::Resource as _;

    let mut roots: Vec<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> =
        Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push_root = |surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
                         roots: &mut Vec<
        smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    >| {
        if seen.insert(surface.id()) {
            roots.push(surface);
        }
    };
    for window in state.space.elements() {
        if let Some(surface) = crate::state::window_root_surface(window) {
            push_root(surface, &mut roots);
        }
    }
    for output in state.space.outputs() {
        let map = smithay::desktop::layer_map_for_output(output);
        for layer in map.layers() {
            push_root(layer.wl_surface().clone(), &mut roots);
        }
    }
    for popup in &state.im_popups {
        push_root(popup.wl_surface().clone(), &mut roots);
    }

    let mut popup_roots: Vec<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> =
        Vec::new();
    for root in &roots {
        for (popup, _) in smithay::desktop::PopupManager::popups_for_surface(root) {
            popup_roots.push(popup.wl_surface().clone());
        }
    }
    for surface in popup_roots {
        push_root(surface, &mut roots);
    }

    let mut surfaces: Vec<SurfaceRevision> = Vec::new();
    let mut callbacks_pending = 0usize;
    for root in &roots {
        smithay::wayland::compositor::with_surface_tree_downward(
            root,
            (),
            |_, _, &()| smithay::wayland::compositor::TraversalAction::DoChildren(()),
            |surface, data, &()| {
                let mut cached = data
                    .cached_state
                    .get::<smithay::wayland::compositor::SurfaceAttributes>();
                let attrs = cached.current();
                let (kind, buffer) = match &attrs.buffer {
                    None => (0u8, None),
                    Some(smithay::wayland::compositor::BufferAssignment::NewBuffer(buffer)) => {
                        (1u8, Some(buffer.id()))
                    }
                    Some(smithay::wayland::compositor::BufferAssignment::Removed) => (2u8, None),
                };
                callbacks_pending += attrs.frame_callbacks.len();
                let damage = attrs
                    .damage
                    .iter()
                    .map(|damage| match damage {
                        smithay::wayland::compositor::Damage::Surface(rect) => {
                            (0u8, rect.loc.x, rect.loc.y, rect.size.w, rect.size.h)
                        }
                        smithay::wayland::compositor::Damage::Buffer(rect) => {
                            (1u8, rect.loc.x, rect.loc.y, rect.size.w, rect.size.h)
                        }
                    })
                    .collect();
                surfaces.push((
                    surface.id(),
                    kind,
                    buffer,
                    attrs.buffer_delta,
                    attrs.buffer_scale,
                    format!("{:?}", attrs.buffer_transform),
                    damage,
                ));
            },
            |_, _, &()| true,
        );
    }

    let layers = state
        .space
        .outputs()
        .flat_map(|output| {
            let map = smithay::desktop::layer_map_for_output(output);
            map.layers()
                .map(|layer| (layer.wl_surface().id(), map.layer_geometry(layer)))
                .collect::<Vec<_>>()
        })
        .collect();

    (
        SceneRevision {
            surfaces,
        windows: state
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .map(|client| {
                (
                    client.id,
                    client.frame.as_ref().map(|frame| frame.outer()),
                    client.frame.as_ref().map(|frame| frame.content),
                )
            })
            .collect(),
        layers,
        focused: state
            .focused
            .as_ref()
            .and_then(crate::state::window_root_surface)
            .map(|surface| surface.id()),
        hovered: state
            .hovered_window
            .as_ref()
            .and_then(crate::state::window_root_surface)
            .map(|surface| surface.id()),
        titlebar_hovers: state
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .map(|client| client.titlebar.hover)
            .collect(),
            dmabuf_pending: state.pending_dmabuf_imports.len(),
            dmabuf_global: state.dmabuf_global_created,
        },
        callbacks_pending,
    )
}

fn cursor_path_blocked(state: &Kitwm) -> bool {
    if state
        .geometry_settle_until
        .is_some_and(|deadline| deadline > std::time::Instant::now())
        || state.backdrop_retry_at.is_some()
        || !state.pending_captures.is_empty()
        || !state.pending_wlr_captures.is_empty()
        || !state.pending_exports.is_empty()
        || !state.pending_window_exports.is_empty()
        || state.overview.is_some()
        || state.switcher.is_some()
        || state.pending_maximize.is_some()
        || state.pending_workspace_switch.is_some()
        || state.pending_minimize.is_some()
        || state.workspace_transition.is_some()
        || state.genie.as_ref().is_some_and(|genie| genie.is_active())
    {
        return true;
    }
    let open_ms = state.settings.effects.open_ms;
    state
        .views
        .iter()
        .flat_map(|view| view.clients.iter())
        .any(|client| {
            client.fs_bar.is_some()
                || client.titlebar.hover_animating()
                || client.maximize_anim.is_some()
                || client.closing_since.is_some()
                || crate::state::dim_progress(
                    client,
                    &state.settings,
                    std::time::Instant::now(),
                ) != client.dim_to
                || (open_ms > 0
                    && !client.noanimation
                    && !client.game_mode_active()
                    && client
                        .opened_at
                        .is_some_and(|t| t.elapsed().as_millis() < u128::from(open_ms)))
        })
}

impl VulkanNested {

    pub fn new(
        window: &HostWindow,
        size: Size<i32, Physical>,
        event_loop: &LoopHandle<'_, Kitwm>,
    ) -> anyhow::Result<Self> {
        let handle = surface_handle(window)?;
        let context = VulkanContext::init_for_surface(handle)
            .map_err(|err| anyhow!("Vulkan surface initialization failed: {err}"))?;
        if !context.is_hardware {
            bail!("Vulkan selected a software renderer; refusing it");
        }
        let mut renderer = VulkanRenderer::new();
        renderer
            .init_with_context(context.clone())
            .map_err(|err| anyhow!("Vulkan renderer initialization failed: {err}"))?;
        let mut renderer = NativeRenderer::new(renderer)
            .map_err(|err| anyhow!("Vulkan adapter initialization failed: {err}"))?;
        renderer.set_completion_export_required(false);
        renderer
            .install_completion_wakeup(event_loop)
            .map_err(|err| anyhow!("Vulkan completion wakeup failed: {err}"))?;
        renderer
            .prepare_output_format(smithay::backend::allocator::Fourcc::Argb8888)
            .map_err(|err| anyhow!("Vulkan output format preparation failed: {err}"))?;
        let _ = renderer.animation_program(
            glint::vulkan::ProgramType::Open,
            crate::scene::LAYER_MASK_FRAGMENT,
        );
        let _ = renderer.animation_program(
            glint::vulkan::ProgramType::Close,
            crate::scene::POPUP_MASK_FRAGMENT,
        );
        let _ = renderer.animation_program(
            glint::vulkan::ProgramType::Resize,
            crate::genie::SHADOW_BLUR_FRAGMENT,
        );
        let wsi = VulkanWsi::new(
            context.clone(),
            handle,
            size.w.max(1) as u32,
            size.h.max(1) as u32,
        )?;
        Ok(Self {
            renderer,
            wsi,
            _context: context,
            target: None,
            blur: NativeBlur::default(),
            awaiting_present: false,
            last_present_at: None,
            clean_target: None,
            scene_revision: None,
            awaiting_cursor_only: false,
            capture_dir: std::env::var_os("KIT_CAPTURE_DIR").map(std::path::PathBuf::from),
            capture_trigger: std::env::var_os("KIT_CAPTURE_TRIGGER")
                .map(std::path::PathBuf::from),
            capture_every: std::env::var("KIT_CAPTURE_EVERY")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(1)
                .max(1),
            capture_limit: std::env::var("KIT_CAPTURE_LIMIT")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(240),
            capture_index: 0,
            frame_number: 0,
        })
    }

    pub fn vulkan_context(&self) -> Option<&std::sync::Arc<glint::vulkan::VulkanContext>> {
        self.renderer.vulkan().ctx.as_ref()
    }

    pub fn ensure_dmabuf_global(&mut self, state: &mut Kitwm) {
        state.ensure_dmabuf_global(&mut self.renderer);
    }

    pub fn resize(&mut self, size: Size<i32, Physical>) -> anyhow::Result<()> {
        self.wsi
            .resize(size.w.max(1) as u32, size.h.max(1) as u32)
            .context("resizing the Vulkan swapchain")?;
        self.target = None;
        self.clean_target = None;
        self.scene_revision = None;
        self.awaiting_present = false;
        Ok(())
    }

    fn pace_log(&mut self, state: &mut Kitwm) {
        let now = std::time::Instant::now();
        let delta_ms = self.last_present_at.map(|t| t.elapsed().as_millis());
        self.last_present_at = Some(now);
        state.last_present_at = now;
        if Kitwm::zdebug() {
            tracing::debug!(delta_ms = ?delta_ms, "present pace");
        }
    }

    fn maybe_capture_presented_frame(&mut self) {
        use smithay::backend::renderer::ExportMem as _;
        let Some(dir) = self.capture_dir.clone() else {
            return;
        };
        let active = self.capture_trigger.as_ref().is_none_or(|t| t.exists());
        if active
            && self.capture_index < self.capture_limit
            && self.frame_number % self.capture_every == 0
        {
            if let Some(target) = self.target.as_ref() {
                let (width, height) = (target.width, target.height);
                let region = smithay::utils::Rectangle::from_size(
                    (width as i32, height as i32).into(),
                );
                match self.renderer.copy_texture(
                    target,
                    region,
                    smithay::backend::allocator::Fourcc::Argb8888,
                ) {
                    Ok(mapping) => match self.renderer.map_texture(&mapping) {
                        Ok(pixels) => {
                            let path = dir.join(format!("frame-{:05}.ppm", self.capture_index));
                            if let Err(err) = write_capture_ppm(&path, pixels, width, height) {
                                tracing::warn!(?err, "frame capture failed");
                            } else {
                                self.capture_index += 1;
                            }
                        }
                        Err(err) => tracing::warn!(?err, "frame capture map failed"),
                    },
                    Err(err) => tracing::warn!(?err, "frame capture copy failed"),
                }
            }
        }
        self.frame_number += 1;
    }

    fn present_cursor_only(
        &mut self,
        window: &HostWindow,
        state: &mut Kitwm,
        output: &Output,
    ) -> anyhow::Result<bool> {
        let scale = output.current_scale().fractional_scale();
        let mut clean = self.clean_target.clone().expect("cursor path checked");
        crate::scene::capture_target_region(
            &mut self.renderer,
            &mut clean,
            self.target.as_ref().expect("cursor path checked"),
            (0, 0).into(),
        )?;
        let target = self.target.as_mut().expect("cursor path checked");
        crate::cursor::draw_cursor(&mut self.renderer, target, state, scale)?;
        let presented = self
            .wsi
            .present(self.target.as_ref().unwrap())
            .context("presenting the cursor-only frame")?;
        if Kitwm::zdebug() {
            tracing::debug!(?presented, "cursor-only present");
        }
        match presented {
            PresentResult::Presented => {
                self.awaiting_present = false;
                self.awaiting_cursor_only = false;
                self.pace_log(state);
                state.needs_redraw = false;
            }
            PresentResult::Pending => {

                self.awaiting_present = true;
                self.awaiting_cursor_only = true;
            }
            PresentResult::Recreate => {
                self.awaiting_present = true;
                self.awaiting_cursor_only = true;
                let size = window.surface_size();
                match self.wsi.resize(size.w.max(1) as u32, size.h.max(1) as u32) {
                    Ok(true) => tracing::debug!("recreated Vulkan swapchain after cursor present"),
                    Ok(false) => (),
                    Err(err) => tracing::warn!(?err, "Vulkan swapchain recreation failed"),
                }
            }
        }
        Ok(false)
    }

    /// Makes sure the frame target matches the window, which a resize drops.
    fn ensure_target(
        &mut self,
    ) -> anyhow::Result<(smithay::backend::allocator::Fourcc, Size<i32, smithay::utils::Buffer>)> {
        let format = self
            .wsi
            .format()
            .context("host Vulkan swapchain has no supported format")?;
        let extent = self
            .wsi
            .extent()
            .context("host Vulkan swapchain has no extent")?;
        let buffer_size: Size<i32, smithay::utils::Buffer> =
            (extent.width as i32, extent.height as i32).into();
        let needs_target = self.target.as_ref().is_none_or(|target| {
            target.width as i32 != buffer_size.w
                || target.height as i32 != buffer_size.h
                || target.format() != Some(format)
        });
        if needs_target {
            self.renderer.prepare_output_format(format)?;
            self.target = Some(
                self.renderer
                    .create_exact_frame_target(format, buffer_size)?,
            );
            self.clean_target = None;
            self.scene_revision = None;
        }
        Ok((format, buffer_size))
    }

    pub fn render(
        &mut self,
        window: &HostWindow,
        state: &mut Kitwm,
        _output: &Output,
        _damage_tracker: &mut smithay::backend::renderer::damage::OutputDamageTracker,
    ) -> anyhow::Result<bool> {
        state.flush_window_sizes(false);
        state.poll_lock();
        state.prune_dead_windows();
        let scale = _output.current_scale().fractional_scale();
        if state.session_locked {

            self.clean_target = None;
            self.scene_revision = None;
            self.ensure_target()?;
            crate::lock_screen::draw(
                &mut self.renderer,
                self.target.as_mut().unwrap(),
                state,
                scale,
            )?;
            crate::cursor::draw_cursor(
                &mut self.renderer,
                self.target.as_mut().unwrap(),
                state,
                scale,
            )?;
            let presented = self
                .wsi
                .present(self.target.as_ref().unwrap())
                .context("presenting the lock screen")?;
            let callbacks_due = matches!(presented, PresentResult::Presented);
            match presented {
                PresentResult::Presented => {
                    self.maybe_capture_presented_frame();
                    self.awaiting_present = false;
                    self.pace_log(state);
                    state.confirm_lock();

                    state.needs_redraw = false;
                }

                PresentResult::Pending => {
                    if Kitwm::zdebug() {
                        tracing::debug!("lock present pending");
                    }
                }
                PresentResult::Recreate => {
                    let size = window.surface_size();
                    match self.wsi.resize(size.w.max(1) as u32, size.h.max(1) as u32) {
                        Ok(true) => {
                            tracing::debug!("recreated Vulkan swapchain after lock present")
                        }
                        Ok(false) => (),
                        Err(err) => tracing::warn!(?err, "Vulkan swapchain recreation failed"),
                    }
                }
            }
            return Ok(callbacks_due);
        }
        if state.pending_workspace_switch.is_some() {
            state.workspace_fade = None;
            if let Some(pending) = state.pending_workspace_switch.take() {
                state.begin_workspace_switch(pending, false);
            }
        }
        state.poll_config();
        state.tick_move_animations();
        state.tick_workspace_transition();
        let _ = state.anim.tick_all(std::time::Instant::now());
        state.ensure_dmabuf_global(&mut self.renderer);
        state.poll_dmabuf_imports(&mut self.renderer);
        if let Some(target) = self.target.as_mut() {
            state.service_shm_captures(&mut self.renderer, target);
        }
        if self.awaiting_present {
            if self.target.is_none() {
                self.awaiting_present = false;
            } else {
                match self
                    .wsi
                    .present(self.target.as_ref().unwrap())
                    .context("presenting the queued Vulkan frame")?
                {
                    PresentResult::Presented => {
                        self.maybe_capture_presented_frame();
                        self.awaiting_present = false;
                        self.pace_log(state);
                        state.present_feedback(_output);
                        state.send_layer_frames_paced(true);

                    }
                    PresentResult::Pending => return Ok(false),
                    PresentResult::Recreate => {
                        let size = window.surface_size();
                        match self.wsi.resize(size.w.max(1) as u32, size.h.max(1) as u32) {
                            Ok(true) => {
                                tracing::debug!("recreated Vulkan swapchain after retry")
                            }
                            Ok(false) => (),
                            Err(err) => {
                                tracing::warn!(?err, "Vulkan swapchain recreation failed")
                            }
                        }
                        return Ok(false);
                    }
                }
            }
        }
        if !state.frame_needed() {

            if Kitwm::zdebug() {
                tracing::debug!("idle-skip: send_layer_frames without present");
            }
            state.send_layer_frames_paced(false);

            return Ok(false);
        }

        let (revision, callbacks_pending) = scene_revision(state);
        let revision_matches = self.scene_revision.as_ref() == Some(&revision);
        let cursor_path_ok = state.motion_pure_cursor
            && callbacks_pending == 0
            && revision_matches
            && !cursor_path_blocked(state);

        let was_cursor_frame = self.awaiting_cursor_only;
        self.awaiting_cursor_only = false;
        if was_cursor_frame && cursor_path_ok {
            state.needs_redraw = false;
            return Ok(false);
        }
        if self.clean_target.is_some() && cursor_path_ok {
            return self.present_cursor_only(window, state, _output);
        }
        let frame_start = std::time::Instant::now();
        let uploads_elapsed = std::time::Duration::ZERO;
        let (format, buffer_size) = self.ensure_target()?;
        if state.pending_maximize.is_some() {
            let target = self.target.as_ref().unwrap().clone();
            state.consume_pending_maximize(&mut self.renderer, &target, scale);
        }
        let color = if state.settings.appearance.hdr
            && self.renderer.supports_color_management()
        {
            ColorDescription::bt2020_pq()
        } else {
            ColorDescription::srgb()
        };
        let _color = self.renderer.output_color_scope(Some(color));
        let (layers_ms, windows_ms, chrome_ms): (u128, u128, u128);
        {
            let xray = state.settings.effects.blur_xray;
            let layer_blur = state.settings.effects.blur_layers;
            let layer_xray = state.settings.effects.blur_layer_xray;
            let target = self.target.as_mut().unwrap();
            let size = Size::<i32, Physical>::from((buffer_size.w, buffer_size.h));
            let full = [Rectangle::from_size(size)];
            let mut framebuffer = self.renderer.bind(target)?;
            let mut frame = self
                .renderer
                .render(&mut framebuffer, size, Transform::Normal)?;

            let clear_rects: Vec<Rectangle<i32, Physical>> = full.to_vec();
            frame.clear([0.055, 0.055, 0.065, 1.0].into(), &clear_rects)?;

            let _sync = frame.finish()?;
            let _attempts = 0;
            crate::scene::draw_layers(
                &mut self.renderer,
                target,
                state,
                _output,
                smithay::wayland::shell::wlr_layer::Layer::Background,
                None,
                &mut self.blur,
            )?;
            let mut xray_wall: Option<(
                glint::vulkan::VulkanTexture,
                glint::vulkan::VulkanTexture,
            )> = None;
            if xray || (layer_blur && layer_xray) {
                xray_wall = crate::scene::refresh_xray_blur(
                    &mut self.renderer,
                    target,
                    state,
                    &mut self.blur,
                    crate::scene::XrayCut::BackgroundOnly,
                );
            }
            crate::scene::draw_layers(
                &mut self.renderer,
                target,
                state,
                _output,
                smithay::wayland::shell::wlr_layer::Layer::Bottom,
                xray_wall.as_ref(),
                &mut self.blur,
            )?;
            layers_ms = frame_start.elapsed().as_millis();
            let phase = std::time::Instant::now();
            let present_now = std::time::Instant::now();
            crate::scene::set_window_draw_filter(crate::scene::WindowDrawPass::Normal);
            if state.settings.effects.blur_enabled {
                crate::scene::draw_windows_local_blur(
                    &mut self.renderer,
                    target,
                    state,
                    xray_wall.as_ref(),
                    &mut self.blur,
                    scale,
                    present_now,
                )?;
            } else {
                crate::scene::draw_windows(&mut self.renderer, target, state, scale, present_now)?;
            }
            crate::scene::set_window_draw_filter(crate::scene::WindowDrawPass::All);
            windows_ms = phase.elapsed().as_millis();
            if phase.elapsed() > std::time::Duration::from_millis(50) {
                tracing::warn!(elapsed = ?phase.elapsed(), "slow windows phase");
            }
            crate::scene::draw_layers(
                &mut self.renderer,
                target,
                state,
                _output,
                smithay::wayland::shell::wlr_layer::Layer::Top,
                xray_wall.as_ref(),
                &mut self.blur,
            )?;
            if state.settings.effects.blur_enabled {
                crate::scene::draw_fullscreen_windows_blur(
                    &mut self.renderer,
                    target,
                    state,
                    xray_wall.as_ref(),
                    &mut self.blur,
                    scale,
                    present_now,
                )?;
            } else {
                crate::scene::draw_fullscreen_windows(
                    &mut self.renderer,
                    target,
                    state,
                    scale,
                    present_now,
                )?;
            }
            crate::scene::draw_im_popups(&mut self.renderer, target, state, scale)?;
            crate::genie::draw(&mut self.renderer, target, state, scale, &mut self.blur)?;
            crate::scene::draw_closing(
                &mut self.renderer,
                target,
                state,
                scale,
                &mut self.blur,
                self.clean_target.as_ref(),
            )?;
            crate::scene::draw_layers(
                &mut self.renderer,
                target,
                state,
                _output,
                smithay::wayland::shell::wlr_layer::Layer::Overlay,
                xray_wall.as_ref(),
                &mut self.blur,
            )?;
            let phase = std::time::Instant::now();
            if state.settings.effects.blur_enabled {
                crate::scene::draw_overlay_windows_blur(
                    &mut self.renderer,
                    target,
                    state,
                    xray_wall.as_ref(),
                    &mut self.blur,
                    scale,
                    present_now,
                )?;
            } else {
                crate::scene::draw_overlay_windows(&mut self.renderer, target, state, scale, present_now)?;
            }
            crate::scene::draw_maximize(&mut self.renderer, target, state, scale, present_now)?;
            crate::scene::draw_chrome(&mut self.renderer, target, state, scale)?;
            chrome_ms = phase.elapsed().as_millis();
            if phase.elapsed() > std::time::Duration::from_millis(50) {
                tracing::warn!(elapsed = ?phase.elapsed(), "slow chrome phase");
            }
            crate::scene::draw_overview(&mut self.renderer, target, state, scale)?;
            crate::scene::draw_switcher(&mut self.renderer, target, state, scale)?;
            crate::workspace::draw_fade(&mut self.renderer, target, state, scale)?;

            if let Some(clean) = self.clean_target.take() {
                self.renderer.recycle_offscreen(clean);
            }
            self.clean_target = if callbacks_pending == 0 && !cursor_path_blocked(state) {
                match self.renderer.create_buffer(format, buffer_size) {
                    Ok(clean) => crate::scene::capture_target_region(
                        &mut self.renderer,
                        target,
                        &clean,
                        (0, 0).into(),
                    )
                    .ok()
                    .map(|()| clean),
                    Err(_) => None,
                }
            } else {
                None
            };
            crate::scene::draw_dnd_icon(&mut self.renderer, target, state, scale)?;
            crate::cursor::draw_cursor(&mut self.renderer, target, state, scale)?;
            state.fulfill_captures(&mut self.renderer, target);
            state.fulfill_exports(&mut self.renderer, target);
            state.fulfill_window_exports(&mut self.renderer, target);
        }

        let scene_elapsed = frame_start.elapsed();
        let presented = self
            .wsi
            .present(self.target.as_ref().unwrap())
            .context("presenting the Vulkan frame")?;
        tracing::debug!(?presented, "Vulkan present result");
        if frame_start.elapsed() > std::time::Duration::from_millis(50) {
            tracing::warn!(
                uploads = ?uploads_elapsed,
                scene = ?scene_elapsed,
                total = ?frame_start.elapsed(),
                "slow frame"
            );
        }
        if Kitwm::zdebug() {
            tracing::debug!(
                total_ms = frame_start.elapsed().as_millis(),
                scene_ms = scene_elapsed.as_millis(),
                uploads_ms = uploads_elapsed.as_millis(),
                "present timing"
            );
            tracing::debug!(layers_ms, windows_ms, chrome_ms, "phase timing");
        }
        let callbacks_due = matches!(presented, PresentResult::Presented);
        match presented {
            PresentResult::Presented => {
                self.maybe_capture_presented_frame();
                self.awaiting_present = false;
                self.pace_log(state);
                state.present_feedback(_output);

                state.send_layer_frames_paced(true);
                state.needs_redraw = false;

                self.scene_revision = Some(revision);
            }
            PresentResult::Pending => {
                if Kitwm::zdebug() {
                    tracing::debug!("present pending (main path)");
                }

                self.awaiting_present = true;
            }
            PresentResult::Recreate => {
                if Kitwm::zdebug() {
                    tracing::debug!("present recreate (main path)");
                }

                self.awaiting_present = true;
                let size = window.surface_size();
                match self.wsi.resize(size.w.max(1) as u32, size.h.max(1) as u32) {
                    Ok(true) => tracing::debug!("recreated Vulkan swapchain after present"),
                    Ok(false) => (),
                    Err(err) => tracing::warn!(?err, "Vulkan swapchain recreation failed"),
                }
            }
        }
        Ok(callbacks_due)
    }
}

fn surface_handle(window: &HostWindow) -> anyhow::Result<VulkanSurfaceHandle> {
    let (window_handle, display_handle) = window.raw_handles()?;

    match (window_handle, display_handle) {
        (RawWindowHandle::Wayland(window), RawDisplayHandle::Wayland(display)) => {
            Ok(VulkanSurfaceHandle::Wayland {
                display: display.display.as_ptr(),
                surface: window.surface.as_ptr(),
            })
        }
        (RawWindowHandle::Xlib(window), RawDisplayHandle::Xlib(display)) => {
            let display = display.display.context("Xlib display handle is absent")?;
            Ok(VulkanSurfaceHandle::Xlib {
                display: display.as_ptr(),
                window: window.window,
            })
        }
        (RawWindowHandle::Xcb(window), RawDisplayHandle::Xcb(display)) => {
            let connection = display
                .connection
                .context("XCB connection handle is absent")?;
            Ok(VulkanSurfaceHandle::Xcb {
                connection: connection.as_ptr(),
                window: window.window.get(),
            })
        }
        (window, display) => {
            bail!("unsupported window system for Vulkan: window {window:?}, display {display:?}")
        }
    }
}

fn write_capture_ppm(
    path: &std::path::Path,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut body = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for pixel in pixels.chunks_exact(4) {
        body.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
    }
    let mut file = std::fs::File::create(path)?;
    write!(file, "P6\n{width} {height}\n255\n")?;
    file.write_all(&body)
}
