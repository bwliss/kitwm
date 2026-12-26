//! Composited window chrome (titlebars) as a render element.
//!
//! Windows themselves are rendered by Smithay's space elements. Titlebars are
//! separate textures that must participate in the same damage-tracked pass, so
//! they are collected into one synthetic element and appended after the space
//! elements. A bar never overlaps its own window surface (the layout reserves
//! the space above it), so treating the group as a top layer is safe for the
//! tiled layouts Kit uses.

use std::fmt;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::{
    Bind, ExportMem as _, Frame as _, ImportAll, ImportMem, Offscreen as _, Renderer, Texture as _,
    element::{AsRenderElements, Element, Id, Kind, RenderElement, memory::MemoryRenderBufferRenderElement},
    utils::{CommitCounter, DamageSet, OpaqueRegions},
};
use smithay::desktop::space::SpaceRenderElements;
use smithay::utils::{Buffer, Physical, Point, Rectangle, Scale, Size};

use crate::Kitwm;

/// Refreshes cached titlebar/border state for every visible client.
/// Extracted from Chrome::build so the per-window draw paths can
/// refresh without building the grouped chrome element.
/// Advances fullscreen auto-hide titlebar state for one client and
/// returns the bar Y offset relative to content top (0 shown,
/// -bar_h hidden above). The titlebar stays out of the way while the
/// pointer crosses the top edge for an application menu bar: only a
/// narrow top-edge strip arms it, after a short dwell; leaving before
/// the slide-down starts cancels it. Once revealed it slides back up
/// 1.35s after the pointer leaves the strip/bar.
fn fullscreen_bar_slide(
    client: &mut crate::view::ClientEntry,
    pointer: smithay::utils::Point<f64, smithay::utils::Logical>,
    bar_h: i32,
    position: glint::titlebar::TitlebarPosition,
) -> i32 {
    use std::time::{Duration, Instant};
    const TRIGGER_STRIP: f64 = 4.0;
    const DWELL: Duration = Duration::from_millis(220);
    const SLIDE_SECONDS: f64 = 0.18;
    const HIDE_DELAY: Duration = Duration::from_millis(1350);
    let bar_h = bar_h.max(1);
    if !client.fullscreen || !client.titlebar_visible {
        client.fs_bar = None;
        client.fs_bar_slide = 0;
        return 0;
    }
    let Some(content) = client.frame.as_ref().map(|frame| frame.content) else {
        return 0;
    };
    let now = Instant::now();
    let progress_of = |fs: &crate::view::FullscreenBar| -> f32 {
        if now < fs.reveal_start {
            return 0.0;
        }
        if let Some(hide_at) = fs.hide_at {
            if now >= hide_at {
                let t = now.duration_since(hide_at).as_secs_f64() / SLIDE_SECONDS;
                if t >= 1.0 {
                    return 0.0;
                }
                return 1.0
                    - crate::workspace::bezier([0.25, 0.46, 0.45, 0.94], t.clamp(0.0, 1.0))
                        as f32;
            }
        }
        let t = now.duration_since(fs.reveal_start).as_secs_f64() / SLIDE_SECONDS;
        crate::workspace::bezier([0.25, 0.46, 0.45, 0.94], t.clamp(0.0, 1.0)) as f32
    };
    let current = client.fs_bar.as_ref().map_or(0.0, |fs| progress_of(fs));
    let x_inside = pointer.x >= content.loc.x as f64
        && pointer.x < (content.loc.x + content.size.w) as f64;
    let bottom = position.is_bottom();
    let in_strip = if bottom {
        let edge = (content.loc.y + content.size.h) as f64;
        x_inside && pointer.y >= edge - TRIGGER_STRIP && pointer.y < edge
    } else {
        x_inside
            && pointer.y >= content.loc.y as f64
            && pointer.y < content.loc.y as f64 + TRIGGER_STRIP
    };
    let bar_top = if bottom {
        (content.loc.y + content.size.h - bar_h) as f64 + (1.0 - f64::from(current)) * bar_h as f64
    } else {
        content.loc.y as f64 - (1.0 - f64::from(current)) * bar_h as f64
    };
    let in_bar = current > 0.0
        && x_inside
        && pointer.y >= bar_top
        && pointer.y < bar_top + bar_h as f64;
    if in_strip || in_bar {
        match &mut client.fs_bar {
            Some(fs) => {
                fs.hide_at = None;
            }
            None => {
                client.fs_bar = Some(crate::view::FullscreenBar {
                    reveal_start: now + DWELL,
                    hide_at: None,
                });
            }
        }
    } else if current >= 1.0
        && let Some(fs) = &mut client.fs_bar
        && fs.hide_at.is_none()
    {
        fs.hide_at = Some(now + HIDE_DELAY);
    }
    // Leaving the edge/bar before the reveal completed cancels it instead
    // of continuing to slide over the application's own menu bar.
    let revealing = client
        .fs_bar
        .as_ref()
        .is_some_and(|fs| fs.hide_at.is_none() && current < 1.0);
    if !in_strip && !in_bar && revealing {
        client.fs_bar = None;
    }
    let progress = match &client.fs_bar {
        Some(fs) => progress_of(fs),
        None => 0.0,
    };
    if progress <= 0.0
        && client
            .fs_bar
            .as_ref()
            .is_some_and(|fs| fs.hide_at.is_some())
    {
        client.fs_bar = None;
    }
    let mag = ((1.0 - progress) * bar_h as f32).round() as i32;
    let slide = if bottom { mag } else { -mag };
    client.fs_bar_slide = slide;
    slide
}

/// Scene-local gating state for chrome refreshes and layer captures.
///
/// `refresh_window_chrome` runs on every present, and in debug builds
/// its per-client raster rebuilds (titlebar/border/shadow generation
/// in titlebar.rs/decor.rs) cost 80-380ms when a size just changed,
/// while `update_titlebar_hover` walks the whole surface stack via
/// `surface_under` even when neither pointer nor geometry moved.
/// This state remembers the inputs last *applied* per client so
/// steady-state presents skip the rebuild calls entirely (Bar::update
/// and border_for/shadow_for early-return internally anyway, but only
/// after window_title/effective() work, and their raster generation
/// is the expensive part when inputs changed a frame ago), and so a
/// size change defers re-rasterizing until ~150ms after the last
/// observed change — the existing textures are stretched to the new
/// rect by the element builders meanwhile, exactly like the in-place
/// hysteresis in titlebar.rs/decor.rs, but covering discrete
/// resizewin/IPC steps where the size is "stable" immediately.
/// Applied signatures are revalidated with one full call after 2s so
/// style-layer changes the signature cannot see still land.
fn sig_hash(s: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

#[derive(Clone, PartialEq)]
struct TitleSig {
    bar_w: i32,
    title: u64,
    app_id: u64,
    focused: bool,
    hover: Option<usize>,
    revision: u64,
    fp: u64,
}

#[derive(Clone, PartialEq)]
struct BorderSig {
    outer: smithay::utils::Size<i32, smithay::utils::Logical>,
    content: smithay::utils::Size<i32, smithay::utils::Logical>,
    title: u64,
    app_id: u64,
    focused: bool,
    maximized: bool,
    fullscreen: bool,
    titlebar_visible: bool,
    has_bar: bool,
    tb_radius: i32,
    fp: u64,
}

#[derive(Clone, PartialEq)]
struct ShadowSig {
    content: smithay::utils::Size<i32, smithay::utils::Logical>,
    margins: (i32, i32, i32, i32),
    focused: bool,
    maximized: bool,
    fullscreen: bool,
    fp: u64,
}

struct ChromeGateClient {
    bar_applied: Option<TitleSig>,
    bar_applied_at: std::time::Instant,
    border_applied: Option<BorderSig>,
    border_applied_at: std::time::Instant,
    shadow_applied: Option<ShadowSig>,
    shadow_applied_at: std::time::Instant,
    seen_bar_w: i32,
    seen_content: smithay::utils::Size<i32, smithay::utils::Logical>,
    seen_outer: smithay::utils::Size<i32, smithay::utils::Logical>,
    size_changed_at: std::time::Instant,
}

impl ChromeGateClient {
    fn new() -> Self {
        Self {
            bar_applied: None,
            bar_applied_at: std::time::Instant::now(),
            border_applied: None,
            border_applied_at: std::time::Instant::now(),
            shadow_applied: None,
            shadow_applied_at: std::time::Instant::now(),
            seen_bar_w: 0,
            seen_content: smithay::utils::Size::from((0, 0)),
            seen_outer: smithay::utils::Size::from((0, 0)),
            size_changed_at: std::time::Instant::now(),
        }
    }

    /// Records the currently observed sizes; returns the elapsed
    /// time since the last observed size change (callers compare
    /// against their deferral window: 150ms for titlebar/border,
    /// 400ms for shadows, whose re-raster is the most expensive
    /// and whose stretched form is the least visible).
    fn note_sizes(
        &mut self,
        bar_w: i32,
        content: smithay::utils::Size<i32, smithay::utils::Logical>,
        outer: smithay::utils::Size<i32, smithay::utils::Logical>,
    ) -> std::time::Duration {
        if bar_w != self.seen_bar_w || content != self.seen_content || outer != self.seen_outer
        {
            self.seen_bar_w = bar_w;
            self.seen_content = content;
            self.seen_outer = outer;
            self.size_changed_at = std::time::Instant::now();
        }
        self.size_changed_at.elapsed()
    }
}

struct ChromeGate {
    hover_key: Option<(u64, u64)>,
    clients: std::collections::HashMap<u64, ChromeGateClient>,
    layer_capture_at: std::collections::HashMap<
        smithay::reexports::wayland_server::backend::ObjectId,
        std::time::Instant,
    >,
    layer_mask_at: std::collections::HashMap<
        smithay::reexports::wayland_server::backend::ObjectId,
        std::time::Instant,
    >,
}

impl ChromeGate {
    fn new() -> Self {
        Self {
            hover_key: None,
            clients: std::collections::HashMap::new(),
            layer_capture_at: std::collections::HashMap::new(),
            layer_mask_at: std::collections::HashMap::new(),
        }
    }
}

thread_local! {
    static CHROME_GATE: std::cell::RefCell<ChromeGate> =
        std::cell::RefCell::new(ChromeGate::new());
}

/// Fingerprint of the settings inputs that decor raster rebuilds key
/// on (appearance colors/styles), plus the titlebar radius border
/// keys include. Hashed once per present from the already-cloned
/// settings.
pub(crate) fn settings_fingerprint(settings: &crate::settings::Settings) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{:?}", settings.appearance).hash(&mut hasher);
    settings.titlebar.radius.hash(&mut hasher);
    settings.titlebar.bottom_radius.hash(&mut hasher);
    hasher.finish()
}

/// Hover recomputation is only needed when the pointer moved or the
/// hit-test inputs (window frames, layer geometries) changed since
/// the last refresh; input-region-only changes under a stationary
/// pointer self-correct on the next motion event (input.rs calls
/// update_titlebar_hover directly).
fn hover_gate_key(state: &Kitwm) -> (u64, u64) {
    fn mix(h: &mut u64, v: u64) {
        *h ^= v.wrapping_add(0x9e37_79b9_7f4a_7c15);
        *h = h.rotate_left(5).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let chrome_pointer = state.chrome_pointer_location();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    mix(&mut h, chrome_pointer.x.to_bits());
    mix(&mut h, chrome_pointer.y.to_bits());
    for view in &state.views {
        mix(&mut h, u64::from(view.active_tags));
        mix(&mut h, u64::from(view.active_special.is_some()));
        if let Some(sp) = view.active_special.as_deref() {
            mix(&mut h, sig_hash(sp));
        }
        for client in &view.clients {
            mix(&mut h, client.id);
            mix(&mut h, u64::from(client.minimized));
            mix(&mut h, u64::from(client.closing_since.is_some()));
            if let Some(frame) = &client.frame {
                let outer = frame.outer();
                mix(&mut h, outer.loc.x as u64);
                mix(&mut h, outer.loc.y as u64);
                mix(&mut h, outer.size.w as u64);
                mix(&mut h, outer.size.h as u64);
                if let Some(bar) = frame.bar {
                    mix(&mut h, bar.loc.x as u64);
                    mix(&mut h, bar.loc.y as u64);
                    mix(&mut h, bar.size.w as u64);
                    mix(&mut h, bar.size.h as u64);
                }
            }
        }
    }
    for output in state.space.outputs() {
        let map = smithay::desktop::layer_map_for_output(output);
        for layer in map.layers() {
            if let Some(geo) = map.layer_geometry(layer) {
                mix(&mut h, geo.loc.x as u64);
                mix(&mut h, geo.loc.y as u64);
                mix(&mut h, geo.size.w as u64);
                mix(&mut h, geo.size.h as u64);
            }
        }
    }
    (chrome_pointer.x.to_bits(), h)
}

/// Whether the window's surface has a committed buffer yet (its
/// first frame could actually be presented). Open animations clock
/// from this, not from map/configure time.
pub(crate) fn window_has_buffer(window: &smithay::desktop::Window) -> bool {
    use smithay::wayland::seat::WaylandFocus as _;
    let Some(surface) = window.wl_surface() else {
        return false;
    };
    smithay::wayland::compositor::with_states(&surface, |states| {
        states
            .data_map
            .get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>()
            .is_some_and(|data| data.lock().unwrap().buffer().is_some())
    })
}

/// Client shadow/surface margins (e.g. Electron ~28px): how much of
/// the frame content rect is transparent margin around the visible
/// surface. Corner clips must apply to the VISIBLE rect, not the
/// margin rect (whose corner arc sits in transparent margin space,
/// leaving visible corners square).
pub(crate) fn visible_margins(window: &smithay::desktop::Window, content: smithay::utils::Size<i32, smithay::utils::Logical>) -> (i32, i32, i32, i32) {
    visible_margins_for(crate::state::toplevel_geometry(window), content)
}

fn visible_margins_for(
    g: smithay::utils::Rectangle<i32, smithay::utils::Logical>,
    content: smithay::utils::Size<i32, smithay::utils::Logical>,
) -> (i32, i32, i32, i32) {
    // Kit's frame content rect is the xdg geometry (visible) rect,
    // and the buffer is placed so the geometry lands exactly on it
    // (window_inset). No margin inset applies: insetting the clip
    // by the geometry location cropped into the visible content
    // (content shifted bottom-right behind a frost strip).
    if content.w == g.size.w && content.h == g.size.h {
        return (0, 0, 0, 0);
    }
    // An origin-anchored geometry is the visible rect; a larger frame is a
    // stretched lagging buffer (e.g. client-side scale mismatch), not margin.
    if g.loc.x == 0 && g.loc.y == 0 {
        return (0, 0, 0, 0);
    }
    // Legacy buffer-coordinate frame: derive the margins.
    let ml = (-g.loc.x).clamp(0, 256);
    let mt = (-g.loc.y).clamp(0, 256);
    let mr = (content.w - g.size.w - ml).clamp(0, 256);
    let mb = (content.h - g.size.h - mt).clamp(0, 256);
    (ml, mt, mr, mb)
}

/// Shrinks a logical rect toward its centre (open-zoom visual).
#[allow(dead_code)] // Retained geometry helper for the open-animation path.
fn scaled_center_logical(
    rect: Rectangle<i32, smithay::utils::Logical>,
    factor: f64,
) -> Rectangle<i32, smithay::utils::Logical> {
    if factor >= 0.999 || rect.size.w <= 0 || rect.size.h <= 0 {
        return rect;
    }
    let w = ((f64::from(rect.size.w) * factor).round() as i32).max(1);
    let h = ((f64::from(rect.size.h) * factor).round() as i32).max(1);
    Rectangle::new(
        (
            rect.loc.x + (rect.size.w - w) / 2,
            rect.loc.y + (rect.size.h - h) / 2,
        )
            .into(),
        (w, h).into(),
    )
}

/// Per-set workspace-transition alpha: incoming fades in, outgoing
/// fades out, windows on both sets stay opaque.
fn transition_alpha(
    transition: Option<&crate::workspace::Transition>,
    tags: u32,
) -> f32 {
    let Some(transition) = transition.filter(|t| t.fade) else {
        return 1.0;
    };
    let p = transition.progress().clamp(0.0, 1.0);
    let on_new = tags & transition.new_tags != 0;
    let on_old = tags & transition.old_tags != 0;
    match (on_old, on_new) {
        (true, false) => 1.0 - p,
        (false, true) => p,
        _ => 1.0,
    }
}

/// Scales content around the OUTER rect centre (Hyprland popin
/// anchors on the full window box, decorations included).
#[allow(dead_code)] // Retained geometry helper for the popin animation path.
fn scaled_center_outer(
    content: Rectangle<i32, smithay::utils::Logical>,
    outer: Rectangle<i32, smithay::utils::Logical>,
    factor: f64,
) -> Rectangle<i32, smithay::utils::Logical> {
    if factor >= 0.999 || content.size.w <= 0 || content.size.h <= 0 {
        return content;
    }
    // Scale the OUTER frame around its centre and derive the content
    // from it. Centring the content on the outer centre put the
    // animation half a bar too high and snapped it down at the end.
    let w = ((f64::from(content.size.w) * factor).round() as i32).max(1);
    let h = ((f64::from(content.size.h) * factor).round() as i32).max(1);
    let ox = (f64::from(outer.loc.x)
        + f64::from(outer.size.w) * (1.0 - factor) / 2.0)
        .round() as i32;
    let oy = (f64::from(outer.loc.y)
        + f64::from(outer.size.h) * (1.0 - factor) / 2.0)
        .round() as i32;
    let dx = (f64::from(content.loc.x - outer.loc.x) * factor).round() as i32;
    let dy = (f64::from(content.loc.y - outer.loc.y) * factor).round() as i32;
    Rectangle::new((ox + dx, oy + dy).into(), (w, h).into())
}

/// Shrinks a physical rect toward its centre (open-zoom grow target).
#[allow(dead_code)] // Retained geometry helper for the open-animation path.
fn scaled_center(rect: Rectangle<i32, Physical>, factor: f64) -> Rectangle<i32, Physical> {
    if factor >= 0.999 || rect.size.w <= 0 || rect.size.h <= 0 {
        return rect;
    }
    let w = ((f64::from(rect.size.w) * factor).round() as i32).max(1);
    let h = ((f64::from(rect.size.h) * factor).round() as i32).max(1);
    Rectangle::new(
        (
            rect.loc.x + (rect.size.w - w) / 2,
            rect.loc.y + (rect.size.h - h) / 2,
        )
            .into(),
        (w, h).into(),
    )
}

/// Decodes the largest protocol-supplied icon buffer via the
/// renderer (import + GPU readback), downscaled to <=256px.
fn decode_protocol_icon(
    renderer: &mut glint::vulkan::NativeRenderer,
    buffers: &[(smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer, i32)],
) -> Option<std::sync::Arc<crate::appicon::DecodedIcon>> {
    let mut best: Option<(u32, u32, Vec<u8>)> = None;
    for (buffer, _) in buffers {
        let Some(Ok(texture)) = renderer.import_buffer(buffer, None, &[]) else {
            continue;
        };
        let (w, h) = (texture.width, texture.height);
        if w == 0 || h == 0 {
            continue;
        }
        let region =
            Rectangle::<i32, smithay::utils::Buffer>::from_size((w as i32, h as i32).into());
        let Ok(mapping) = renderer.copy_texture(&texture, region, Fourcc::Abgr8888) else {
            continue;
        };
        let Ok(data) = renderer.map_texture(&mapping) else {
            continue;
        };
        // Abgr8888 readback is already R,G,B,A in memory (the Vulkan
        // renderer converts to the requested fourcc), so the bytes
        // are RGBA8 as-is — swapping 0/2 here inverted R/B.
        let rgba = data.to_vec();
        if best.as_ref().is_none_or(|(bw, bh, _)| w * h > *bw * *bh) {
            best = Some((w, h, rgba));
        }
    }
    let (w, h, rgba) = best?;
    let image = image::RgbaImage::from_raw(w, h, rgba)?;
    let image = if w > 256 || h > 256 {
        image::imageops::resize(&image, 256, 256, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    let (w, h) = (image.width(), image.height());
    Some(std::sync::Arc::new(crate::appicon::DecodedIcon {
        w,
        h,
        rgba: image.into_raw(),
    }))
}

fn refresh_window_chrome(
    state: &mut Kitwm,
    mut renderer: Option<&mut glint::vulkan::NativeRenderer>,
) {
    // Recompute traffic-light hover from the live pointer position and
    // current geometry, not only on pointer motion: a layout change
    // (maximize, tile, move) under a stationary pointer otherwise
    // leaves the previously hovered glyph boldened forever. Skipped
    // when neither the pointer nor the hit-test geometry moved: the
    // surface_under walk is pure waste on shell-tick presents.
    let gate_key = hover_gate_key(state);
    let skip_hover = CHROME_GATE.with(|gate| {
        let mut gate = gate.borrow_mut();
        let skip = gate.hover_key == Some(gate_key);
        if !skip {
            gate.hover_key = Some(gate_key);
        }
        skip
    });
    if !skip_hover {
        state.update_titlebar_hover(state.chrome_pointer_location());
    }
    let style = state.titlebar_style.clone();
    let fp = state.settings_fp;
    let settings = &state.settings;
    let style_revision = state.titlebar_revision;
    // Rasterize chrome at the output's physical scale so fractional
    // scales don't upscale logical-resolution title text.
    let chrome_scale = state
        .space
        .outputs()
        .next()
        .map_or(1.0, |output| output.current_scale().fractional_scale());
    let frozen = false; // decorations track current geometry (Hyprland-style)
    let focused = state.focused.clone();
    let old_workspace = state
        .workspace_transition
        .as_ref()
        .filter(|transition| !transition.fade)
        .map(|transition| transition.old_tags)
        .unwrap_or(0);
    // Refresh every bar in place first so its cache survives into the next
    // frame; importing a cloned entry used to lose the title/focus state.
    for (view_index, view) in state.views.iter_mut().enumerate() {
        let active = view.active_tags | if view_index == 0 { old_workspace } else { 0 };
        for client in &mut view.clients {
            let visible_now = client.global
                || client.overlay
                || match view.active_special.as_deref() {
                    Some(sp) => client.special.as_deref() == Some(sp),
                    None => client.special.is_none() && client.tags & active != 0,
                };
            if !visible_now || client.minimized {
                continue;
            }
            let Some(frame) = client.frame.as_ref() else {
                continue;
            };
            if client.first_presented_at.is_none() && window_has_buffer(&client.window) {
                client.first_presented_at = Some(std::time::Instant::now());
            }
            // Fullscreen windows have no frame.bar (auto-hide overlay
            // titlebar instead): rasterize against a pseudo-bar over
            // the content top so the reveal shows the current title.
            let fs_pseudo_bar = frame.bar.is_none() && client.fullscreen;
            let Some(bar) = frame.bar.or_else(|| {
                fs_pseudo_bar.then_some(smithay::utils::Rectangle::new(
                    (frame.content.loc.x, frame.content.loc.y).into(),
                    (
                        frame.content.size.w.max(1),
                        style.height.max(1),
                    )
                        .into(),
                ))
            }) else {
                continue;
            };
            // Icon resolution (once per client): protocol-supplied
            // buffers first (decoded via the renderer), then the
            // desktop-file theme resolver (cached per app id).
            let mut just_resolved_icon = false;
            let (_, app_id) = crate::state::window_title(&client.window);
            if client.titlebar.icon.is_none() || client.titlebar.icon_app_id != app_id {
                let proto_buffers = {
                    use smithay::reexports::wayland_server::Resource as _;
                    use smithay::wayland::seat::WaylandFocus as _;
                    client.window.wl_surface().and_then(|surface| {
                        state.protocol_icons.get(&surface.id()).cloned()
                    })
                };
                // Per-app override wins over the client's protocol
                // icon and the desktop entry (openchamber -> ai.opencode
                // is configured in config.py, not hardcoded here).
                let override_name = state
                    .settings
                    .appearance
                    .icon_overrides
                    .get(&app_id)
                    .cloned();
                let resolved = override_name
                    .and_then(|name| {
                        crate::appicon::resolve_name(
                            &name,
                            &state.settings.appearance.icon_theme_priority,
                        )
                    })
                    .or_else(|| match (&proto_buffers, renderer.as_deref_mut()) {
                        (Some(bufs), Some(r)) => decode_protocol_icon(r, bufs),
                        _ => None,
                    })
                .or_else(|| {
                        let cached = state.icon_cache.get(&app_id).cloned();
                        match cached {
                            Some(v) => v,
                            None => {
                                let v = crate::appicon::resolve(
                                    &app_id,
                                    &state.settings.appearance.icon_theme_priority,
                                );
                                state.icon_cache.insert(app_id.clone(), v.clone());
                                v
                            }
                        }
                    });
                if let Some(icon) = resolved {
                    client.titlebar.icon = Some(icon);
                    client.titlebar.icon_app_id = app_id.clone();
                    just_resolved_icon = true;
                } else if client.titlebar.icon_app_id != app_id {
                    client.titlebar.icon = None;
                    client.titlebar.icon_app_id.clear();
                }
            }
            if !fs_pseudo_bar {
                // Client-initiated resizes and configure round-trips can leave
                // a frame one commit behind. The bar always follows the
                // content rectangle it is attached to.
                if let Some(frame) = client.frame.as_mut() {
                    if let Some(bar) = frame.bar.as_mut() {
                        bar.loc.x = frame.content.loc.x;
                        bar.size.w = frame.content.size.w.max(1);
                    }
                }
            }
            let bar = if fs_pseudo_bar {
                bar
            } else {
                client
                    .frame
                    .as_ref()
                    .and_then(|frame| frame.bar)
                    .unwrap_or(bar)
            };
            let (mut title, app_id) = if !client.last_title.is_empty() {
                (client.last_title.clone(), client.initial_class.clone())
            } else {
                crate::state::window_title(&client.window)
            };
            if title.is_empty() || title == "broken" {
                title.clone_from(&app_id);
            }
            // Gate the raster rebuilds: skip Bar::update/border_for
            // entirely when the inputs last applied are unchanged
            // (the in-place caches would only early-return after
            // redoing window_title/effective() work), and defer a
            // size-driven re-raster until 150ms after the last
            // observed size change (draw sites stretch the existing
            // textures meanwhile). Hover morphs always call update.
            let is_focused = focused.as_ref() == Some(&client.window);
            let (content_size, outer_size, has_bar) = client
                .frame
                .as_ref()
                .map_or((bar.size, bar.size, false), |frame| {
                    (frame.content.size, frame.outer().size, frame.bar.is_some())
                });
            // During a maximize flight the bar rasterizes at the
            // visual width; the goal-width raster scaled to the
            // visual width stretched title/glyphs horizontally.
            let raster_w = crate::state::maximize_progress(
                client,
                settings,
                std::time::Instant::now(),
            )
            .map_or(bar.size.w, |(_, rect)| rect.size.w.max(1));
            let title_sig = TitleSig {
                bar_w: raster_w,
                title: sig_hash(&title),
                app_id: sig_hash(&app_id),
                focused: is_focused,
                hover: client.titlebar.hover,
                revision: style_revision,
                fp,
            };
            let border_sig = BorderSig {
                outer: outer_size,
                content: content_size,
                title: sig_hash(&title),
                app_id: sig_hash(&app_id),
                focused: is_focused,
                maximized: client.maximized,
                fullscreen: client.fullscreen,
                titlebar_visible: client.titlebar_visible,
                has_bar,
                tb_radius: style.radius,
                fp,
            };
            let (call_bar, call_border) = CHROME_GATE.with(|gate| {
                let mut gate = gate.borrow_mut();
                let entry = gate
                    .clients
                    .entry(client.id)
                    .or_insert_with(ChromeGateClient::new);
                let _recently_changed = entry.note_sizes(bar.size.w, content_size, outer_size)
                    < std::time::Duration::from_millis(150);
                let bar_fresh = entry
                    .bar_applied_at
                    .elapsed()
                    < std::time::Duration::from_secs(2);
                let border_fresh = entry
                    .border_applied_at
                    .elapsed()
                    < std::time::Duration::from_secs(2);
                let bar_steady = entry.bar_applied.as_ref() == Some(&title_sig)
                    && bar_fresh
                    && !client.titlebar.hover_animating()
                    && !client.titlebar.marquee_active(&style);
                let border_steady = entry.border_applied.as_ref() == Some(&border_sig)
                    && border_fresh;
                // Titlebar rebuilds are ~3ms: never defer (a deferred
                // bar stretches during resize/maximize).
                let call_bar = !bar_steady;
                // Border rebuilds are ~2ms now: never defer them (a
                // deferred border stretches its ring during resize).
                let call_border = !border_steady;
                (call_bar, call_border)
            });
            let call_bar = call_bar || just_resolved_icon;
            if call_bar {
                // One shadow only: the window shadow now covers the
                // outer silhouette incl. the bar; painting the bar's
                // own shadow too would double-darken the top edge.
                let mut bar_style = style.clone();
                if settings.titlebar.attached
                    && crate::decor::effective(settings, client, is_focused).shadow_enabled
                {
                    bar_style.shadow = false;
                }
                let updated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    client.titlebar.update_scaled(
                        &bar_style,
                        raster_w,
                        &title,
                        &app_id,
                        is_focused,
                        style_revision,
                        frozen,
                        chrome_scale,
                    );
                }));
                if updated.is_err() {
                    tracing::error!(app_id, "titlebar rendering failed; using an empty bar");
                    client.titlebar = crate::titlebar::Bar::new();
                    CHROME_GATE.with(|gate| {
                        if let Some(entry) = gate.borrow_mut().clients.get_mut(&client.id) {
                            entry.bar_applied = None;
                        }
                    });
                } else if client.titlebar.width == raster_w {
                    // Bar::update may have deferred the raster
                    // internally (frozen width hysteresis); only
                    // mark applied when the texture is current.
                    CHROME_GATE.with(|gate| {
                        let mut gate = gate.borrow_mut();
                        let entry = gate
                            .clients
                            .entry(client.id)
                            .or_insert_with(ChromeGateClient::new);
                        entry.bar_applied = Some(title_sig.clone());
                        entry.bar_applied_at = std::time::Instant::now();
                    });
                }
            }
            if call_border {
                let _ = crate::decor::border_for(client, settings, is_focused);
                // Only mark applied when the border texture is
                // built for the current content (or absent).
                if client
                    .border
                    .as_ref()
                    .is_none_or(|border| border.built_content == content_size)
                {
                    CHROME_GATE.with(|gate| {
                        let mut gate = gate.borrow_mut();
                        let entry = gate
                            .clients
                            .entry(client.id)
                            .or_insert_with(ChromeGateClient::new);
                        entry.border_applied = Some(border_sig.clone());
                        entry.border_applied_at = std::time::Instant::now();
                    });
                }
            }
        }
    }
    // Bound the gate map across client churn (workspace switches
    // alone do not drop entries; only oversized maps are pruned).
    CHROME_GATE.with(|gate| {
        let mut gate = gate.borrow_mut();
        if gate.clients.len() > 4096 {
            let live: std::collections::HashSet<u64> = state
                .views
                .iter()
                .flat_map(|view| view.clients.iter().map(|client| client.id))
                .collect();
            gate.clients.retain(|id, _| live.contains(id));
        }
        if gate.layer_capture_at.len() > 1024 {
            gate.layer_capture_at.clear();
        }
        if gate.layer_mask_at.len() > 1024 {
            gate.layer_mask_at.clear();
        }
    });
}

/// Refreshes shadow caches for framed, unminimized clients, gated
/// like `refresh_window_chrome`: steady-state presents skip the
/// `shadow_for` call, and a size change within the deferral window
/// keeps drawing the existing shadow stretched instead of
/// re-rasterizing the mask (the dominant cost on resize frames in
/// debug builds).
fn refresh_shadows_gated(
    views: &mut Vec<crate::view::View>,
    settings: &crate::settings::Settings,
    focused: &Option<smithay::desktop::Window>,
    fp: u64,
    edge_resize_active: bool,
) {
    for view in views.iter_mut() {
        for client in &mut view.clients {
            if client.frame.is_none() || client.minimized {
                continue;
            }
            let is_focused = focused.as_ref() == Some(&client.window);
            let (content_size, outer_size, bar_w) = client.frame.as_ref().map_or(
                (
                    smithay::utils::Size::<i32, smithay::utils::Logical>::from((0, 0)),
                    smithay::utils::Size::<i32, smithay::utils::Logical>::from((0, 0)),
                    0,
                ),
                |frame| {
                    let bar_w = match frame.bar {
                        Some(bar) => bar.size.w,
                        None if client.fullscreen => frame.content.size.w.max(1),
                        None => 0,
                    };
                    (frame.content.size, frame.outer().size, bar_w)
                },
            );
            let sig = ShadowSig {
                content: content_size,
                margins: visible_margins(&client.window, content_size),
                focused: is_focused,
                maximized: client.maximized,
                fullscreen: client.fullscreen,
                fp,
            };
            let call = CHROME_GATE.with(|gate| {
                let mut gate = gate.borrow_mut();
                let entry = gate
                    .clients
                    .entry(client.id)
                    .or_insert_with(ChromeGateClient::new);
                let recently_changed = entry.note_sizes(bar_w, content_size, outer_size)
                    < std::time::Duration::from_millis(400);
                let steady = entry.shadow_applied.as_ref() == Some(&sig)
                    && entry
                        .shadow_applied_at
                        .elapsed()
                        < std::time::Duration::from_secs(2);
                !steady
                    && !(recently_changed
                        && edge_resize_active
                        && client.shadow.is_some()
                        && entry.shadow_applied.is_some())
            });
            if call {
                let _ = crate::decor::shadow_for(client, settings, is_focused);
                // Only mark applied when the shadow texture is
                // built for the current content (or absent):
                // shadow_for may return the stretched cache while
                // its own hysteresis settles.
                if client
                    .shadow
                    .as_ref()
                    .is_none_or(|shadow| shadow.built_content == content_size)
                {
                    CHROME_GATE.with(|gate| {
                        let mut gate = gate.borrow_mut();
                        let entry = gate
                            .clients
                            .entry(client.id)
                            .or_insert_with(ChromeGateClient::new);
                        entry.shadow_applied = Some(sig.clone());
                        entry.shadow_applied_at = std::time::Instant::now();
                    });
                }
            }
        }
    }
}

/// All titlebars for one output, drawn as a single render element.
pub struct Chrome<R: Renderer> {
    id: Id,
    geometry: Rectangle<i32, Physical>,
    bars: Vec<MemoryRenderBufferRenderElement<R>>,
    scale: f64,
}

impl<R: Renderer> fmt::Debug for Chrome<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chrome")
            .field("geometry", &self.geometry)
            .field("bars", &self.bars.len())
            .finish()
    }
}

impl<R> Chrome<R>
where
    R: Renderer + ImportMem,
    R::TextureId: Clone + Send + 'static,
{
    /// Builds the titlebar element list for every visible client.
    #[allow(dead_code)]
    pub fn build(renderer: &mut R, state: &mut Kitwm, scale: f64) -> Self {
        let now = std::time::Instant::now();
        refresh_window_chrome(state, None);
        let old_workspace = state
            .workspace_transition
            .as_ref()
            .filter(|transition| !transition.fade)
            .map(|transition| transition.old_tags)
            .unwrap_or(0);
        let mut bars = Vec::new();
        let mut geometry: Option<Rectangle<i32, Physical>> = None;
        for (view_index, view) in state.views.iter().enumerate() {
            let active = view.active_tags | if view_index == 0 { old_workspace } else { 0 };
            for client in &view.clients {
                if !view.client_visible_on(client, active) || client.minimized || client.closing_since.is_some() || state.genie.as_ref().is_some_and(|g| &g.window == &client.window) {
                    continue;
                }
                let Some(frame) = client.frame.as_ref() else {
                    continue;
                };

                let Some(bar) = frame.bar else {
                    continue;
                };
                let chrome_alpha = crate::state::open_animation_alpha(client, &state.settings, now)
                    * client.fs_since.map_or(1.0, |since| {
                        leaf_fade_factor(state, crate::anim_tree::Leaf::FadeIn, since, now)
                    })
                    * transition_alpha(state.workspace_transition.as_ref(), client.tags);
                let location = client.titlebar.texture_location(bar.loc);
                let size = client.titlebar.texture_size();
                let dst_size = smithay::utils::Size::<i32, smithay::utils::Logical>::from((
                    bar.size.w + client.titlebar.pad * 2,
                    bar.size.h + client.titlebar.pad * 2,
                ));
                let phys_loc: Point<i32, Physical> = location.to_physical_precise_round(scale);
                let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    Point::<f64, Physical>::from((f64::from(phys_loc.x), f64::from(phys_loc.y))),
                    &client.titlebar.buffer,
                    Some(chrome_alpha),
                    Some(smithay::utils::Rectangle::from_size(
                        smithay::utils::Size::from((
                            f64::from(size.w.max(1)),
                            f64::from(size.h.max(1)),
                        )),
                    )),
                    Some(dst_size),
                    Kind::Unspecified,
                ) else {
                    continue;
                };
                let rect = element.geometry(Scale::from(scale));
                geometry = Some(match geometry {
                    Some(current) => {
                        let min_x = current.loc.x.min(rect.loc.x);
                        let min_y = current.loc.y.min(rect.loc.y);
                        let max_x = (current.loc.x + current.size.w).max(rect.loc.x + rect.size.w);
                        let max_y = (current.loc.y + current.size.h).max(rect.loc.y + rect.size.h);
                        Rectangle::new(
                            (min_x, min_y).into(),
                            ((max_x - min_x).max(1), (max_y - min_y).max(1)).into(),
                        )
                    }
                    None => rect,
                });
                bars.push(element);
            }
        }
        // Borders are drawn after titlebars so an include-titlebar border
        // wraps the complete window silhouette.
        for (view_index, view) in state.views.iter().enumerate() {
            let active = view.active_tags | if view_index == 0 { old_workspace } else { 0 };
            for client in &view.clients {
                if !view.client_visible_on(client, active) || client.minimized || client.closing_since.is_some() || state.genie.as_ref().is_some_and(|g| &g.window == &client.window) {
                    continue;
                }
                let Some(frame) = client.frame.as_ref() else {
                    continue;
                };

                let Some(border) = client.border.as_ref() else {
                    continue;
                };
                let chrome_alpha = crate::state::open_animation_alpha(client, &state.settings, now)
                    * client.fs_since.map_or(1.0, |since| {
                        leaf_fade_factor(state, crate::anim_tree::Leaf::FadeIn, since, now)
                    })
                    * transition_alpha(state.workspace_transition.as_ref(), client.tags);
                let location = frame.content.loc + border.offset;
                let phys_loc: Point<i32, Physical> = location.to_physical_precise_round(scale);
                let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    Point::<f64, Physical>::from((f64::from(phys_loc.x), f64::from(phys_loc.y))),
                    &border.buffer,
                    Some(chrome_alpha),
                    None,
                    Some(smithay::utils::Size::<i32, smithay::utils::Logical>::from((
                        (border.size.w + frame.content.size.w - border.built_content.w).max(1),
                        (border.size.h + frame.content.size.h - border.built_content.h).max(1),
                    ))),
                    Kind::Unspecified,
                ) else {
                    continue;
                };
                let rect = element.geometry(Scale::from(scale));
                geometry = Some(match geometry {
                    Some(current) => {
                        let min_x = current.loc.x.min(rect.loc.x);
                        let min_y = current.loc.y.min(rect.loc.y);
                        let max_x = (current.loc.x + current.size.w).max(rect.loc.x + rect.size.w);
                        let max_y = (current.loc.y + current.size.h).max(rect.loc.y + rect.size.h);
                        Rectangle::new(
                            (min_x, min_y).into(),
                            ((max_x - min_x).max(1), (max_y - min_y).max(1)).into(),
                        )
                    }
                    None => rect,
                });
                bars.push(element);
            }
        }
        if let Some(error) = state.config_error.as_ref() {
            if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                {
                    let p: Point<i32, Physical> = error.rect().loc.to_physical_precise_round(scale);
                    Point::<f64, Physical>::from((f64::from(p.x), f64::from(p.y)))
                },
                error.buffer(),
                None,
                None,
                Some(smithay::utils::Size::<i32, smithay::utils::Logical>::from(
                    (error.rect().size.w, error.rect().size.h),
                )),
                Kind::Unspecified,
            ) {
                let rect = element.geometry(Scale::from(scale));
                geometry = Some(match geometry {
                    Some(current) => {
                        let min_x = current.loc.x.min(rect.loc.x);
                        let min_y = current.loc.y.min(rect.loc.y);
                        let max_x = (current.loc.x + current.size.w).max(rect.loc.x + rect.size.w);
                        let max_y = (current.loc.y + current.size.h).max(rect.loc.y + rect.size.h);
                        Rectangle::new(
                            (min_x, min_y).into(),
                            ((max_x - min_x).max(1), (max_y - min_y).max(1)).into(),
                        )
                    }
                    None => rect,
                });
                bars.push(element);
            }
        }
        Self {
            id: Id::new(),
            geometry: geometry.unwrap_or_else(|| Rectangle::from_size((1, 1).into())),
            bars,
            scale,
        }
    }

    /// Builds the drop-shadow elements for every visible client.
    ///
    /// Shadows are placed in their own scene band behind windows but in front
    /// of the wallpaper.
    #[allow(dead_code)]
    pub fn build_shadows(renderer: &mut R, state: &mut Kitwm, scale: f64) -> Self {
        let now = std::time::Instant::now();
        let settings = state.settings.clone();
        let focused = state.focused.clone();
        let old_workspace = state
            .workspace_transition
            .as_ref()
            .filter(|transition| !transition.fade)
            .map(|transition| transition.old_tags)
            .unwrap_or(0);
        refresh_shadows_gated(
            &mut state.views,
            &settings,
            &focused,
            state.settings_fp,
            state.edge_resize_active,
        );
        let mut shadows = Vec::new();
        let mut geometry: Option<Rectangle<i32, Physical>> = None;
        for (view_index, view) in state.views.iter().enumerate() {
            let active = view.active_tags | if view_index == 0 { old_workspace } else { 0 };
            for client in &view.clients {
                if !view.client_visible_on(client, active) || client.minimized || client.closing_since.is_some() || state.genie.as_ref().is_some_and(|g| &g.window == &client.window) {
                    continue;
                }
                let Some(frame) = client.frame.as_ref() else {
                    continue;
                };

                let Some(shadow) = client.shadow.as_ref() else {
                    continue;
                };
                let chrome_alpha = crate::state::open_animation_alpha(client, &state.settings, now)
                    * client.fs_since.map_or(1.0, |since| {
                        leaf_fade_factor(state, crate::anim_tree::Leaf::FadeIn, since, now)
                    })
                    * transition_alpha(state.workspace_transition.as_ref(), client.tags);
                let location = frame.content.loc + shadow.offset;
                let phys_loc: Point<i32, Physical> = location.to_physical_precise_round(scale);
                let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    Point::<f64, Physical>::from((f64::from(phys_loc.x), f64::from(phys_loc.y))),
                    &shadow.buffer,
                    Some(chrome_alpha),
                    None,
                    Some(smithay::utils::Size::<i32, smithay::utils::Logical>::from((
                        (shadow.size.w + frame.content.size.w - shadow.built_content.w).max(1),
                        (shadow.size.h + frame.content.size.h - shadow.built_content.h).max(1),
                    ))),
                    Kind::Unspecified,
                ) else {
                    continue;
                };
                let rect = element.geometry(Scale::from(scale));
                geometry = Some(match geometry {
                    Some(current) => {
                        let min_x = current.loc.x.min(rect.loc.x);
                        let min_y = current.loc.y.min(rect.loc.y);
                        let max_x = (current.loc.x + current.size.w).max(rect.loc.x + rect.size.w);
                        let max_y = (current.loc.y + current.size.h).max(rect.loc.y + rect.size.h);
                        Rectangle::new(
                            (min_x, min_y).into(),
                            ((max_x - min_x).max(1), (max_y - min_y).max(1)).into(),
                        )
                    }
                    None => rect,
                });
                shadows.push(element);
            }
        }
        Self {
            id: Id::new(),
            geometry: geometry.unwrap_or_else(|| Rectangle::from_size((1, 1).into())),
            bars: shadows,
            scale,
        }
    }

    /// True when there is nothing to draw.
    #[must_use]
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.bars.is_empty()
    }
}

impl<R: Renderer> Element for Chrome<R> {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        CommitCounter::default()
    }

    fn src(&self) -> Rectangle<f64, smithay::utils::Buffer> {
        Rectangle::from_size(
            (
                f64::from(self.geometry.size.w),
                f64::from(self.geometry.size.h),
            )
                .into(),
        )
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry
    }

    fn damage_since(
        &self,
        _scale: Scale<f64>,
        _commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        DamageSet::from_slice(&[Rectangle::from_size(self.geometry.size)])
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl<R> RenderElement<R> for Chrome<R>
where
    R: Renderer + ImportMem,
    R::TextureId: 'static,
{
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        _src: Rectangle<f64, smithay::utils::Buffer>,
        _dst: Rectangle<i32, Physical>,
        _damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&smithay::utils::user_data::UserDataMap>,
    ) -> Result<(), R::Error> {
        for bar in &self.bars {
            let geometry = bar.geometry(Scale::from(self.scale));
            bar.draw(
                frame,
                bar.src(),
                geometry,
                &[Rectangle::from_size(geometry.size)],
                &[],
                None,
            )?;
        }
        Ok(())
    }
}

/// One output's scene: Smithay space elements plus Kit's titlebars.
pub enum KitRenderElements<'a, R, E>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: 'static,
    E: RenderElement<R>,
{
    /// Static desktop wallpaper.
    #[allow(dead_code)]
    Wallpaper(MemoryRenderBufferRenderElement<R>),
    /// Space elements (windows, layer surfaces).
    #[allow(dead_code)]
    Space(SpaceRenderElements<R, E>),
    /// Composited titlebar group.
    #[allow(dead_code)]
    Chrome(&'a Chrome<R>),
    /// Drop shadows, drawn behind windows but above the wallpaper.
    #[allow(dead_code)]
    Shadows(&'a Chrome<R>),
}

impl<'a, R, E> Element for KitRenderElements<'a, R, E>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: 'static,
    E: RenderElement<R>,
{
    fn id(&self) -> &Id {
        match self {
            Self::Wallpaper(element) => element.id(),
            Self::Space(element) => element.id(),
            Self::Chrome(chrome) | Self::Shadows(chrome) => chrome.id(),
        }
    }

    fn current_commit(&self) -> CommitCounter {
        match self {
            Self::Wallpaper(element) => element.current_commit(),
            Self::Space(element) => element.current_commit(),
            Self::Chrome(chrome) | Self::Shadows(chrome) => chrome.current_commit(),
        }
    }

    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        match self {
            Self::Wallpaper(element) => element.location(scale),
            Self::Space(element) => element.location(scale),
            Self::Chrome(chrome) | Self::Shadows(chrome) => chrome.location(scale),
        }
    }

    fn src(&self) -> Rectangle<f64, smithay::utils::Buffer> {
        match self {
            Self::Wallpaper(element) => element.src(),
            Self::Space(element) => element.src(),
            Self::Chrome(chrome) | Self::Shadows(chrome) => chrome.src(),
        }
    }

    fn transform(&self) -> smithay::utils::Transform {
        match self {
            Self::Wallpaper(element) => element.transform(),
            Self::Space(element) => element.transform(),
            Self::Chrome(chrome) | Self::Shadows(chrome) => chrome.transform(),
        }
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        match self {
            Self::Wallpaper(element) => element.geometry(scale),
            Self::Space(element) => element.geometry(scale),
            Self::Chrome(chrome) | Self::Shadows(chrome) => chrome.geometry(scale),
        }
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        match self {
            Self::Wallpaper(element) => element.damage_since(scale, commit),
            Self::Space(element) => element.damage_since(scale, commit),
            Self::Chrome(chrome) | Self::Shadows(chrome) => chrome.damage_since(scale, commit),
        }
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        match self {
            Self::Wallpaper(element) => element.opaque_regions(scale),
            Self::Space(element) => element.opaque_regions(scale),
            Self::Chrome(chrome) | Self::Shadows(chrome) => chrome.opaque_regions(scale),
        }
    }

    fn alpha(&self) -> f32 {
        match self {
            Self::Wallpaper(element) => element.alpha(),
            Self::Space(element) => element.alpha(),
            Self::Chrome(chrome) | Self::Shadows(chrome) => chrome.alpha(),
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Wallpaper(element) => element.kind(),
            Self::Space(element) => element.kind(),
            Self::Chrome(chrome) | Self::Shadows(chrome) => chrome.kind(),
        }
    }

    fn is_framebuffer_effect(&self) -> bool {
        match self {
            Self::Wallpaper(element) => element.is_framebuffer_effect(),
            Self::Space(element) => element.is_framebuffer_effect(),
            Self::Chrome(chrome) | Self::Shadows(chrome) => chrome.is_framebuffer_effect(),
        }
    }
}

impl<'a, R, E> RenderElement<R> for KitRenderElements<'a, R, E>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: 'static,
    E: RenderElement<R>,
{
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        src: Rectangle<f64, smithay::utils::Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&smithay::utils::user_data::UserDataMap>,
    ) -> Result<(), R::Error> {
        match self {
            Self::Wallpaper(element) => {
                element.draw(frame, src, dst, damage, opaque_regions, cache)
            }
            Self::Space(element) => element.draw(frame, src, dst, damage, opaque_regions, cache),
            Self::Chrome(chrome) | Self::Shadows(chrome) => {
                chrome.draw(frame, src, dst, damage, opaque_regions, cache)
            }
        }
    }
}

/// One window's prepared manual-draw batch.
struct WindowDraw {
    elements: Vec<
        <smithay::desktop::Window as smithay::backend::renderer::element::AsRenderElements<
            glint::vulkan::NativeRenderer,
        >>::RenderElement,
    >,
    shadow: Option<MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>>,
    gpu_shadow: Option<(crate::decor::GpuShadowSpec, Rectangle<i32, Physical>)>,
    gpu_border: Option<(crate::decor::GpuBorderSpec, Rectangle<i32, Physical>)>,
    radii: [f32; 4],
    content_alpha: f32,
    popup_alpha: f32,
    content_phys: Rectangle<i32, Physical>,
    margins: (i32, i32, i32, i32),
    natural_visual: bool,
    transform: Option<(Rectangle<i32, Physical>, Rectangle<i32, Physical>)>,
    popup_elements: Vec<
        smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            glint::vulkan::NativeRenderer,
        >,
    >,
    titlebar: Option<MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>>,
    border: Option<MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>>,
    /// Dim veil: `(element, outer radii logical, alpha)`.
    dim: Option<(MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>, [f32; 4], f32)>,
}

fn draw_element<R>(
    frame: &mut R::Frame<'_, '_>,
    element: &impl RenderElement<R>,
    damage: &[Rectangle<i32, Physical>],
    scale: f64,
    clip: Option<Rectangle<i32, Physical>>,
) -> Result<(), R::Error>
where
    R: Renderer,
{
    draw_element_scaled(frame, element, damage, scale, clip, None)
}

/// Draws an element, optionally remapping its destination rect from the
/// window's content rect to the visual (animated) rect.
#[allow(clippy::too_many_arguments)]
fn draw_element_scaled<R>(
    frame: &mut R::Frame<'_, '_>,
    element: &impl RenderElement<R>,
    damage: &[Rectangle<i32, Physical>],
    scale: f64,
    clip: Option<Rectangle<i32, Physical>>,
    transform: Option<(Rectangle<i32, Physical>, Rectangle<i32, Physical>)>,
) -> Result<(), R::Error>
where
    R: Renderer,
{
    let mut dst = element.geometry(Scale::from(scale));
    if let Some((content, visual)) = transform {
        if content.size.w > 0 && content.size.h > 0 && visual.size.w > 0 && visual.size.h > 0 {
            let rx = f64::from(visual.size.w) / f64::from(content.size.w);
            let ry = f64::from(visual.size.h) / f64::from(content.size.h);
            dst = Rectangle::new(
                (
                    visual.loc.x + ((dst.loc.x - content.loc.x) as f64 * rx).round() as i32,
                    visual.loc.y + ((dst.loc.y - content.loc.y) as f64 * ry).round() as i32,
                )
                    .into(),
                (
                    ((dst.size.w as f64 * rx).round() as i32).max(1),
                    ((dst.size.h as f64 * ry).round() as i32).max(1),
                )
                    .into(),
            );
        }
    }
    if let Some(clip) = clip {
        // Crop to the visible rect by drawing only the intersecting
        // sub-rect (src cropped proportionally). Drawing the full
        // margin rect with a damage clip left the corner-radius SDF
        // measuring from the margin corners — the arc sat in
        // transparent margin space and visible corners stayed square.
        // Damage here is dst-relative (vendored renderer convention).
        let Some(inter) = dst.intersection(clip) else {
            return Ok(());
        };
        if dst.size.w <= 0 || dst.size.h <= 0 || inter.size.w <= 0 || inter.size.h <= 0 {
            return Ok(());
        }
        let src = element.src();
        let cropped = if element.transform() == smithay::utils::Transform::Normal {
            let fx0 = f64::from(inter.loc.x - dst.loc.x) / f64::from(dst.size.w);
            let fy0 = f64::from(inter.loc.y - dst.loc.y) / f64::from(dst.size.h);
            let fx1 = f64::from(inter.loc.x + inter.size.w - dst.loc.x) / f64::from(dst.size.w);
            let fy1 = f64::from(inter.loc.y + inter.size.h - dst.loc.y) / f64::from(dst.size.h);
            Rectangle::new(
                (
                    src.loc.x + fx0 * src.size.w,
                    src.loc.y + fy0 * src.size.h,
                )
                    .into(),
                (
                    ((fx1 - fx0) * src.size.w).max(0.0),
                    ((fy1 - fy0) * src.size.h).max(0.0),
                )
                    .into(),
            )
        } else {
            src
        };
        let damage = [Rectangle::<i32, Physical>::from_size(inter.size)];
        return element.draw(frame, cropped, inter, &damage, &[], None);
    }
    // Damage is dst-relative in the vendored renderer: the
    // screen-sized rect callers pass (`&full`, origin at 0,0) clips
    // elements whose dst starts at a negative location — a
    // maximized titlebar (x = -shadow_pad) lost its right strip,
    // close button included. Without a clip, damage the whole dst.
    let _ = damage;
    let full_dst = [Rectangle::from_size(dst.size)];
    element.draw(frame, element.src(), dst, &full_dst, &[], None)
}

/// The shared 1x1 opaque-black buffer for dim veils, created on
/// first use and cached on the state.
fn dim_buffer(
    state: &mut Kitwm,
) -> Option<smithay::backend::renderer::element::memory::MemoryRenderBuffer> {
    if state.dim_overlay_buffer.is_none() {
        state.dim_overlay_buffer = Some(
            smithay::backend::renderer::element::memory::MemoryRenderBuffer::from_slice(
                &[0, 0, 0, 255],
                Fourcc::Abgr8888,
                Size::from((1, 1)),
                1,
                smithay::utils::Transform::Normal,
                None,
            ),
        );
    }
    state.dim_overlay_buffer.clone()
}

/// Builds the unfocused-window dim veil element: the shared 1x1
/// black buffer stretched over `dst` (physical). The veil is drawn
/// with [`draw_dim_veil`] at the eased dim alpha.
fn dim_veil_element(
    renderer: &mut glint::vulkan::NativeRenderer,
    buffer: &smithay::backend::renderer::element::memory::MemoryRenderBuffer,
    dst: Rectangle<i32, Physical>,
    scale: f64,
) -> Option<MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>> {
    if dst.size.w <= 0 || dst.size.h <= 0 || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let logical = Size::from((
        ((f64::from(dst.size.w) / scale).round() as i32).max(1),
        ((f64::from(dst.size.h) / scale).round() as i32).max(1),
    ));
    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        Point::<f64, Physical>::from((f64::from(dst.loc.x), f64::from(dst.loc.y))),
        buffer,
        None,
        Some(Rectangle::from_size(Size::from((1.0, 1.0)))),
        Some(logical),
        Kind::Unspecified,
    )
    .ok()
}

/// Draws a dim veil element: a solid black quad at `alpha`, rounded
/// by the outer corner radii (logical px). This is a true black
/// overlay composited over the fully opaque window — not window
/// transparency — so unfocused content darkens in place (and
/// backdrop blur behind translucent windows still shows through the
/// window, dimmed, instead of the window itself going glassy).
fn draw_dim_veil(
    frame: &mut glint::vulkan::NativeFrame<'_>,
    element: &MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>,
    radii: [f32; 4],
    alpha: f32,
    scale: f64,
    damage: &[Rectangle<i32, Physical>],
) -> Result<(), glint::vulkan::NativeError> {
    if alpha <= 0.001 {
        return Ok(());
    }
    frame.set_corner_radii(radii.map(|r| r * scale as f32));
    frame.set_content_alpha(alpha);
    let res = draw_element(frame, element, damage, scale, None);
    frame.set_corner_radii([0.0; 4]);
    res
}

/// Content draw via the shader clip rect (Hyprland window box):
/// texture sampled at natural alignment, corner radii measured in
/// clip space. `natural` anchors the buffer at its natural size
/// (offset only, cropped by the clip) instead of stretching it.
fn remap_content_dst(
    dst: Rectangle<i32, Physical>,
    content: Rectangle<i32, Physical>,
    visual: Rectangle<i32, Physical>,
    natural: bool,
) -> Rectangle<i32, Physical> {
    if content.size.w <= 0
        || content.size.h <= 0
        || visual.size.w <= 0
        || visual.size.h <= 0
    {
        return dst;
    }
    if natural {
        return Rectangle::new(
            (
                dst.loc.x + visual.loc.x - content.loc.x,
                dst.loc.y + visual.loc.y - content.loc.y,
            )
                .into(),
            dst.size,
        );
    }
    let rx = f64::from(visual.size.w) / f64::from(content.size.w);
    let ry = f64::from(visual.size.h) / f64::from(content.size.h);
    Rectangle::new(
        (
            visual.loc.x + ((dst.loc.x - content.loc.x) as f64 * rx).round() as i32,
            visual.loc.y + ((dst.loc.y - content.loc.y) as f64 * ry).round() as i32,
        )
            .into(),
        (
            ((dst.size.w as f64 * rx).round() as i32).max(1),
            ((dst.size.h as f64 * ry).round() as i32).max(1),
        )
            .into(),
    )
}

/// Source-space rect for remapping a lagging or animating surface: the
/// origin is the visible frame rect, matching the element's own
/// `content - window_inset` placement so the inset is preserved.
fn content_transform_source(
    content_phys: Rectangle<i32, Physical>,
    buffer_geo: Size<i32, Physical>,
) -> Rectangle<i32, Physical> {
    Rectangle::new(content_phys.loc, buffer_geo)
}

/// Stretch transform for a non-animated window. A lagging buffer (resize
/// transition) is remapped onto the content rect so the single content draw
/// covers the window; an interactive resize target and a settled
/// geometry-bias buffer (Chromium's +1px xdg geometry) are left at natural
/// size and clipped instead. Resampling even one pixel softens text, and
/// consulting a global resize flag made every other window blur/shift
/// whenever one window resized.
fn lagging_content_transform(
    buffer_geo: Size<i32, Physical>,
    content_phys: Rectangle<i32, Physical>,
    resizing: bool,
    scale: f64,
) -> Option<(Rectangle<i32, Physical>, Rectangle<i32, Physical>)> {
    if resizing
        || content_phys.size.w <= 0
        || content_phys.size.h <= 0
        || buffer_geo.w <= 0
        || buffer_geo.h <= 0
        || crate::window_frame::buffer_matches_target(buffer_geo, content_phys.size, scale)
    {
        return None;
    }
    Some((
        // Source origin is the visible frame rect, not the space element
        // (content - geometry inset): anchoring the element at content_phys
        // drops window_inset and shifts Chromium/CSD buffers bottom-right.
        content_transform_source(content_phys, buffer_geo),
        content_phys,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_content_element(
    frame: &mut glint::vulkan::NativeFrame<'_>,
    element: &impl RenderElement<glint::vulkan::NativeRenderer>,
    scale: f64,
    clip: Rectangle<i32, Physical>,
    radii: [f32; 4],
    transform: Option<(Rectangle<i32, Physical>, Rectangle<i32, Physical>)>,
    natural: bool,
) -> Result<(), glint::vulkan::NativeError> {
    let mut dst = element.geometry(Scale::from(scale));
    if let Some((content, visual)) = transform {
        dst = remap_content_dst(dst, content, visual, natural);
    }
    if dst.size.w <= 0 || dst.size.h <= 0 || clip.size.w <= 0 || clip.size.h <= 0 {
        return Ok(());
    }
    if dst.intersection(clip).is_none() {
        return Ok(());
    }
    let off_x = (clip.loc.x - dst.loc.x) as f32;
    let off_y = (clip.loc.y - dst.loc.y) as f32;
    let clip_w = clip.size.w as f32;
    let clip_h = clip.size.h as f32;
    frame.set_texture_clip(Some(glint::vulkan::TextureClip {
        matrix: [
            [dst.size.w as f32 / clip_w, 0.0, 0.0, 2.0],
            [0.0, dst.size.h as f32 / clip_h, 0.0, 0.0],
            [-off_x / clip_w, -off_y / clip_h, 1.0, 0.0],
        ],
        radius: radii.map(|r| r * scale as f32),
        size: [clip_w, clip_h],
        scale: 1.0,
        enabled: 1.0,
    }));
    frame.set_corner_radii([0.0; 4]);
    let damage = [Rectangle::new(
        (clip.loc.x - dst.loc.x, clip.loc.y - dst.loc.y).into(),
        clip.size,
    )];
    let res = element.draw(frame, element.src(), dst, &damage, &[], None);
    frame.set_texture_clip(None);
    res
}

/// Builds a titlebar texture element at its texture location.
///
/// `size` is the destination (current bar rect, logical); `src_size`
/// is the actual raster size. Passing the full raster as the source
/// rect and stretching it onto the current bar keeps a stale-width
/// raster (mid-resize, mid-maximize) from cropping the right side —
/// the old `src = None` defaulted the source rect to the destination
/// size, so any raster wider than the bar lost its right end.
fn titlebar_element(
    renderer: &mut glint::vulkan::NativeRenderer,
    buffer: &smithay::backend::renderer::element::memory::MemoryRenderBuffer,
    location: Point<i32, smithay::utils::Logical>,
    size: Size<i32, Buffer>,
    src_size: Size<i32, Buffer>,
    scale: f64,
) -> Option<MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>> {
    let phys_loc: Point<i32, Physical> = location.to_physical_precise_round(scale);
    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        Point::<f64, Physical>::from((f64::from(phys_loc.x), f64::from(phys_loc.y))),
        buffer,
        None,
        Some(smithay::utils::Rectangle::from_size(
            smithay::utils::Size::from((
                f64::from(src_size.w.max(1)),
                f64::from(src_size.h.max(1)),
            )),
        )),
        Some(smithay::utils::Size::<i32, smithay::utils::Logical>::from((size.w, size.h))),
        Kind::Unspecified,
    )
    .ok()
}

/// Builds a border element stretched to the current content size.
pub(crate) fn border_element(
    renderer: &mut glint::vulkan::NativeRenderer,
    content: Rectangle<i32, smithay::utils::Logical>,
    border: &crate::decor::Decoration,
    scale: f64,
) -> Option<MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>> {
    let location = content.loc + border.offset;
    let phys_loc: Point<i32, Physical> = location.to_physical_precise_round(scale);
    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        Point::<f64, Physical>::from((f64::from(phys_loc.x), f64::from(phys_loc.y))),
        &border.buffer,
        None,
        None,
        Some(smithay::utils::Size::<i32, smithay::utils::Logical>::from((
            (border.size.w + content.size.w - border.built_content.w).max(1),
            (border.size.h + content.size.h - border.built_content.h).max(1),
        ))),
        Kind::Unspecified,
    )
    .ok()
}

/// Builds the configuration-error card element, if shown.
fn error_card_element(
    renderer: &mut glint::vulkan::NativeRenderer,
    state: &Kitwm,
    scale: f64,
) -> Option<MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>> {
    let error = state.config_error.as_ref()?;
    let rect = error.rect();
    let p: Point<i32, Physical> = rect.loc.to_physical_precise_round(scale);
    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        Point::<f64, Physical>::from((f64::from(p.x), f64::from(p.y))),
        error.buffer(),
        None,
        None,
        Some(smithay::utils::Size::<i32, smithay::utils::Logical>::from((
            rect.size.w, rect.size.h,
        ))),
        Kind::Unspecified,
    )
    .ok()
}

// Splits a window's render elements into content (toplevel tree) and
// popups, mirroring smithay's Wayland branch (popups first there).
// Popups must render opaque regardless of window opacity.
thread_local! {
    /// Set for the duration of a draw pass when guest client content
    /// is being skipped after a stalled frame (one misbehaving client
    /// must never freeze the compositor).
    static SKIP_GUEST_CONTENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct GuestSkipGuard;
impl Drop for GuestSkipGuard {
    fn drop(&mut self) {
        SKIP_GUEST_CONTENT.with(|c| c.set(false));
    }
}

fn begin_draw_pass(state: &Kitwm, now: std::time::Instant) -> GuestSkipGuard {
    SKIP_GUEST_CONTENT.with(|c| {
        c.set(
            state
                .guest_content_skip_until
                .is_some_and(|until| until > now),
        );
    });
    GuestSkipGuard
}

/// Panic-isolated window element build: guest surface state must never
/// take the compositor down; on failure the window draws chrome only
/// this frame. Also honours the post-stall guest-content skip.
fn safe_window_elements(
    renderer: &mut glint::vulkan::NativeRenderer,
    window: &smithay::desktop::Window,
    location: Point<i32, Physical>,
    scale: f64,
) -> (
    Vec<
        smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            glint::vulkan::NativeRenderer,
        >,
    >,
    Vec<
        smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            glint::vulkan::NativeRenderer,
        >,
    >,
) {
    if SKIP_GUEST_CONTENT.with(|c| c.get()) {
        return (Vec::new(), Vec::new());
    }
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        window_elements(renderer, window, location, scale)
    })) {
        Ok(elements) => elements,
        Err(_) => {
            tracing::warn!("window element build failed; skipping guest content this frame");
            (Vec::new(), Vec::new())
        }
    }
}

fn window_elements(
    renderer: &mut glint::vulkan::NativeRenderer,
    window: &smithay::desktop::Window,
    location: Point<i32, Physical>,
    scale: f64,
) -> (
    Vec<
        smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            glint::vulkan::NativeRenderer,
        >,
    >,
    Vec<
        smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            glint::vulkan::NativeRenderer,
        >,
    >,
) {
    use smithay::backend::renderer::element::surface::render_elements_from_surface_tree;
    use smithay::desktop::PopupManager;
    use smithay::wayland::seat::WaylandFocus as _;
    let Some(surface) = window.wl_surface().map(|surface| surface.into_owned()) else {
        // Smithay returns surface-tree elements topmost-first; the
        // compositor iterates them in draw order (bottom-to-top).
        let mut elements = window.render_elements(renderer, location, Scale::from(scale), 1.0);
        elements.reverse();
        return (elements, Vec::new());
    };
    // PopupManager yields newest popup first; draw oldest-to-newest so
    // the newest stays on top, reversing each popup's surface tree.
    let mut popup_trees: Vec<Vec<_>> = PopupManager::popups_for_surface(&surface)
        .map(|(popup, popup_offset)| {
            let offset =
                (crate::state::toplevel_geometry(&window).loc + popup_offset - popup.geometry().loc)
                .to_physical_precise_round(scale);
            let mut elements = render_elements_from_surface_tree(
                renderer,
                popup.wl_surface(),
                location + offset,
                scale,
                1.0,
                Kind::Unspecified,
            );
            elements.reverse();
            elements
        })
        .collect();
    popup_trees.reverse();
    let popups: Vec<_> = popup_trees.into_iter().flatten().collect();
    let mut content = render_elements_from_surface_tree(
        renderer,
        &surface,
        location,
        scale,
        1.0,
        Kind::Unspecified,
    );
    // Subsurfaces are above their parent in the returned vector.
    content.reverse();
    (content, popups)
}

/// Eased fade-in factor for a leaf channel started at `since`
/// (layer fade-in, fullscreen fade): 1.0 when the leaf is
/// instant/disabled or the channel has completed.
fn leaf_fade_factor(
    state: &Kitwm,
    leaf: crate::anim_tree::Leaf,
    since: std::time::Instant,
    now: std::time::Instant,
) -> f32 {
    let config = state.anim.config_for(leaf);
    if config.is_instant() {
        return 1.0;
    }
    let elapsed = now.checked_duration_since(since).unwrap_or_default();
    if elapsed >= config.duration() {
        return 1.0;
    }
    let eased = config.curve.eval_progress(elapsed, config.duration());
    crate::anim_tree::fade_in_alpha(&config.style, eased).clamp(0.0, 1.0)
}

/// Manager WindowsMove goal rect for a client (edge-lerp rounding
/// mirrors `state::geom_to_rect`), for natural-size checks that used
/// to read the deleted `MoveAnim.to`.
fn move_goal_rect(
    state: &Kitwm,
    client: &crate::view::ClientEntry,
) -> Option<smithay::utils::Rectangle<i32, smithay::utils::Logical>> {
    let geom = state
        .anim
        .get(crate::anim_tree::AnimKey::new(
            client.id,
            crate::anim_tree::Leaf::WindowsMove,
        ))?
        .goal();
    let x0 = geom.pos.x.round() as i32;
    let x1 = (geom.pos.x + geom.size.x).round() as i32;
    let y0 = geom.pos.y.round() as i32;
    let y1 = (geom.pos.y + geom.size.y).round() as i32;
    Some(Rectangle::new(
        (x0, y0).into(),
        ((x1 - x0).max(1), (y1 - y0).max(1)).into(),
    ))
}

fn phys_rect(
    rect: Rectangle<i32, smithay::utils::Logical>,
    scale: f64,
) -> Rectangle<i32, Physical> {
    let loc: Point<i32, Physical> = rect.loc.to_physical_precise_round(scale);
    let end: Point<i32, Physical> = (rect.loc + rect.size).to_physical_precise_round(scale);
    Rectangle::new(
        loc,
        Size::from(((end.x - loc.x).max(1), (end.y - loc.y).max(1))),
    )
}

/// Maps a rect from content space into visual (animated) space.
pub(crate) fn transform_rect(
    rect: Rectangle<i32, smithay::utils::Logical>,
    content: Rectangle<i32, smithay::utils::Logical>,
    visual: Rectangle<i32, smithay::utils::Logical>,
) -> Rectangle<i32, smithay::utils::Logical> {
    if content.size.w <= 0 || content.size.h <= 0 || visual.size.w <= 0 || visual.size.h <= 0 {
        return rect;
    }
    let rx = f64::from(visual.size.w) / f64::from(content.size.w);
    let ry = f64::from(visual.size.h) / f64::from(content.size.h);
    Rectangle::new(
        (
            visual.loc.x + ((rect.loc.x - content.loc.x) as f64 * rx).round() as i32,
            visual.loc.y + ((rect.loc.y - content.loc.y) as f64 * ry).round() as i32,
        )
            .into(),
        (
            ((rect.size.w as f64 * rx).round() as i32).max(1),
            ((rect.size.h as f64 * ry).round() as i32).max(1),
        )
            .into(),
    )
}

/// Draws windows back-to-front with rounded content and cached decorations.
///
/// Doing this manually (instead of through `space_render_elements`) lets each
/// window set the renderer's corner radius before its surface trees are drawn.
/// Popups and subsurfaces are drawn with the same radius; for ordinary
/// single-surface clients this is exactly the window corner.

/// Inflates a physical rect by `px` on every side (min size 1).
#[allow(dead_code)] // Retained by the shared physical scene geometry helpers.
fn inflate_phys(rect: Rectangle<i32, Physical>, px: i32) -> Rectangle<i32, Physical> {
    Rectangle::new(
        (rect.loc.x - px, rect.loc.y - px).into(),
        ((rect.size.w + 2 * px).max(1), (rect.size.h + 2 * px).max(1)).into(),
    )
}

/// Bounding union of two physical rects.
#[allow(dead_code)] // Retained by the shared physical scene geometry helpers.
fn rect_union_phys(
    a: Rectangle<i32, Physical>,
    b: Rectangle<i32, Physical>,
) -> Rectangle<i32, Physical> {
    let x0 = a.loc.x.min(b.loc.x);
    let y0 = a.loc.y.min(b.loc.y);
    let x1 = (a.loc.x + a.size.w).max(b.loc.x + b.size.w);
    let y1 = (a.loc.y + a.size.h).max(b.loc.y + b.size.h);
    Rectangle::new((x0, y0).into(), ((x1 - x0).max(1), (y1 - y0).max(1)).into())
}

/// Which slice of the window stack a draw pass renders. Fullscreen
/// windows draw above the Top layer band (so shell bar/dock are covered)
/// but below Overlay; overlay-flagged windows draw above every layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowDrawPass {
    /// Everything (default when no filter is set).
    All,
    /// Non-overlay, non-fullscreen managed windows.
    Normal,
    /// Real fullscreen managed windows plus override-redirect X11 menus.
    Fullscreen,
    /// Overlay-flagged windows above the Overlay layer band.
    Overlay,
}

thread_local! {
    static WINDOW_DRAW_PASS: std::cell::Cell<WindowDrawPass> =
        const { std::cell::Cell::new(WindowDrawPass::All) };
}

fn window_pass_allows(pass: WindowDrawPass, overlay: bool, fullscreen: bool) -> bool {
    match pass {
        WindowDrawPass::All => true,
        WindowDrawPass::Normal => !overlay && !fullscreen,
        WindowDrawPass::Fullscreen => !overlay && fullscreen,
        WindowDrawPass::Overlay => overlay,
    }
}

fn pass_has_windows(state: &Kitwm, pass: WindowDrawPass, require_frame: bool) -> bool {
    state.space.elements().any(|window| {
        let client = state
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == window);
        match client {
            Some(client) => {
                !state
                    .genie
                    .as_ref()
                    .is_some_and(|genie| &genie.window == window)
                    && client.closing_since.is_none()
                    && (!require_frame || client.frame.is_some())
                    && window_pass_allows(pass, client.overlay, client.fullscreen)
                    && window_has_buffer(window)
            }
            None => {
                matches!(pass, WindowDrawPass::Fullscreen | WindowDrawPass::All)
                    && window
                        .x11_surface()
                        .is_some_and(|surface| surface.is_override_redirect())
                    && window_has_buffer(window)
                    && state.or_window_visible(window)
            }
        }
    })
}

/// Sets the window draw-pass filter for the next draw call.
pub fn set_window_draw_filter(pass: WindowDrawPass) {
    WINDOW_DRAW_PASS.with(|c| c.set(pass));
}

pub fn draw_windows(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
    now: std::time::Instant,
) -> anyhow::Result<()> {
    let _guest_skip = begin_draw_pass(state, now);
    if !pass_has_windows(
        state,
        WINDOW_DRAW_PASS.with(|c| c.get()),
        false,
    ) {
        return Ok(());
    }

    let focused = state.focused.clone();
    // Refresh every cache first; this needs `&mut state.views`, so it cannot
    // overlap the element construction below.
    refresh_shadows_gated(
        &mut state.views,
        &state.settings,
        &state.focused,
        state.settings_fp,
        state.edge_resize_active,
    );
    // Titlebar/border caches refresh here so per-window chrome below
    // draws in stack order (background chrome must not cover foreground
    // windows).
    refresh_window_chrome(state, Some(renderer));
    let settings = &state.settings;
    {
        let bar_h = state.titlebar_style.height;
        let bar_pos = state.titlebar_style.position;
        let pointer = state.chrome_pointer_location();
        for view in &mut state.views {
            for client in &mut view.clients {
                if client.fullscreen {
                    fullscreen_bar_slide(client, pointer, bar_h, bar_pos);
                }
            }
        }
    }

    struct Data {
        window: smithay::desktop::Window,
        location: smithay::utils::Point<i32, smithay::utils::Logical>,
        radii: [f32; 4],
        content_alpha: f32,
        popup_alpha: f32,
        dim_alpha: f32,
        outer_radii: [f32; 4],
        shadow: Option<crate::decor::Decoration>,
        gpu_shadow: Option<crate::decor::GpuShadowSpec>,
        gpu_border: Option<crate::decor::GpuBorderSpec>,
        outer_goal: Rectangle<i32, smithay::utils::Logical>,
        content: Rectangle<i32, smithay::utils::Logical>,
        visual: Option<Rectangle<i32, smithay::utils::Logical>>,
        /// Physical size of the committed surface geometry (the buffer's
        /// logical size). Differs from the frame content size while a
        /// resize configure is uncommitted; the draw then stretches the
        /// buffer geometry rect onto the frame content rect so exactly
        /// one coherent image covers the window (see draws loop).
        buffer_geo: Size<i32, Physical>,
        natural_visual: bool,
        /// An interactive resize grab currently targets this window.
        resizing: bool,
        border: Option<crate::decor::Decoration>,
        maximize_anim: bool,
        titlebar: Option<(
            smithay::backend::renderer::element::memory::MemoryRenderBuffer,
            Point<i32, smithay::utils::Logical>,
            Size<i32, Buffer>,
            Size<i32, Buffer>,
        )>,
    }
    let mut data = Vec::new();
    let mut or_data = Vec::new();
    for window in state.space.elements() {
        let Some(location) = state.space.element_location(window) else {
            continue;
        };
        let client = state
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == window);
        let Some(client) = client else {
            // Unmanaged XWayland override-redirect windows (Wine menus,
            // splash, tooltips) draw their content in space stack order with
            // no compositor chrome. They belong to the upper (fullscreen)
            // band so they stay above Top-layer shell chrome and fullscreen
            // windows, but below Overlay layers and overlay-flagged windows.
            let pass = WINDOW_DRAW_PASS.with(|c| c.get());
            if !matches!(pass, WindowDrawPass::Fullscreen | WindowDrawPass::All) {
                continue;
            }
            if !window
                .x11_surface()
                .is_some_and(|surface| surface.is_override_redirect())
                || !window_has_buffer(window)
                || !state.or_window_visible(window)
            {
                continue;
            }
            let bbox = window.bbox();
            let content = Rectangle::new(location + bbox.loc, bbox.size);
            let buffer_geo = phys_rect(content, scale).size;
            or_data.push(Data {
                window: window.clone(),
                location,
                radii: [0.0; 4],
                content_alpha: 1.0,
                popup_alpha: 1.0,
                dim_alpha: 0.0,
                outer_radii: [0.0; 4],
                shadow: None,
                gpu_shadow: None,
                gpu_border: None,
                outer_goal: content,
                content,
                visual: None,
                buffer_geo,
                natural_visual: true,
                resizing: false,
                border: None,
                maximize_anim: false,
                titlebar: None,
            });
            continue;
        };
        if state.genie.as_ref().is_some_and(|g| &g.window == window) {
            continue;
        }
        if client.closing_since.is_some() {
            continue;
        }
        let pass = WINDOW_DRAW_PASS.with(|c| c.get());
        if !window_pass_allows(pass, client.overlay, client.fullscreen) {
            continue;
        }
        // Do not draw chrome/content for a toplevel that has mapped
        // without an initial buffer yet; a scaled titlebar/border
        // alone reads as a stray pre-animation line.
        if !window_has_buffer(window) {
            continue;
        }
        let is_focused = focused.as_ref() == Some(window);
        let (eff_radius, eff_opacity, _eff_game) =
            crate::decor::effective_light(settings, client);
        let attached_bar = client.titlebar_visible
            && client
                .frame
                .as_ref()
                .is_some_and(|frame| frame.bar.is_some())
            && settings.titlebar.attached;
        let content_alpha = if is_focused {
            settings.appearance.active_opacity
        } else {
            settings.appearance.inactive_opacity
        } * eff_opacity
            * transition_alpha(state.workspace_transition.as_ref(), client.tags);
        let max_visual = crate::state::maximize_progress(client, settings, now)
            .map(|(_, rect)| rect);
        let visual = max_visual.or_else(|| {
                let scale_factor = crate::state::open_animation_scale(client, settings, now);
                (scale_factor < 0.999).then(|| {
                    let content = client
                        .frame
                        .as_ref()
                        .map_or(Rectangle::from_size((1, 1).into()), |frame| frame.content);
                    let outer = client
                        .frame
                        .as_ref()
                        .map_or(content, |frame| frame.outer());
                    scaled_center_outer(content, outer, scale_factor)
                })
            });
        let buffer_geo = {
            let g = crate::state::toplevel_geometry(&window);
            let a: Point<i32, Physical> = g.loc.to_physical_precise_round(scale);
            let b: Point<i32, Physical> = (g.loc + g.size).to_physical_precise_round(scale);
            Size::from(((b.x - a.x).max(1), (b.y - a.y).max(1)))
        };
        let natural_visual = {
            let content_rect = client.frame.as_ref().map_or(
                Rectangle::from_size((1, 1).into()),
                |frame| frame.content,
            );
            let visible_for = |rect: Rectangle<i32, smithay::utils::Logical>| {
                let (ml, mt, mr, mb) = visible_margins(window, rect.size);
                phys_rect(
                    Rectangle::new(
                        (rect.loc.x + ml, rect.loc.y + mt).into(),
                        (
                            (rect.size.w - (ml + mr)).max(1),
                            (rect.size.h - (mt + mb)).max(1),
                        )
                            .into(),
                    ),
                    scale,
                )
                .size
            };
            (max_visual.is_some()
                && crate::window_frame::buffer_matches_target(
                    buffer_geo,
                    visible_for(content_rect),
                    scale,
                ))
                || move_goal_rect(state, client).is_some_and(|goal| {
                    crate::window_frame::buffer_matches_target(
                        buffer_geo,
                        visible_for(goal),
                        scale,
                    )
                })
        };
                let goal_content = client
            .frame
            .as_ref()
            .map_or(Rectangle::from_size((1, 1).into()), |frame| frame.content);
        let goal_outer = client
            .frame
            .as_ref()
            .map_or(goal_content, |frame| frame.outer());
        let gpu_shadow = crate::decor::gpu_shadow_spec(settings, client, is_focused);
        let gpu_border = crate::decor::gpu_border_spec(settings, client, is_focused);
        let plan = crate::window_frame::plan_window_frame(&crate::window_frame::FrameInput {
            goal_outer,
            goal_content,
            current_outer: None,
            current_content: visual,
            popin: None,
            buffer_size: buffer_geo,
            content_insets: visible_margins(window, goal_content.size),
            outer_margins: (0, 0, 0, 0),
            scale,
            outer_radii: [eff_radius.max(0) as f32; 4],
            titlebar_radius: settings.titlebar_effective_radii().0,
            titlebar_bottom_radius: settings.titlebar_effective_radii().1,
            alpha: content_alpha
                * crate::state::open_animation_alpha(client, settings, now)
                * client.fs_since.map_or(1.0, |since| {
                    leaf_fade_factor(state, crate::anim_tree::Leaf::FadeIn, since, now)
                }),
            stretch_allowed: true,
            natural_visual,
            titlebar_present: attached_bar,
            titlebar_attached: settings.titlebar.attached,
            titlebar_position: settings.titlebar.position,
            border_present: client.border.is_some(),
            border_includes_titlebar: settings.appearance.border_include_titlebar,
            shadow_present: client.shadow.is_some(),
        });
        data.push(Data {
            window: window.clone(),
            location,
            gpu_shadow,
            gpu_border,
            outer_goal: goal_outer,
            radii: plan.content_radii,
            content_alpha: plan.alpha,
            dim_alpha: (settings.effects.dim_amount
                * crate::state::dim_progress(client, settings, now)
                * crate::state::open_animation_alpha(client, settings, now)
                * client.fs_since.map_or(1.0, |since| {
                    leaf_fade_factor(state, crate::anim_tree::Leaf::FadeIn, since, now)
                })
                * transition_alpha(state.workspace_transition.as_ref(), client.tags)
                * if client.game_mode_active() { 0.0 } else { 1.0 })
                .clamp(0.0, 1.0),
            outer_radii: plan.outer_radii,
            // plan.alpha folded in the mapped opacity; divide it
            // back out so popups stay opaque (see blur path).
            popup_alpha: (plan.alpha / eff_opacity.max(0.001)).clamp(0.0, 1.0),
            maximize_anim: client.maximize_anim.is_some(),
            shadow: {
                let _ = visual;
                client.shadow.clone()
            },
            visual,
            buffer_geo,
            natural_visual,
            resizing: client.resize_active,
            border: client.border.clone(),
            titlebar: client.frame.as_ref().and_then(|frame| {
                let pad = client.titlebar.pad;
                match frame.bar {
                    Some(bar) => Some((
                        client.titlebar.buffer.clone(),
                        client.titlebar.texture_location(bar.loc),
                        // Logical texture size from the CURRENT bar rect:
                        // the cached texture may be stale-sized (rebuild
                        // hysteresis), and drawing it at its pixel size
                        // leaves the bar shorter than the window.
                        smithay::utils::Size::from((
                            bar.size.w + pad * 2,
                            bar.size.h + pad * 2,
                        )),
                        client.titlebar.texture_size(),
                    )),
                    None if client.fullscreen && client.titlebar_visible => {
                        let bar_h = settings.titlebar.height.max(1);
                        let y = if settings.titlebar.position.is_bottom() {
                            if client.fs_bar_slide >= bar_h {
                                return None;
                            }
                            frame.content.loc.y + frame.content.size.h - bar_h
                                + client.fs_bar_slide
                                - pad
                        } else {
                            if client.fs_bar_slide <= -bar_h {
                                return None;
                            }
                            frame.content.loc.y + client.fs_bar_slide - pad
                        };
                        Some((
                            client.titlebar.buffer.clone(),
                            smithay::utils::Point::from((frame.content.loc.x - pad, y)),
                            smithay::utils::Size::from((
                                frame.content.size.w.max(1) + pad * 2,
                                bar_h + pad * 2,
                            )),
                            client.titlebar.texture_size(),
                        ))
                    }
                    None => None,
                }
            }),
            content: client
                .frame
                .as_ref()
                .map_or(Rectangle::from_size((1, 1).into()), |frame| frame.content),
        });
    }

    // Override-redirect X11 surfaces always sit above managed windows.
    data.extend(or_data);
    let dim_buffer = dim_buffer(state);
    let mut draws = Vec::with_capacity(data.len());
    for entry in data {
        let (elements, popup_elements) = safe_window_elements(
            renderer,
            &entry.window,
            entry.location.to_physical_precise_round(scale),
            scale,
        );
        let titlebar = entry.titlebar.as_ref().and_then(|(buffer, location, size, src_size)| {
            let (loc, sz) = match entry.visual {
                // Maximize morph: fixed bar height, visual width
                // (texture_location already carries -pad, and
                // size.w - content.w is 2*pad for a synced bar).
                Some(visual) if entry.maximize_anim => {
                    let pad2 = (size.w - entry.content.size.w).max(0);
                    (
                        (
                            visual.loc.x + location.x - entry.content.loc.x,
                            visual.loc.y + location.y - entry.content.loc.y,
                        )
                            .into(),
                        Size::from(((visual.size.w + pad2).max(1), size.h)),
                    )
                }
                Some(visual) => {
                    let rect = transform_rect(
                        Rectangle::new(*location, Size::from(((*size).w, (*size).h))),
                        entry.content,
                        visual,
                    );
                    (rect.loc, rect.size)
                }
                None => (*location, Size::from((size.w, size.h))),
            };
            titlebar_element(
                renderer,
                buffer,
                loc,
                smithay::utils::Size::<i32, Buffer>::from((sz.w, sz.h)),
                *src_size,
                scale,
            )
        });
        let border = if entry.gpu_border.is_some() {
            None
        } else {
            entry
                .border
                .as_ref()
                .and_then(|border| border_element(renderer, entry.visual.unwrap_or(entry.content), border, scale))
        };
        // Offsets are relative to the content rectangle; `from_buffer` takes an
        // absolute position, so add the location here.
        let shadow = if entry.gpu_shadow.is_some() {
            None
        } else {
            entry.shadow.as_ref().and_then(|decoration| {
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                {
                    // decoration.offset is relative to the CONTENT
                    // rect top-left; entry.location is the surface
                    // origin (content loc minus the client inset),
                    // so adding offset there shifted the whole
                    // shadow by -inset (top-left, smaller-looking).
                    let p: Point<i32, Physical> = (entry.content.loc
                        + smithay::utils::Point::<i32, smithay::utils::Logical>::from((
                            decoration.offset.x,
                            decoration.offset.y,
                        )))
                    .to_physical_precise_round(scale);
                    Point::<f64, Physical>::from((f64::from(p.x), f64::from(p.y)))
                },
                &decoration.buffer,
                None,
                None,
                Some(smithay::utils::Size::<i32, smithay::utils::Logical>::from((
                    (decoration.size.w + entry.content.size.w - decoration.built_content.w).max(1),
                    (decoration.size.h + entry.content.size.h - decoration.built_content.h).max(1),
                ))),
                Kind::Unspecified,
            )
            .ok()
            })
        };
        let content_phys = phys_rect(entry.content, scale);
        // Resize transition: the committed buffer still has the previous
        // geometry size while the frame already has the new one. Map the
        // buffer's geometry rect onto the frame content rect (the same
        // content->visual remap maximize uses) so the single content draw
        // covers the whole window rect every frame. Drawing the stale
        // buffer 1:1 at the new location and clipping it left the
        // right/bottom strips uncovered (stale retained pixels / patch
        // showing through as a second offset copy of the window).
        // Settled windows (buffer geometry == frame content, including a
        // settled 1px geometry-bias oversize) keep the identity path;
        // CSD margins scale with the buffer either way. Interactive resize
        // applies only to the window that owns the grab.
        let transform = match entry.visual {
            Some(visual) => Some((content_phys, phys_rect(visual, scale))),
            None => lagging_content_transform(
                entry.buffer_geo,
                content_phys,
                entry.resizing,
                scale,
            ),
        };
        let gpu_shadow = entry.gpu_shadow.as_ref().map(|spec| {
            let sil = if spec.attached {
                phys_rect(
                    transform_rect(
                        entry.outer_goal,
                        entry.content,
                        entry.visual.unwrap_or(entry.content),
                    ),
                    scale,
                )
            } else {
                entry
                    .visual
                    .map_or(content_phys, |visual| phys_rect(visual, scale))
            };
            (spec.clone(), sil)
        });
        let gpu_border = entry.gpu_border.as_ref().map(|spec| {
            let dst = if spec.include_titlebar {
                phys_rect(
                    transform_rect(
                        entry.outer_goal,
                        entry.content,
                        entry.visual.unwrap_or(entry.content),
                    ),
                    scale,
                )
            } else {
                entry
                    .visual
                    .map_or(content_phys, |visual| phys_rect(visual, scale))
            };
            (spec.clone(), dst)
        });
        let dim = if entry.dim_alpha > 0.001 {
            let dst = phys_rect(
                transform_rect(
                    entry.outer_goal,
                    entry.content,
                    entry.visual.unwrap_or(entry.content),
                ),
                scale,
            );
            dim_buffer
                .as_ref()
                .and_then(|buffer| dim_veil_element(renderer, buffer, dst, scale))
                .map(|element| (element, entry.outer_radii, entry.dim_alpha))
        } else {
            None
        };
        draws.push(WindowDraw {
            elements,
            shadow,
            gpu_shadow,
            gpu_border,
            dim,
            margins: visible_margins(&entry.window, entry.content.size),
            natural_visual: entry.natural_visual,
            radii: entry.radii,
            content_alpha: entry.content_alpha,
            popup_alpha: entry.popup_alpha,
            content_phys: entry
                .visual
                .map_or(content_phys, |visual| phys_rect(visual, scale)),
            transform,
            popup_elements,
            titlebar,
            border,
        });
    }

    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];
    let mut framebuffer = renderer.bind(target)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => return Err(err.into()),
        }
    };
    for draw in &draws {
        if draw.content_alpha <= 0.001 {
            continue;
        }
        frame.set_content_alpha(draw.content_alpha);
        if let Some((spec, sil)) = &draw.gpu_shadow {
            if let Err(err) = draw_gpu_shadow(&mut frame, spec, *sil, scale, draw.content_alpha) {
                tracing::warn!(?err, "gpu shadow draw failed; skipping shadow");
            }
        } else if let Some(shadow) = &draw.shadow {
            draw_element_scaled(&mut frame, shadow, &full, scale, None, draw.transform)?;
        }
        let clip_rect = {
            let (ml, mt, mr, mb) = draw.margins;
            let (rx, ry) = if draw.natural_visual {
                (1.0, 1.0)
            } else if let Some((src_rect, dst_rect)) = draw.transform {
                (
                    f64::from(dst_rect.size.w) / f64::from(src_rect.size.w.max(1)),
                    f64::from(dst_rect.size.h) / f64::from(src_rect.size.h.max(1)),
                )
            } else {
                (1.0, 1.0)
            };
            let inset_x = |v: i32| (f64::from(v) * scale * rx).round() as i32;
            let inset_y = |v: i32| (f64::from(v) * scale * ry).round() as i32;
            Rectangle::new(
                (
                    draw.content_phys.loc.x + inset_x(ml),
                    draw.content_phys.loc.y + inset_y(mt),
                )
                    .into(),
                (
                    (draw.content_phys.size.w - inset_x(ml + mr)).max(1),
                    (draw.content_phys.size.h - inset_y(mt + mb)).max(1),
                )
                    .into(),
            )
        };
        for element in &draw.elements {
            draw_content_element(
                &mut frame,
                element,
                scale,
                clip_rect,
                draw.radii,
                draw.transform,
                draw.natural_visual,
            )?;
        }
        frame.set_corner_radii([0.0; 4]);
        if let Some(titlebar) = &draw.titlebar {
            draw_element(&mut frame, titlebar, &full, scale, None)?;
        }
        if let Some((spec, dst)) = &draw.gpu_border {
            if let Err(err) = draw_gpu_border(&mut frame, spec, *dst, scale, draw.content_alpha) {
                tracing::warn!(?err, "gpu border draw failed; skipping border");
            }
        } else if let Some(border) = &draw.border {
            draw_element(&mut frame, border, &full, scale, None)?;
        }
        // Dim veil: black overlay over content + chrome (popups stay
        // undimmed, like the window's own transient UI).
        if let Some((element, radii, alpha)) = &draw.dim {
            draw_dim_veil(&mut frame, element, *radii, *alpha, scale, &full)?;
        }
        // Popups render last within the window: above its own chrome,
        // at animation alpha without the mapped client opacity.
        frame.set_content_alpha(draw.popup_alpha);
        for element in &draw.popup_elements {
            draw_element(&mut frame, element, &full, scale, None)?;
        }
        frame.set_content_alpha(1.0);
    }
    let _sync = frame.finish()?;
    let _deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    Ok(())
}

/// Draws only the configuration error card above windows. Per-window
/// titlebars/borders are drawn interleaved in stack order by
/// draw_windows/draw_windows_local_blur.
pub fn draw_chrome(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
) -> anyhow::Result<()> {
    let Some(element) = error_card_element(renderer, state, scale) else {
        return Ok(());
    };
    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];
    let mut framebuffer = renderer.bind(target)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => return Err(err.into()),
        }
    };
    draw_element(&mut frame, &element, &full, scale, None)?;
    let _sync = frame.finish()?;
    Ok(())
}

/// Draws a full-output backdrop texture without clearing.
#[allow(dead_code)] // Kept as a reusable backdrop pass.
pub fn draw_backdrop(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    texture: &glint::vulkan::VulkanTexture,
) -> anyhow::Result<()> {
    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];
    let mut framebuffer = renderer.bind(target)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => return Err(err.into()),
        }
    };
    frame.render_texture_from_to(
        texture,
        Rectangle::<f64, Buffer>::from_size(
            (f64::from(texture.width), f64::from(texture.height)).into(),
        ),
        Rectangle::<i32, Physical>::from_size(size),
        &full,
        &[],
        smithay::utils::Transform::Normal,
        1.0,
    )?;
    let _sync = frame.finish()?;
    let _deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    Ok(())
}

/// Captures the current target into a texture of the same size.
#[allow(dead_code)] // Kept as a reusable target capture helper.
pub fn capture_target(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    destination: &glint::vulkan::VulkanTexture,
) -> anyhow::Result<()> {
    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let mut framebuffer = renderer.bind(target)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => return Err(err.into()),
        }
    };
    frame.capture_into(destination, (0, 0).into())?;
    let _sync = frame.finish()?;
    let _deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    Ok(())
}

/// Replaces only the window content areas with a blurred scene snapshot.
///
/// The sharp wallpaper and the blur outside windows are left untouched; each
/// window gets the blurred scene clipped to its content rectangle and is then
/// redrawn with its configured opacity. Borders and titlebars are redrawn by
/// the caller afterwards so the blur never covers chrome.
#[allow(dead_code)] // Kept as the non-local-blur scene pass.
pub fn draw_blurred_windows(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    blurred: &glint::vulkan::VulkanTexture,
) -> anyhow::Result<()> {
    struct Entry {
        elements: Vec<
            <smithay::desktop::Window as smithay::backend::renderer::element::AsRenderElements<
                glint::vulkan::NativeRenderer,
            >>::RenderElement,
        >,
        content: Rectangle<i32, smithay::utils::Logical>,
        outer: Rectangle<i32, smithay::utils::Logical>,
        content_radii: [f32; 4],
        outer_radii: [f32; 4],
        alpha: f32,
    }

    let settings = state.settings.clone();
    let focused = state.focused.clone();
    let mut entries = Vec::new();
    for window in state.space.elements() {
        let Some(location) = state.space.element_location(window) else {
            continue;
        };
        let Some(view) = state
            .views
            .iter()
            .find(|view| view.clients.iter().any(|client| &client.window == window))
        else {
            continue;
        };
        let Some(client) = view.clients.iter().find(|client| &client.window == window) else {
            continue;
        };
        if client.closing_since.is_some() {
            continue;
        }
        let Some(frame) = client.frame.as_ref() else {
            continue;
        };
        if !window_has_buffer(window) {
            continue;
        }
        let is_focused = focused.as_ref() == Some(window);
        let effective = crate::decor::effective(&settings, client, is_focused);
        let mut content_radii = [effective.radius.max(0) as f32; 4];
        let mut outer_radii = [effective.radius.max(0) as f32; 4];
        if client.titlebar_visible && frame.bar.is_some() && settings.titlebar.attached {
            let (eff_top, eff_bottom) = settings.titlebar_effective_radii();
            content_radii[0] = eff_bottom;
            content_radii[1] = eff_bottom;
            outer_radii[0] = eff_top;
            outer_radii[1] = eff_top;
        }
        let alpha = if is_focused {
            settings.appearance.active_opacity
        } else {
            settings.appearance.inactive_opacity
        } * effective.opacity;
        let mut elements =
            window.render_elements(renderer, location.to_physical(1), Scale::from(1.0), 1.0);
        elements.reverse();
        entries.push(Entry {
            elements,
            content: frame.content,
            outer: frame.outer(),
            content_radii,
            outer_radii,
            alpha: alpha.clamp(0.0, 1.0),
        });
    }

    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];
    // The blur may be at a reduced resolution; map the target rectangle back
    // into the blurred texture's coordinate space.
    let blur_scale_x = f64::from(blurred.width) / f64::from(target.width.max(1));
    let blur_scale_y = f64::from(blurred.height) / f64::from(target.height.max(1));
    let mut framebuffer = renderer.bind(target)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => return Err(err.into()),
        }
    };
    for entry in &entries {
        let source = Rectangle::<f64, Buffer>::new(
            (
                f64::from(entry.outer.loc.x) * blur_scale_x,
                f64::from(entry.outer.loc.y) * blur_scale_y,
            )
                .into(),
            (
                f64::from(entry.outer.size.w) * blur_scale_x,
                f64::from(entry.outer.size.h) * blur_scale_y,
            )
                .into(),
        );
        let destination = Rectangle::<i32, Physical>::new(
            entry.outer.loc.to_physical(1),
            entry.outer.size.to_physical(1),
        );
        frame.set_corner_radii(entry.outer_radii);
        frame.render_texture_from_to(
            blurred,
            source,
            destination,
            &full,
            &[],
            smithay::utils::Transform::Normal,
            1.0,
        )?;
        frame.set_content_alpha(entry.alpha);
        frame.set_corner_radii(entry.content_radii);
        for element in &entry.elements {
            draw_element(&mut frame, element, &full, 1.0, None)?;
        }
        frame.set_content_alpha(1.0);
        frame.set_corner_radii([0.0; 4]);
    }
    let _sync = frame.finish()?;
    let _deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    Ok(())
}

/// Captures a region of the current target into a same-sized texture.
pub fn capture_target_region(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    destination: &glint::vulkan::VulkanTexture,
    origin: smithay::utils::Point<i32, smithay::utils::Buffer>,
) -> anyhow::Result<()> {
    // Short busy deadline: sleeping here for seconds blocks input
    // processing on the main thread. Failing fast lets the caller draw
    // without this capture and retry on the next frame.
    capture_target_region_deadline(
        renderer,
        target,
        destination,
        origin,
        std::time::Duration::from_millis(50),
    )
}

/// `capture_target_region` with an explicit busy deadline. Per-entry
/// backdrop patches pass 2ms: when the renderer is backpressured the
/// patch is skipped this frame (the window draws over the sharp
/// scene beneath it for one present) instead of stalling input
/// processing in 1ms sleep polls — with several entries per present
/// the 50ms budget multiplied into the dominant resize-frame cost.
fn capture_target_region_deadline(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    destination: &glint::vulkan::VulkanTexture,
    origin: smithay::utils::Point<i32, smithay::utils::Buffer>,
    busy_budget: std::time::Duration,
) -> anyhow::Result<()> {
    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let mut framebuffer = renderer.bind(target)?;
    let deadline = std::time::Instant::now() + busy_budget;
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => return Err(err.into()),
        }
    };
    if let Err(err) = frame.capture_into(destination, origin) {
        // Finish rather than abandon the frame: dropping an unfinished
        // VulkanFrame blocks in its fence wait and stalls later renders.
        let _ = frame.finish();
        return Err(err.into());
    }
    // No CPU wait after the capture: every consumer (blur chain,
    // snapshot, genie bake) runs in a later submission on the same
    // queue and the renderer emits cross-submission barriers for
    // captured textures. The sleep-poll wait here serialized the
    // whole blur pipeline and was the dominant blur cost.
    let _sync = frame.finish()?;
    Ok(())
}

/// Captures a live target region and blurs it screen-space. Used by
/// animating glass (closing ghosts, genie) so the backdrop under a moving
/// or folding sheet tracks the real scene instead of a start-frame crop.
pub(crate) fn live_blur_region(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    rect: Rectangle<i32, Physical>,
    blur: &mut glint::vulkan::NativeBlur,
    settings: &crate::settings::Settings,
) -> Option<glint::vulkan::VulkanTexture> {
    if rect.size.w <= 0 || rect.size.h <= 0 {
        return None;
    }
    let format = target.format().unwrap_or(Fourcc::Abgr8888);
    let capture_size: smithay::utils::Size<i32, Buffer> = (rect.size.w, rect.size.h).into();
    let capture = renderer.create_buffer(format, capture_size).ok()?;
    if capture_target_region_deadline(
        renderer,
        target,
        &capture,
        (rect.loc.x, rect.loc.y).into(),
        std::time::Duration::from_millis(2),
    )
    .is_err()
    {
        return None;
    }
    let options = glint::vulkan::BlurOptions {
        passes: settings.effects.blur_passes,
        offset: settings.effects.blur_radius,
        downsample: settings.effects.blur_downsample,
        noise: settings.effects.blur_noise,
        noise_mono: settings.effects.blur_noise_mono,
    };
    match blur.render(renderer, &capture, options) {
        Ok((output, _sync)) => {
            renderer.recycle_offscreen(capture);
            Some(output)
        }
        Err(err) => {
            tracing::warn!(?err, "live backdrop blur failed");
            None
        }
    }
}

/// Copies the full current target into a reusable snapshot texture
/// (created/resized on demand) and returns it mutably. Xray blur
/// samples this snapshot: callers snapshot after the bands below
/// the consumer (Background for Bottom layers, Background+Bottom
/// for windows/Top) so the shell's wallpaper layer — the lowest
/// real content in the stack — is the blur source, never windows
/// above it and never a compositor-side builtin wallpaper.
pub fn snapshot_xray_source<'a>(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    slot: &'a mut Option<glint::vulkan::VulkanTexture>,
) -> Option<&'a mut glint::vulkan::VulkanTexture> {
    let size: smithay::utils::Size<i32, Buffer> =
        (target.width as i32, target.height as i32).into();
    let needs_new = slot
        .as_ref()
        .is_none_or(|tex| tex.width != target.width || tex.height != target.height);
    if needs_new {
        let format = target.format().unwrap_or(Fourcc::Abgr8888);
        *slot = renderer.create_exact_frame_target(format, size).ok();
    }
    let dst = slot.as_ref()?;
    capture_target_region_deadline(
        renderer,
        target,
        dst,
        (0, 0).into(),
        std::time::Duration::from_millis(50),
    )
    .ok()?;
    slot.as_mut()
}


/// GPU drop shadow via the vendored analytic shadow shader: canvas
/// rect expanded by the blur support, silhouette + hole (single
/// rect; GPU path is only taken when client margins are zero so
/// the hole is exact) in dst-local physical pixels.
pub(crate) fn draw_gpu_shadow(
    frame: &mut glint::vulkan::NativeFrame<'_>,
    spec: &crate::decor::GpuShadowSpec,
    sil: Rectangle<i32, Physical>,
    scale: f64,
    alpha: f32,
) -> Result<(), glint::vulkan::NativeError> {
    let s = scale as f32;
    let sigma = (spec.blur * s).max(0.0);
    let ox = spec.offset_x * s;
    let oy = spec.offset_y * s;
    let support = (4.0 * sigma).ceil() as i32 + 2;
    let left = support + (-ox).max(0.0).ceil() as i32;
    let right = support + ox.max(0.0).ceil() as i32;
    let top = support + (-oy).max(0.0).ceil() as i32;
    let bottom = support + oy.max(0.0).ceil() as i32;
    let canvas = Rectangle::new(
        (sil.loc.x - left, sil.loc.y - top).into(),
        (
            (sil.size.w + left + right).max(1),
            (sil.size.h + top + bottom).max(1),
        )
            .into(),
    );
    let mut pc = glint::vulkan::ShadowPushConstants {
        matrix: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        color: [0.0; 4],
        corner_radius: [0.0; 4],
        window_radius: [0.0; 4],
        coords_bounds: [0.0; 4],
        geometry: [0.0; 4],
        window_geometry: [0.0; 4],
        params: [0.0; 4],
    };
    pc.color = [spec.color[0], spec.color[1], spec.color[2], 1.0];
    pc.corner_radius = spec.radii.map(|r| r * s);
    pc.window_radius = spec.radii.map(|r| r * s);
    pc.coords_bounds = [0.0, 0.0, canvas.size.w as f32, canvas.size.h as f32];
    pc.geometry = [
        left as f32 + ox,
        top as f32 + oy,
        sil.size.w as f32,
        sil.size.h as f32,
    ];
    // Hole at the window's real silhouette, NOT at the offset shadow
    // ring: shifting the hole with the drop left a dark slab visible
    // through translucent windows and outside the frame. The shadow
    // mass is still the filled silhouette; the hole just keeps it
    // outside the window itself.
    pc.window_geometry = [
        left as f32,
        top as f32,
        sil.size.w as f32,
        sil.size.h as f32,
    ];
    pc.window_radius = spec.radii.map(|r| r * s);
    pc.params = [sigma, 1.0, spec.opacity * alpha, 0.0];
    frame.draw_shadow_direct(canvas, &[Rectangle::from_size(canvas.size)], pc)
}

/// GPU border via the vendored gradient/rounding shader. Gradient
/// position is matched to the CPU raster (`decor::gradient_color`):
/// shader rotation by `angle` makes the sample's x-axis the CPU
/// gradient direction, and offset/vector normalize it identically.
pub(crate) fn draw_gpu_border(
    frame: &mut glint::vulkan::NativeFrame<'_>,
    spec: &crate::decor::GpuBorderSpec,
    dst: Rectangle<i32, Physical>,
    scale: f64,
    alpha: f32,
) -> Result<(), glint::vulkan::NativeError> {
    let s = scale as f32;
    let geo_w = dst.size.w as f32;
    let geo_h = dst.size.h as f32;
    let angle_rad = spec.angle.to_radians();
    let extent = (geo_w * 0.5 * angle_rad.cos().abs() + geo_h * 0.5 * angle_rad.sin().abs())
        .max(0.0001);
    let mut pc = glint::vulkan::BorderPushConstants::default();
    pc.color_from = [spec.color_from[0], spec.color_from[1], spec.color_from[2], 1.0];
    pc.color_to = [spec.color_to[0], spec.color_to[1], spec.color_to[2], 1.0];
    pc.outer_radius = spec.radii.map(|r| r * s);
    pc.geo_size = [geo_w, geo_h];
    pc.grad_offset = [extent - geo_w * 0.5, 0.0];
    pc.grad_vec = [2.0 * extent, 0.0];
    pc.colorspace = 0.0;
    pc.hue_interpolation = 0.0;
    pc.grad_width = geo_w;
    pc.border_width = spec.width * s;
    pc.alpha = spec.opacity * alpha;
    pc.scale = 1.0;
    pc.rotation_angle = spec.angle;
    pc.rounding_power = 2.0;
    // Vertex shader interpolates uv from geo_bounds; frag multiplies
    // uv by geo_size, so bounds must be normalized (not pixels).
    pc.geo_bounds = [0.0, 0.0, 1.0, 1.0];
    frame.draw_border_direct(dst, &[Rectangle::from_size(dst.size)], pc)
}

/// Which lower bands a shared xray blur source contains.
pub enum XrayCut {
    /// Only the Background band has drawn (source for Bottom-layer
    /// glass).
    BackgroundOnly,
    /// Background and Bottom have drawn (source for windows and
    /// Top/Overlay glass).
    #[allow(dead_code)]
    BackgroundAndBottom,
}

/// Refreshes and returns the shared xray blur source `(blurred,
/// sharp)` for `cut`. The full-frame snapshot is blurred exactly once
/// per lower-band content change (keyed on the band epochs) and every
/// consumer samples it at its own rect — windows and layer glass
/// alike — so xray costs one blur per wallpaper commit instead of
/// one per window per frame.
#[allow(clippy::type_complexity)]
pub fn refresh_xray_blur(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    blur: &mut glint::vulkan::NativeBlur,
    _cut: XrayCut,
) -> Option<(glint::vulkan::VulkanTexture, glint::vulkan::VulkanTexture)> {
    // Xray means "the wallpaper only": the snapshot is taken after the
    // Background band and nothing else, so desktop widgets (Bottom)
    // never leak into window or glass frost. The blur is static —
    // rebuilt at most once every ten seconds — so a frozen wallpaper
    // costs nothing per frame and animated wallpaper content does not
    // churn the GPU.
    const REFRESH: std::time::Duration = std::time::Duration::from_secs(10);
    let key = {
        let fx = &state.settings.effects;
        (
            fx.blur_passes,
            fx.blur_radius,
            fx.blur_downsample,
            fx.blur_noise.to_bits(),
            fx.blur_noise_mono,
        )
    };
    let due = state
        .xray_refreshed_at
        .is_none_or(|at| at.elapsed() >= REFRESH);
    if let Some((_, cached_key, blurred, sharp)) = state.xray_blur_bg.as_ref() {
        let size_ok = blurred.width == target.width && blurred.height == target.height;
        if !due && *cached_key == key && size_ok {
            return Some((blurred.clone(), sharp.clone()));
        }
    }
    let mut sharp_holder = state
        .xray_blur_bg
        .as_ref()
        .map(|(_, _, _, sharp)| sharp.clone());
    let sharp = snapshot_xray_source(renderer, target, &mut sharp_holder)?.clone();
    let fx = &state.settings.effects;
    let options = glint::vulkan::BlurOptions {
        passes: fx.blur_passes,
        offset: fx.blur_radius,
        downsample: fx.blur_downsample,
        noise: fx.blur_noise,
        noise_mono: fx.blur_noise_mono,
    };
    let (blurred, _sync) = blur.render(renderer, &sharp, options).ok()?;
    state.xray_blur_bg = Some((0, key, blurred.clone(), sharp.clone()));
    state.xray_blur_full = None;
    state.xray_refreshed_at = Some(std::time::Instant::now());
    Some((blurred, sharp))
}

/// Draws windows with a blurred backdrop captured *before* each window.
///
/// `xray_pair` selects xray mode: the shared `(blurred, sharp)`
/// full-frame textures the backend refreshes on lower-band layer
/// commits (see [`refresh_xray_blur`]) — windows sample the blurred
/// one at their own rect, screen-space registered, so windows never
/// leak into another window's frost and no per-window capture or
/// blur chain runs. Otherwise the current target region
/// blurred from the sharp snapshot taken after the below-window
/// behind the window is captured and blurred, so the blur contains
/// the wallpaper and every window below the current one, never the
/// window itself.
/// The blurred patch is clipped to the window outer rectangle, titlebar
/// included, and drawn behind the client surface.
pub fn draw_overlay_windows_blur(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    xray_pair: Option<&(glint::vulkan::VulkanTexture, glint::vulkan::VulkanTexture)>,
    blur: &mut glint::vulkan::NativeBlur,
    scale: f64,
    now: std::time::Instant,
) -> anyhow::Result<()> {
    let prev = WINDOW_DRAW_PASS.with(|c| c.replace(WindowDrawPass::Overlay));
    let result = draw_windows_local_blur(renderer, target, state, xray_pair, blur, scale, now);
    WINDOW_DRAW_PASS.with(|c| c.set(prev));
    result
}

/// Fullscreen windows (and OR X11 menus) drawn between the Top and
/// Overlay layer bands. Uses the same local-blur path as the main pass.
pub fn draw_fullscreen_windows_blur(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    xray_pair: Option<&(glint::vulkan::VulkanTexture, glint::vulkan::VulkanTexture)>,
    blur: &mut glint::vulkan::NativeBlur,
    scale: f64,
    now: std::time::Instant,
) -> anyhow::Result<()> {
    let prev = WINDOW_DRAW_PASS.with(|c| c.replace(WindowDrawPass::Fullscreen));
    let result = draw_windows_local_blur(renderer, target, state, xray_pair, blur, scale, now);
    WINDOW_DRAW_PASS.with(|c| c.set(prev));
    result
}

pub fn draw_windows_local_blur(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    xray_pair: Option<&(glint::vulkan::VulkanTexture, glint::vulkan::VulkanTexture)>,
    blur: &mut glint::vulkan::NativeBlur,
    scale: f64,
    now: std::time::Instant,
) -> anyhow::Result<()> {
    let _guest_skip = begin_draw_pass(state, now);
    // Lazily created 1x1 black buffer for dim veils (cached on the
    // state once built; kept local because entry building holds a
    // shared borrow of `state.settings`).
    let mut dim_buffer_local: Option<
        smithay::backend::renderer::element::memory::MemoryRenderBuffer,
    > = None;
    // The primary pass owns the retry deadline: an earlier failed
    // backdrop capture must be retried even when nothing else dirties
    // the desktop. The overlay pass runs after it in the same present
    // and would otherwise clear a failure recorded by the primary pass.
    if matches!(
        WINDOW_DRAW_PASS.with(|c| c.get()),
        WindowDrawPass::Normal | WindowDrawPass::All
    ) {
        state.backdrop_retry_at = None;
    }
    struct Entry {
        elements: Vec<
            <smithay::desktop::Window as smithay::backend::renderer::element::AsRenderElements<
                glint::vulkan::NativeRenderer,
            >>::RenderElement,
        >,
        shadow: Option<MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>>,
        gpu_shadow: Option<crate::decor::GpuShadowSpec>,
        gpu_border: Option<crate::decor::GpuBorderSpec>,
        #[allow(dead_code)]
        outer: Rectangle<i32, smithay::utils::Logical>,
        margins: (i32, i32, i32, i32),
        outer_phys: Rectangle<i32, Physical>,
        content_phys: Rectangle<i32, Physical>,
        visual_phys: Option<Rectangle<i32, Physical>>,
        natural_visual: bool,
        /// Content->visual remap for draw_element_scaled: the maximize
        /// visual when animating (unused; entries are skipped then), or
        /// the resize-transition stretch (buffer geometry rect -> frame
        /// content rect) while the committed buffer lags the frame size.
        content_transform: Option<(Rectangle<i32, Physical>, Rectangle<i32, Physical>)>,
        popup_elements: Vec<
            smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
                glint::vulkan::NativeRenderer,
            >,
        >,
        titlebar: Option<MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>>,
        border: Option<MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>>,
        game: bool,
        content_radii: [f32; 4],
        outer_radii: [f32; 4],
        alpha: f32,
        patch_alpha: f32,
        /// Dim veil element + alpha (black overlay, not transparency).
        dim: Option<(MemoryRenderBufferRenderElement<glint::vulkan::NativeRenderer>, f32)>,
        id: u64,
        opaque: bool,
    }

    if !pass_has_windows(
        state,
        WINDOW_DRAW_PASS.with(|c| c.get()),
        true,
    ) {
        return Ok(());
    }
    let focused = state.focused.clone();
    refresh_shadows_gated(
        &mut state.views,
        &state.settings,
        &state.focused,
        state.settings_fp,
        state.edge_resize_active,
    );
    // Titlebar/border caches refresh here so per-window chrome below
    // draws in stack order (background chrome must not cover foreground
    // windows).
    refresh_window_chrome(state, Some(renderer));
    let settings = &state.settings;
    {
        let bar_h = state.titlebar_style.height;
        let bar_pos = state.titlebar_style.position;
        let pointer = state.chrome_pointer_location();
        for view in &mut state.views {
            for client in &mut view.clients {
        // The genie window is drawn as a warped sheet in the window
        // plane; drawing it live here too left its un-warped shadow (and
        // titlebar) as a rectangle behind the fold.
        if state
            .genie
            .as_ref()
            .is_some_and(|genie| &genie.window == &client.window)
        {
            continue;
        }
                if client.fullscreen {
                    fullscreen_bar_slide(client, pointer, bar_h, bar_pos);
                }
            }
        }
    }

    let mut entries = Vec::new();
    let mut or_entries = Vec::new();
    for window in state.space.elements() {
        let Some(location) = state.space.element_location(window) else {
            continue;
        };
        let client = state
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == window);
        let Some(client) = client else {
            // Unmanaged override-redirect X11 surfaces draw directly, with
            // no chrome/frost, in space stack order.
            let pass = WINDOW_DRAW_PASS.with(|c| c.get());
            if !matches!(pass, WindowDrawPass::Fullscreen | WindowDrawPass::All) {
                continue;
            }
            if !window
                .x11_surface()
                .is_some_and(|surface| surface.is_override_redirect())
                || !window_has_buffer(window)
                || !state.or_window_visible(window)
            {
                continue;
            }
            let bbox = window.bbox();
            let content = Rectangle::new(location + bbox.loc, bbox.size);
            let content_phys = phys_rect(content, scale);
            let (elements, popup_elements) = safe_window_elements(
                renderer,
                window,
                location.to_physical_precise_round(scale),
                scale,
            );
            or_entries.push(Entry {
                elements,
                shadow: None,
                gpu_shadow: None,
                gpu_border: None,
                outer: content,
                margins: (0, 0, 0, 0),
                outer_phys: content_phys,
                content_phys,
                visual_phys: None,
                natural_visual: true,
                content_transform: None,
                popup_elements,
                titlebar: None,
                border: None,
                game: false,
                content_radii: [0.0; 4],
                outer_radii: [0.0; 4],
                alpha: 1.0,
                patch_alpha: 1.0,
                dim: None,
                id: 0,
                opaque: true,
            });
            continue;
        };
        if state.genie.as_ref().is_some_and(|g| &g.window == window) {
            continue;
        }
        if client.closing_since.is_some() {
            continue;
        }
        let Some(frame) = client.frame.as_ref() else {
            continue;
        };
        let pass = WINDOW_DRAW_PASS.with(|c| c.get());
        if !window_pass_allows(pass, client.overlay, client.fullscreen) {
            continue;
        }
        if !window_has_buffer(window) {
            continue;
        }
        let is_focused = focused.as_ref() == Some(window);
        let (eff_radius, eff_opacity, eff_game) =
            crate::decor::effective_light(settings, client);
        let attached_bar =
            client.titlebar_visible && frame.bar.is_some() && settings.titlebar.attached;
        let base_alpha = if is_focused {
            settings.appearance.active_opacity
        } else {
            settings.appearance.inactive_opacity
        };
        let open_alpha = crate::state::open_animation_alpha(client, settings, now);
        let fs_alpha = client.fs_since.map_or(1.0, |since| {
            leaf_fade_factor(state, crate::anim_tree::Leaf::FadeIn, since, now)
        });
        let trans_alpha = transition_alpha(state.workspace_transition.as_ref(), client.tags);
        let alpha =
            (base_alpha * eff_opacity * open_alpha * fs_alpha * trans_alpha).clamp(0.0, 1.0);
        // The frost patch is not the client's transparency: mapped
        // opacity must not dilute it, or the sharp scene below
        // leaks through the glass. Only animation fades apply.
        let patch_alpha = (base_alpha * open_alpha * fs_alpha * trans_alpha).clamp(0.0, 1.0);
        let dim_alpha = (settings.effects.dim_amount
            * crate::state::dim_progress(client, settings, now)
            * open_alpha
            * fs_alpha
            * trans_alpha
            * if eff_game { 0.0 } else { 1.0 })
            .clamp(0.0, 1.0);
        let max_visual = crate::state::maximize_progress(client, settings, now)
            .map(|(_, rect)| rect);
        let visual = max_visual.or_else(|| {
                let scale_factor = crate::state::open_animation_scale(client, settings, now);
                (scale_factor < 0.999)
                    .then(|| scaled_center_outer(frame.content, frame.outer(), scale_factor))
            });
        let elements_started = std::time::Instant::now();
        let (elements, popup_elements) =
            safe_window_elements(renderer, window, location.to_physical_precise_round(scale), scale);
        if elements_started.elapsed() > std::time::Duration::from_millis(50) {
            tracing::warn!(elapsed = ?elements_started.elapsed(), "slow render_elements");
        }
        let gpu_shadow = crate::decor::gpu_shadow_spec(settings, client, is_focused);
        let gpu_border = crate::decor::gpu_border_spec(settings, client, is_focused);
        let shadow = if gpu_shadow.is_some() {
            None
        } else {
            client.shadow.as_ref().and_then(|shadow| {
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                {
                    let p: Point<i32, Physical> =
                        smithay::utils::Point::<i32, smithay::utils::Logical>::from((
                            frame.content.loc.x + shadow.offset.x,
                            frame.content.loc.y + shadow.offset.y,
                        ))
                        .to_physical_precise_round(scale);
                    Point::<f64, Physical>::from((f64::from(p.x), f64::from(p.y)))
                },
                &shadow.buffer,
                None,
                None,
                Some(smithay::utils::Size::<i32, smithay::utils::Logical>::from((
                    (shadow.size.w + frame.content.size.w - shadow.built_content.w).max(1),
                    (shadow.size.h + frame.content.size.h - shadow.built_content.h).max(1),
                ))),
                Kind::Unspecified,
            )
            .ok()
            })
        };
        let titlebar = client.frame.as_ref().and_then(|frame| {
            let (loc, size) = match frame.bar {
                Some(bar) => match visual {
                    Some(visual) if max_visual.is_some() => {
                        // Maximize is a rect morph, not a uniform pop-in:
                        // keep the bar height fixed and let its width
                        // follow the visual. Scaling height by the width
                        // factor is what vertically stretched the bar.
                        let pad = client.titlebar.pad;
                        let loc = (
                            visual.loc.x + (bar.loc.x - frame.content.loc.x) - pad,
                            visual.loc.y + (bar.loc.y - frame.content.loc.y) - pad,
                        );
                        let size: smithay::utils::Size<i32, smithay::utils::Logical> =
                            Size::from((
                                (visual.size.w + pad * 2).max(1),
                                (bar.size.h + pad * 2).max(1),
                            ));
                        (loc.into(), size)
                    }
                    Some(visual) => {
                        // Open pop-in is a uniform scale; the bar's
                        // width/height follow the same factor.
                        let f = f64::from(visual.size.w)
                            / f64::from(frame.content.size.w.max(1));
                        let pad = client.titlebar.pad;
                        let loc = (
                            (f64::from(visual.loc.x)
                                + (f64::from(bar.loc.x - frame.content.loc.x) - f64::from(pad)) * f)
                                .round() as i32,
                            (f64::from(visual.loc.y)
                                + (f64::from(bar.loc.y - frame.content.loc.y) - f64::from(pad)) * f)
                                .round() as i32,
                        );
                        let size: smithay::utils::Size<i32, smithay::utils::Logical> =
                            Size::from((
                                ((f64::from(bar.size.w) + f64::from(pad * 2)) * f)
                                    .max(1.0)
                                    .round() as i32,
                                ((f64::from(bar.size.h) + f64::from(pad * 2)) * f)
                                    .max(1.0)
                                    .round() as i32,
                            ));
                        (loc.into(), size)
                    }
                    None => (
                        client.titlebar.texture_location(bar.loc),
                        Size::from((
                            bar.size.w + client.titlebar.pad * 2,
                            bar.size.h + client.titlebar.pad * 2,
                        )),
                    ),
                },
                None if client.fullscreen && client.titlebar_visible => {
                    let bar_h = settings.titlebar.height.max(1);
                    let y = if settings.titlebar.position.is_bottom() {
                        if client.fs_bar_slide >= bar_h {
                            return None;
                        }
                        frame.content.loc.y + frame.content.size.h - bar_h + client.fs_bar_slide
                            - client.titlebar.pad
                    } else {
                        if client.fs_bar_slide <= -bar_h {
                            return None;
                        }
                        frame.content.loc.y + client.fs_bar_slide - client.titlebar.pad
                    };
                    (
                        smithay::utils::Point::from((frame.content.loc.x - client.titlebar.pad, y)),
                        Size::from((
                            frame.content.size.w.max(1) + client.titlebar.pad * 2,
                            bar_h + client.titlebar.pad * 2,
                        )),
                    )
                }
                None => return None,
            };
            titlebar_element(
                renderer,
                &client.titlebar.buffer,
                loc,
                smithay::utils::Size::<i32, Buffer>::from((size.w, size.h)),
                client.titlebar.texture_size(),
                scale,
            )
        });
        let border = if gpu_border.is_some() {
            None
        } else {
            client
                .border
                .as_ref()
                .and_then(|border| border_element(renderer, visual.unwrap_or(frame.content), border, scale))
        };
        let outer = visual.map_or_else(
            || frame.outer(),
            |visual| transform_rect(frame.outer(), frame.content, visual),
        );
        let outer_phys = phys_rect(outer, scale);
        let dim = if dim_alpha > 0.001 {
            if dim_buffer_local.is_none() {
                let buffer =
                    smithay::backend::renderer::element::memory::MemoryRenderBuffer::from_slice(
                        &[0, 0, 0, 255],
                        Fourcc::Abgr8888,
                        Size::from((1, 1)),
                        1,
                        smithay::utils::Transform::Normal,
                        None,
                    );
                state.dim_overlay_buffer = Some(buffer.clone());
                dim_buffer_local = Some(buffer);
            }
            dim_buffer_local
                .as_ref()
                .and_then(|buffer| dim_veil_element(renderer, buffer, outer_phys, scale))
                .map(|element| (element, dim_alpha))
        } else {
            None
        };
        // Full-coverage opaque region (corner+center samples)? Apps
        // with opaque content set one (GTK/Qt); anything else keeps
        // the blurred backdrop patch.
        // A translucent terminal advertises an opaque region but its
        // buffer carries alpha; don't skip the frost behind it.
        // Sample inset pixels (w-1/h-1): a region covering the full
        // surface does not contain (w, h), so the old corner check
        // rejected exact regions; Chromium instead advertises a region
        // a pixel larger than the visible content, and (w, h) then
        // fell inside, marking the whole window opaque.
        let (_, force_app_id) = crate::state::window_title(window);
        let force_frost = force_app_id.eq_ignore_ascii_case("com.mitchellh.ghostty")
            || settings
                .appearance
                .window_opacity
                .get(&force_app_id)
                .is_some_and(|v| *v < 0.999);
        // Fullscreen clients (games, video players) are opaque even when
        // they do not advertise _NET_WM_OPAQUE_REGION / a Wayland opaque
        // region; X11 games commonly omit it, and frost-capturing a full
        // 1080p+ backdrop every frame starves the game.
        let fullscreen_opaque = client.fullscreen && !force_frost && alpha > 0.999;
        let opaque = fullscreen_opaque
            || (alpha > 0.999
                && !eff_game
                && !force_frost
                && crate::state::window_root_surface(window).is_some_and(|surface| {
                smithay::wayland::compositor::with_states(&surface, |states| {
                    let mut guard = states
                        .cached_state
                        .get::<smithay::wayland::compositor::SurfaceAttributes>();
                    let attrs = guard.current();
                    attrs.opaque_region.as_ref().is_some_and(|region| {
                        let (w, h) = (frame.content.size.w, frame.content.size.h);
                        if w <= 0 || h <= 0 {
                            return false;
                        }
                        [
                            (0, 0),
                            (w - 1, 0),
                            (0, h - 1),
                            (w - 1, h - 1),
                            (w / 2, h / 2),
                        ]
                        .iter()
                        .all(|&p| region.contains(p))
                    })
                })
            }));
        // Resize transition stretch (see draw_windows): while the
        // committed buffer geometry still has the previous size, remap
        // it onto the frame content rect so the single content draw
        // covers the whole window instead of leaving strips to the
        // patch/retained pixels.
        let plan_margins = visible_margins(window, frame.content.size);
        let content_phys = phys_rect(frame.content, scale);
        let visual_phys = visual.map(|rect| phys_rect(rect, scale));
        let (content_transform, natural_visual, plan_buffer_geo) = {
            let g = crate::state::toplevel_geometry(&window);
            let a: Point<i32, Physical> = g.loc.to_physical_precise_round(scale);
            let b: Point<i32, Physical> = (g.loc + g.size).to_physical_precise_round(scale);
            let buffer_geo = Size::from(((b.x - a.x).max(1), (b.y - a.y).max(1)));
            let buffer_settled = crate::window_frame::buffer_matches_target(
                buffer_geo,
                content_phys.size,
                scale,
            );
            let src_rect = if !buffer_settled
                && buffer_geo.w > 0
                && buffer_geo.h > 0
                && content_phys.size.w > 0
                && content_phys.size.h > 0
            {
                // See draw_windows: source origin stays at the visible
                // content rect so the element's (content - inset) origin
                // preserves window_inset instead of dropping it.
                content_transform_source(content_phys, buffer_geo)
            } else {
                content_phys
            };
            // Natural once the committed buffer matches the goal's
            // visible (margin-inset) size. Comparing against the
            // margin-inclusive size never matched CSD clients.
            let visible_phys_size = |rect: Rectangle<i32, smithay::utils::Logical>| {
                let (ml, mt, mr, mb) = plan_margins;
                phys_rect(
                    Rectangle::new(
                        (rect.loc.x + ml, rect.loc.y + mt).into(),
                        (
                            (rect.size.w - (ml + mr)).max(1),
                            (rect.size.h - (mt + mb)).max(1),
                        )
                            .into(),
                    ),
                    scale,
                )
                .size
            };
            let natural_visual = (max_visual.is_some()
                && crate::window_frame::buffer_matches_target(
                    buffer_geo,
                    visible_phys_size(frame.content),
                    scale,
                ))
                || move_goal_rect(state, client).is_some_and(|goal| {
                    crate::window_frame::buffer_matches_target(
                        buffer_geo,
                        visible_phys_size(goal),
                        scale,
                    )
                });
            let dst_rect = visual_phys.unwrap_or(content_phys);
            // Interactive resize: natural, cropped by the clip; only for
            // the window that owns the grab.
            // Maximize morph: anchored to the visual rect (natural
            // after the goal buffer commits, stretched before it).
            let content_transform = if client.resize_active && visual_phys.is_none() {
                None
            } else if max_visual.is_some() {
                Some((src_rect, visual_phys.unwrap_or(content_phys)))
            } else {
                (src_rect != dst_rect).then_some((src_rect, dst_rect))
            };
            (content_transform, natural_visual, buffer_geo)
        };
                let plan = crate::window_frame::plan_window_frame(&crate::window_frame::FrameInput {
            goal_outer: frame.outer(),
            goal_content: frame.content,
            current_outer: None,
            current_content: visual,
            popin: None,
            buffer_size: plan_buffer_geo,
            content_insets: plan_margins,
            outer_margins: (0, 0, 0, 0),
            scale,
            outer_radii: [eff_radius.max(0) as f32; 4],
            titlebar_radius: settings.titlebar_effective_radii().0,
            titlebar_bottom_radius: settings.titlebar_effective_radii().1,
            alpha,
            stretch_allowed: max_visual.is_none(),
            natural_visual,
            titlebar_present: attached_bar,
            titlebar_attached: settings.titlebar.attached,
            titlebar_position: settings.titlebar.position,
            border_present: client.border.is_some(),
            border_includes_titlebar: settings.appearance.border_include_titlebar,
            shadow_present: client.shadow.is_some(),
        });
        entries.push(Entry {
            elements,
            shadow,
            gpu_shadow,
            gpu_border,
            outer,
            margins: plan_margins,
            content_phys,
            visual_phys,
            natural_visual,
            content_transform,
            popup_elements,
            titlebar,
            border,
            game: eff_game,
            outer_phys,
            content_radii: plan.content_radii,
            outer_radii: plan.outer_radii,
            alpha: plan.alpha,
            patch_alpha,
            dim,
            id: client.id,
            opaque,
        });
    }
    // Override-redirect X11 surfaces always sit above managed windows.
    entries.extend(or_entries);

    let options = glint::vulkan::BlurOptions {
        passes: settings.effects.blur_passes,
        offset: settings.effects.blur_radius,
        downsample: settings.effects.blur_downsample,
        noise: settings.effects.blur_noise,
        noise_mono: settings.effects.blur_noise_mono,
    };
    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];

    // Per-entry below-scene signatures: a window's frost can only
    // contain lower-band layer content and the windows beneath it,
    // so the cache key folds exactly those — the epoch covers the
    // bands, the fold covers the stack (identity, geometry, texture
    // commits). A window's own commits never invalidate its own
    // backdrop; an upper window typing invalidates nothing.
    use smithay::backend::renderer::element::Element as _;
    use std::hash::{Hash as _, Hasher as _};
    let mut below_hasher = std::collections::hash_map::DefaultHasher::new();
    state.xray_epoch_full.hash(&mut below_hasher);
    let fold_entry =
        |hasher: &mut std::collections::hash_map::DefaultHasher, entry: &Entry| {
            entry.id.hash(hasher);
            let outer = entry.outer_phys;
            (outer.loc.x, outer.loc.y, outer.size.w, outer.size.h).hash(hasher);
            for element in entry.elements.iter().chain(entry.popup_elements.iter()) {
                // Commit distance folded like the layer-mask key:
                // stable across counter wrap, cheap.
                let n = element
                    .current_commit()
                    .distance(Some(smithay::backend::renderer::utils::CommitCounter::default()))
                    .unwrap_or(usize::MAX);
                n.hash(hasher);
            }
        };

    // Resolution pass (pure state, no renderer): decide every
    // entry's patch source up front. Fresh captures are DEFERRED —
    // a capture must read the target after every lower entry has
    // drawn, so it can only run between render passes.
    enum PatchPlan {
        /// Below the alpha threshold: not drawn at all.
        Invisible,
        /// Drawn without a frost patch (game mode, opaque, or a
        /// failed capture).
        Bare,
        Ready(glint::vulkan::VulkanTexture, bool, Rectangle<i32, Physical>),
        Fresh {
            capture_rect: Rectangle<i32, Physical>,
            blur_key: (u8, f64, bool, u32, bool),
            below_sig: u64,
        },
    }
    let mut plans: Vec<PatchPlan> = Vec::with_capacity(entries.len());
    let (mut bd_hits, mut bd_misses) = (0u32, 0u32);
    for entry in &entries {
        let below_sig = below_hasher.finish();
        if entry.alpha <= 0.001 {
            fold_entry(&mut below_hasher, entry);
            plans.push(PatchPlan::Invisible);
            continue;
        }
        // Clamp the capture to the target: maximized/fullscreen
        // outers extend past the target (border/shadow), and
        // capture_into rejects out-of-bounds regions.
        let clamped = entry.outer_phys.intersection(Rectangle::from_size(size));
        // An opaque content region only lets us skip the frost patch
        // when nothing translucent or rounded draws over it. A titlebar
        // sits over the top band with its own opacity, and rounded
        // corners blend against the backdrop; skipping the patch in
        // either case leaves the sharp scene behind the glass (the
        // Chromium/Electron titlebar blur loss).
        let frosted_chrome = entry.titlebar.is_some()
            || entry
                .outer_radii
                .iter()
                .chain(entry.content_radii.iter())
                .any(|radius| *radius > 0.0);
        let plan = if entry.game
            || clamped.is_none()
            || (entry.opaque && entry.alpha > 0.999 && !frosted_chrome)
        {
            PatchPlan::Bare
        } else if let Some((blurred, _sharp)) = xray_pair {
            // Xray: sample the shared full-frame blurred wallpaper at
            // this window's rect (screen-space source, scale 1) — no
            // capture, no blur chain, no allocation.
            PatchPlan::Ready(blurred.clone(), false, clamped.unwrap())
        } else {
            // Normal blur. The cache key is the below-scene
            // signature plus the exact rect and blur options: a hit
            // means the frost content is provably unchanged.
            let capture_rect = clamped.unwrap();
            let blur_key = (
                settings.effects.blur_passes,
                settings.effects.blur_radius,
                settings.effects.blur_downsample,
                settings.effects.blur_noise.to_bits(),
                settings.effects.blur_noise_mono,
            );
            let cached = state
                .backdrop_cache
                .get(&entry.id)
                .and_then(|(sig, cached_rect, cached_key, tex, _captured_at)| {
                    (*cached_rect == capture_rect
                        && *cached_key == blur_key
                        && *sig == below_sig)
                        .then(|| tex.clone())
                });
            match cached {
                Some(tex) => {
                    bd_hits += 1;
                    PatchPlan::Ready(tex, true, capture_rect)
                }
                None => {
                    bd_misses += 1;
                    PatchPlan::Fresh {
                        capture_rect,
                        blur_key,
                        below_sig,
                    }
                }
            }
        };
        fold_entry(&mut below_hasher, entry);
        plans.push(plan);
    }

    type PatchTuple = (
        glint::vulkan::VulkanTexture,
        bool,
        Rectangle<i32, Physical>,
    );
    let popup_program = if state.settings.effects.blur_popups {
        if renderer.animation_program_ready(
            glint::vulkan::ProgramType::Close,
            POPUP_MASK_FRAGMENT,
        ) {
            renderer
                .animation_program(glint::vulkan::ProgramType::Close, POPUP_MASK_FRAGMENT)
                .ok()
        } else {
            let _ = renderer.animation_program(
                glint::vulkan::ProgramType::Close,
                POPUP_MASK_FRAGMENT,
            );
            None
        }
    } else {
        None
    };

    struct PopupBlurJob {
        job: glint::vulkan::PreparedBlur,
        capture: glint::vulkan::VulkanTexture,
        dest: Rectangle<i32, Physical>,
        mask: glint::vulkan::VulkanTexture,
        mask_min: (f32, f32),
        mask_max: (f32, f32),
        alpha: f32,
    }

    let full_viewport = Rectangle::from_size(size);
    let draw_entry = |frame: &mut glint::vulkan::NativeFrame<'_>,
                      entry: &Entry,
                      patch: &Option<PatchTuple>,
                      popup_jobs: &mut Vec<Option<PopupBlurJob>>,
                      draw_scale: f64,
                      full_damage: &[Rectangle<i32, Physical>]|
     -> anyhow::Result<()> {
        let entry_started = std::time::Instant::now();
        frame.set_content_alpha(entry.alpha);
        // entry.outer_phys is already visual-mapped at entry build;
        // chrome transforms map goal -> visual exactly once.
        let chrome_transform = entry
            .visual_phys
            .map(|visual| (entry.content_phys, visual));
        if let Some(spec) = &entry.gpu_shadow {
            let sil = if spec.attached {
                entry.outer_phys
            } else {
                entry.visual_phys.unwrap_or(entry.content_phys)
            };
            if let Err(err) = draw_gpu_shadow(frame, spec, sil, draw_scale, entry.alpha) {
                tracing::warn!(?err, "gpu shadow draw failed; skipping shadow");
            }
        } else if let Some(shadow) = &entry.shadow {
            draw_element_scaled(
                frame,
                shadow,
                full_damage,
                draw_scale,
                None,
                chrome_transform,
            )?;
        }
        frame.set_content_alpha(entry.patch_alpha);
        if let Some((texture, captured, patch_dest)) = patch {
            // Two-piece patch: margin-inset main piece (visible-corner
            // arcs) + full-width top band (titlebar top arc at the
            // outer corners). One inset rect put the top arc at the
            // margin corner — square frost seam under the bar on
            // every margin window.
            //
            // `captured` selects the source coordinate space: a
            // window-sized blur capture is capture-relative; the
            // shared full-frame xray texture is screen-space.
            let origin = if *captured {
                (patch_dest.loc.x, patch_dest.loc.y)
            } else {
                (0, 0)
            };
            let (ml, mt, mr, mb) = entry.margins;
            let top_inset = if entry.titlebar.is_some() { 0 } else { mt };
            // Insets scale with the content transform, like the
            // clip rect; unscaled insets seam during flights.
            let (prx, pry) = match entry.visual_phys {
                Some(visual) if !entry.natural_visual => {
                    let src = entry
                        .content_transform
                        .map_or(entry.content_phys.size, |(src, _)| src.size);
                    (
                        f64::from(visual.size.w) / f64::from(src.w.max(1)),
                        f64::from(visual.size.h) / f64::from(src.h.max(1)),
                    )
                }
                _ => (1.0, 1.0),
            };
            let inset_x = |v: i32| (f64::from(v) * draw_scale * prx).round() as i32;
            let inset_y = |v: i32| (f64::from(v) * draw_scale * pry).round() as i32;
            let main_dest = Rectangle::new(
                (
                    patch_dest.loc.x + inset_x(ml),
                    patch_dest.loc.y + inset_y(top_inset),
                )
                    .into(),
                (
                    (patch_dest.size.w - inset_x(ml + mr)).max(1),
                    (patch_dest.size.h - inset_y(top_inset + mb)).max(1),
                )
                    .into(),
            );
            let main_src = Rectangle::<f64, Buffer>::new(
                (
                    f64::from(main_dest.loc.x - origin.0),
                    f64::from(main_dest.loc.y - origin.1),
                )
                    .into(),
                (
                    f64::from(main_dest.size.w),
                    f64::from(main_dest.size.h),
                )
                    .into(),
            );
            // Both pieces share the silhouette's radii. The main
            // piece starts at the same top edge as the band, so
            // leaving its top corners square left frost visible
            // outside the band's rounded arc — the square titlebar
            // halo. Round both; the band's quota is already covered.
            let radii_main = entry.outer_radii;
            frame.set_texture_clip(None);
            frame.set_corner_radii(radii_main.map(|r| r * draw_scale as f32));
            frame.render_texture_from_to(
                texture,
                main_src,
                main_dest,
                full_damage,
                &[],
                smithay::utils::Transform::Normal,
                1.0,
            )?;
            if entry.titlebar.is_some() {
                let content_h = entry
                    .visual_phys
                    .map_or(entry.content_phys.size.h, |visual| visual.size.h);
                let band_h =
                    (entry.outer_phys.size.h - content_h).clamp(1, patch_dest.size.h);
                let band_dest = Rectangle::new(
                    patch_dest.loc,
                    (patch_dest.size.w, band_h).into(),
                );
                let band_src = Rectangle::<f64, Buffer>::new(
                    (
                        f64::from(band_dest.loc.x - origin.0),
                        f64::from(band_dest.loc.y - origin.1),
                    )
                        .into(),
                    (
                        f64::from(band_dest.size.w),
                        f64::from(band_dest.size.h),
                    )
                        .into(),
                );
                frame.set_corner_radii([
                    entry.outer_radii[0] * draw_scale as f32,
                    entry.outer_radii[1] * draw_scale as f32,
                    0.0,
                    0.0,
                ]);
                frame.render_texture_from_to(
                    texture,
                    band_src,
                    band_dest,
                    full_damage,
                    &[],
                    smithay::utils::Transform::Normal,
                    1.0,
                )?;
            }
        }
        frame.set_content_alpha(entry.alpha);
        let clip_rect = match entry.visual_phys {
            Some(visual) => {
                let (ml, mt, mr, mb) = entry.margins;
                let (rx, ry) = if entry.natural_visual {
                    (1.0, 1.0)
                } else {
                    let src = entry
                        .content_transform
                        .map_or(entry.content_phys.size, |(src, _)| src.size);
                    (
                        f64::from(visual.size.w) / f64::from(src.w.max(1)),
                        f64::from(visual.size.h) / f64::from(src.h.max(1)),
                    )
                };
                let inset_x = |v: i32| (f64::from(v) * draw_scale * rx).round() as i32;
                let inset_y = |v: i32| (f64::from(v) * draw_scale * ry).round() as i32;
                Rectangle::new(
                    (
                        visual.loc.x + inset_x(ml),
                        visual.loc.y + inset_y(mt),
                    )
                        .into(),
                    (
                        (visual.size.w - inset_x(ml + mr)).max(1),
                        (visual.size.h - inset_y(mt + mb)).max(1),
                    )
                        .into(),
                )
            }
            None => {
                let (ml, mt, mr, mb) = entry.margins;
                // Insets follow the content transform, like the
                // visual branch and draw_windows; unscaled insets
                // shifted content bottom-right while stretched.
                let (rx, ry) = if entry.natural_visual {
                    (1.0, 1.0)
                } else if let Some((src, dst)) = entry.content_transform {
                    (
                        f64::from(dst.size.w) / f64::from(src.size.w.max(1)),
                        f64::from(dst.size.h) / f64::from(src.size.h.max(1)),
                    )
                } else {
                    (1.0, 1.0)
                };
                let inset_x = |v: i32| (f64::from(v) * draw_scale * rx).round() as i32;
                let inset_y = |v: i32| (f64::from(v) * draw_scale * ry).round() as i32;
                Rectangle::new(
                    (
                        entry.content_phys.loc.x + inset_x(ml),
                        entry.content_phys.loc.y + inset_y(mt),
                    )
                        .into(),
                    (
                        (entry.content_phys.size.w - inset_x(ml + mr)).max(1),
                        (entry.content_phys.size.h - inset_y(mt + mb)).max(1),
                    )
                        .into(),
                )
            }
        };
        for element in &entry.elements {
            draw_content_element(
                frame,
                element,
                draw_scale,
                clip_rect,
                entry.content_radii,
                entry.content_transform,
                entry.natural_visual,
            )?;
        }
        frame.set_corner_radii([0.0; 4]);
        if let Some(titlebar) = &entry.titlebar {
            draw_element(frame, titlebar, full_damage, draw_scale, None)?;
        }
        if let Some(spec) = &entry.gpu_border {
            let dst = if spec.include_titlebar {
                entry.outer_phys
            } else {
                entry.visual_phys.unwrap_or(entry.content_phys)
            };
            if let Err(err) = draw_gpu_border(frame, spec, dst, draw_scale, entry.alpha) {
                tracing::warn!(?err, "gpu border draw failed; skipping border");
            }
        } else if let Some(border) = &entry.border {
            // Built at the visual rect; drawing unscaled.
            draw_element_scaled(frame, border, full_damage, draw_scale, None, None)?;
        }
        // Dim veil: black overlay over content + chrome (popups stay
        // undimmed, like the window's own transient UI).
        if let Some((element, alpha)) = &entry.dim {
            draw_dim_veil(frame, element, entry.outer_radii, *alpha, draw_scale, full_damage)?;
        }
        // Popups render last within the window: above its own chrome.
        // They keep the animation fades but not the mapped client
        // opacity: a translucent window's popups stay opaque.
        // When `blur_popups` is active, each alpha-bearing popup
        // captures the live framebuffer directly behind it (including
        // the parent window itself) and blurs strictly inside its own
        // opaque/translucent surface alpha via `POPUP_MASK_FRAGMENT` —
        // no hardcoded margin, no corner leak, no parent-wallpaper bleed.
        frame.set_content_alpha(entry.patch_alpha);
        for (pi, element) in entry.popup_elements.iter().enumerate() {
            if let (Some(program), Some(slot)) = (popup_program.as_ref(), popup_jobs.get_mut(pi)) {
                if let Some(pjob) = slot.take() {
                    let captured = frame
                        .capture_into(
                            &pjob.capture,
                            (pjob.dest.loc.x, pjob.dest.loc.y).into(),
                        )
                        .ok()
                        .and_then(|()| pjob.job.render(frame).ok());
                    if let Some(blur_tex) = captured {
                        use smithay::backend::renderer::gles::{Uniform, UniformValue};
                        thread_local! {
                            static POPUP_TEX_MAP: std::cell::RefCell<
                                std::collections::HashMap<String, glint::vulkan::VulkanTexture>,
                            > = std::cell::RefCell::new(std::collections::HashMap::new());
                        }
                        let uniforms = [
                            Uniform::new(
                                "mask_min",
                                UniformValue::_2f(pjob.mask_min.0, pjob.mask_min.1),
                            ),
                            Uniform::new(
                                "mask_max",
                                UniformValue::_2f(pjob.mask_max.0, pjob.mask_max.1),
                            ),
                            Uniform::new("alpha", UniformValue::_1f(pjob.alpha)),
                        ];
                        POPUP_TEX_MAP.with(|cell| {
                            let mut textures = cell.borrow_mut();
                            for (name, tex) in [
                                ("clarion_tex", blur_tex),
                                ("clarion_mask", pjob.mask),
                            ] {
                                if let Some(v) = textures.get_mut(name) {
                                    *v = tex;
                                } else {
                                    textures.insert(name.to_owned(), tex);
                                }
                            }
                            let _ = frame.draw_animation_shader(
                                program,
                                &textures,
                                &uniforms,
                                Rectangle::<f64, Buffer>::new((0.0, 0.0).into(), (1.0, 1.0).into()),
                                pjob.dest,
                                &[Rectangle::from_size(pjob.dest.size)],
                            );
                            textures.clear();
                        });
                    }
                    // Stash capture back? Handled via caller vec below.
                    let _ = pjob.capture;
                }
            }
            draw_element(frame, element, full_damage, draw_scale, None)?;
        }
        frame.set_content_alpha(1.0);
        if entry_started.elapsed() > std::time::Duration::from_millis(50) {
            tracing::warn!(
                elapsed = ?entry_started.elapsed(),
                size = ?entry.outer_phys.size,
                "slow entry draw"
            );
        }
        Ok(())
    };

    type FreshJob = (
        glint::vulkan::PreparedBlur,
        glint::vulkan::VulkanTexture,
        Rectangle<i32, Physical>,
        u64,
        (u8, f64, bool, u32, bool),
    );

    let popup_blur_eligible = |entry: &Entry| -> bool {
        state.settings.effects.blur_popups
            && popup_program.is_some()
            && entry.alpha > 0.001
            && entry.patch_alpha > 0.05
            && !entry.popup_elements.is_empty()
    };

    // Draw runs: consecutive Invisible/Bare/Ready entries share ONE
    // render pass; a Fresh plan closes nothing by itself — its capture
    // runs pass-free between runs (the previous run's pass has
    // landed every lower entry), then the entry draws with the rest
    // of the next run. Steady state — nothing below changed — is a
    // single pass for every window.
    let mut idx = 0usize;
    while idx < entries.len() {
        let mut fresh_job: Option<FreshJob> = None;
        if let PatchPlan::Fresh {
            capture_rect,
            blur_key,
            below_sig,
        } = &plans[idx]
        {
            let capture_rect = *capture_rect;
            let blur_key = *blur_key;
            let below_sig = *below_sig;
            let entry = &entries[idx];
            let capture_format = target.format().unwrap_or(Fourcc::Abgr8888);
            let capture_size: smithay::utils::Size<i32, Buffer> =
                (capture_rect.size.w, capture_rect.size.h).into();
            let started = std::time::Instant::now();
            fresh_job = match renderer.create_buffer(capture_format, capture_size) {
                Ok(capture) => match blur.prepare_in_frame(renderer, &capture, options) {
                    Ok(job) => Some((job, capture, capture_rect, below_sig, blur_key)),
                    Err(err) => {
                        renderer.recycle_offscreen(capture);
                        tracing::warn!(?err, "window backdrop blur failed");
                        None
                    }
                },
                Err(err) => {
                    tracing::warn!(?err, "window backdrop texture allocation failed");
                    None
                }
            };
            if started.elapsed() > std::time::Duration::from_millis(100) {
                tracing::warn!(
                    elapsed = ?started.elapsed(),
                    size = ?capture_size,
                    "slow backdrop capture"
                );
            }
            if fresh_job.is_none() {
                // Transient capture failure: keep the last
                // same-position frost if one exists (the titlebar
                // keeps its blur instead of flashing sharp), and
                // arm a timed retry so a static desktop still
                // retries without waiting for unrelated damage.
                if state.backdrop_retry_at.is_none() {
                    state.backdrop_retry_at =
                        Some(std::time::Instant::now() + std::time::Duration::from_millis(50));
                }
                let stale = state
                    .backdrop_cache
                    .get(&entry.id)
                    .and_then(|(_, cached_rect, _, tex, _)| {
                        (*cached_rect == capture_rect).then(|| tex.clone())
                    });
                plans[idx] = match stale {
                    Some(tex) => PatchPlan::Ready(tex, true, capture_rect),
                    None => PatchPlan::Bare,
                };
            }
        }
        let mut popup_jobs: Vec<Option<PopupBlurJob>> = Vec::new();
        let mut popup_captures_to_recycle: Vec<glint::vulkan::VulkanTexture> = Vec::new();
        if popup_blur_eligible(&entries[idx]) {
            use smithay::backend::renderer::element::surface::WaylandSurfaceTexture;
            let capture_format = target.format().unwrap_or(Fourcc::Abgr8888);
            popup_jobs.reserve(entries[idx].popup_elements.len());
            for element in &entries[idx].popup_elements {
                let job_opt = (|| {
                    if element.transform() != smithay::utils::Transform::Normal {
                        return None;
                    }
                    let WaylandSurfaceTexture::Texture(mask_tex) = element.texture() else {
                        return None;
                    };
                    if !mask_tex.has_alpha {
                        return None;
                    }
                    let geo = element.geometry(scale.into());
                    let dest = geo.intersection(full_viewport)?;
                    if dest.size.w < 4 || dest.size.h < 4 {
                        return None;
                    }
                    let src = element.src();
                    let mw = mask_tex.width.max(1) as f64;
                    let mh = mask_tex.height.max(1) as f64;
                    let u0 = (src.loc.x / mw) as f32;
                    let u1 = ((src.loc.x + src.size.w) / mw) as f32;
                    let mut v0 = (src.loc.y / mh) as f32;
                    let mut v1 = ((src.loc.y + src.size.h) / mh) as f32;
                    if mask_tex.is_y_inverted() {
                        std::mem::swap(&mut v0, &mut v1);
                    }
                    let fx0 = (dest.loc.x - geo.loc.x) as f32 / geo.size.w.max(1) as f32;
                    let fx1 =
                        (dest.loc.x + dest.size.w - geo.loc.x) as f32 / geo.size.w.max(1) as f32;
                    let fy0 = (dest.loc.y - geo.loc.y) as f32 / geo.size.h.max(1) as f32;
                    let fy1 =
                        (dest.loc.y + dest.size.h - geo.loc.y) as f32 / geo.size.h.max(1) as f32;
                    let mask_min = (u0 + (u1 - u0) * fx0, v0 + (v1 - v0) * fy0);
                    let mask_max = (u0 + (u1 - u0) * fx1, v0 + (v1 - v0) * fy1);
                    let capture_size: smithay::utils::Size<i32, Buffer> =
                        (dest.size.w, dest.size.h).into();
                    let capture = renderer.create_buffer(capture_format, capture_size).ok()?;
                    let job = match blur.prepare_in_frame(renderer, &capture, options) {
                        Ok(job) => job,
                        Err(err) => {
                            renderer.recycle_offscreen(capture);
                            tracing::warn!(?err, "popup backdrop blur failed");
                            return None;
                        }
                    };
                    popup_captures_to_recycle.push(capture.clone());
                    Some(PopupBlurJob {
                        job,
                        capture,
                        dest,
                        mask: mask_tex.clone(),
                        mask_min,
                        mask_max,
                        alpha: (entries[idx].patch_alpha * element.alpha()).clamp(0.0, 1.0),
                    })
                })();
                popup_jobs.push(job_opt);
            }
        }
        let mut framebuffer = renderer.bind(target)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
        let mut frame = loop {
            match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
                Ok(frame) => break frame,
                Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(err) => return Err(err.into()),
            }
        };
        let mut recycle_capture = None;
        if let Some((job, capture, capture_rect, below_sig, blur_key)) = fresh_job {
            let rendered = match frame.capture_into(
                &capture,
                (capture_rect.loc.x, capture_rect.loc.y).into(),
            ) {
                Ok(()) => match job.render(&mut frame) {
                    Ok(tex) => Some(tex),
                    Err(err) => {
                        tracing::warn!(?err, "window backdrop blur failed");
                        None
                    }
                },
                Err(err) => {
                    tracing::warn!(?err, "window backdrop capture failed");
                    None
                }
            };
            match rendered {
                Some(tex) => {
                    state.backdrop_cache.insert(
                        entries[idx].id,
                        (
                            below_sig,
                            capture_rect,
                            blur_key,
                            tex.clone(),
                            std::time::Instant::now(),
                        ),
                    );
                    plans[idx] = PatchPlan::Ready(tex, true, capture_rect);
                }
                None => {
                    if state.backdrop_retry_at.is_none() {
                        state.backdrop_retry_at =
                            Some(std::time::Instant::now() + std::time::Duration::from_millis(50));
                    }
                    let stale = state
                        .backdrop_cache
                        .get(&entries[idx].id)
                        .and_then(|(_, cached_rect, _, tex, _)| {
                            (*cached_rect == capture_rect).then(|| tex.clone())
                        });
                    plans[idx] = match stale {
                        Some(tex) => PatchPlan::Ready(tex, true, capture_rect),
                        None => PatchPlan::Bare,
                    };
                }
            }
            recycle_capture = Some(capture);
        }
        let run_start = idx;
        let mut empty_popup_jobs: Vec<Option<PopupBlurJob>> = Vec::new();
        while idx < entries.len() {
            if idx > run_start && popup_blur_eligible(&entries[idx]) {
                break;
            }
            let patch: Option<PatchTuple> = match &plans[idx] {
                PatchPlan::Invisible => {
                    idx += 1;
                    continue;
                }
                PatchPlan::Bare => None,
                PatchPlan::Ready(tex, captured, rect) => Some(((*tex).clone(), *captured, *rect)),
                PatchPlan::Fresh { .. } => break,
            };
            let entry = &entries[idx];
            if idx == run_start && !popup_jobs.is_empty() {
                draw_entry(&mut frame, entry, &patch, &mut popup_jobs, scale, &full)?;
                idx += 1;
                break;
            }
            draw_entry(
                &mut frame,
                entry,
                &patch,
                &mut empty_popup_jobs,
                scale,
                &full,
            )?;
            idx += 1;
        }
        let _sync = frame.finish()?;
        if let Some(capture) = recycle_capture {
            renderer.recycle_offscreen(capture);
        }
        for capture in popup_captures_to_recycle {
            renderer.recycle_offscreen(capture);
        }
    }
    if crate::state::Kitwm::zdebug() && (bd_hits > 0 || bd_misses > 0) {
        tracing::debug!(bd_hits, bd_misses, "window backdrop cache");
    }
    // Drop backdrops of windows that are gone so their textures do
    // not leak GPU memory for the life of the compositor.
    state
        .backdrop_cache
        .retain(|id, _| entries.iter().any(|entry| entry.id == *id));
    Ok(())
}

/// Capture margin (physical px, per side) around a layer surface so
/// blur passes at the patch edge have context instead of smearing
/// the clamped edge texels. The vendored Kawase chain taps
/// `0.5 * offset` texels per pass at each level (`blur_pass_region`
/// in the vendored renderer), and downsampled levels span
/// `2^level` full-resolution texels per tap, so support grows
/// geometrically with passes when downsampling: sum
/// `radius * 2^level + 4` (down+up taps plus bilinear slack) over
/// levels, bounded to 64px per side.
fn layer_blur_margin(passes: u8, radius: f64, downsample: bool) -> i32 {
    let radius = if radius.is_finite() { radius.max(0.0) } else { 0.0 };
    let mut support = 0.0f64;
    for level in 0..i32::from(passes.clamp(1, 8)) {
        let span = if downsample {
            f64::from(1 << level.min(6))
        } else {
            1.0
        };
        support += radius * span + 4.0;
    }
    support.ceil().clamp(0.0, 64.0) as i32
}

/// Root-surface opaque-region facts for a layer surface: whether the
/// region covers the whole surface (patch invisible, capture can be
/// skipped), the single added rect when the region is exactly one
/// rect (for corner-radius derivation), and a short description for
/// zdebug logs. Sample points are inset by one texel: the vendored
/// `RegionAttributes::contains` treats rect ends as exclusive, so
/// sampling at `(w, h)` would never match a full-size region.
fn layer_root_opaque(
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    geo_size: smithay::utils::Size<i32, smithay::utils::Logical>,
) -> (bool, Option<Rectangle<i32, smithay::utils::Logical>>, String) {
    let mut fully_opaque = false;
    let mut single_rect: Option<Rectangle<i32, smithay::utils::Logical>> = None;
    let mut desc = "none".to_string();
    smithay::wayland::compositor::with_states(surface, |states| {
        let mut guard = states
            .cached_state
            .get::<smithay::wayland::compositor::SurfaceAttributes>();
        let attrs = guard.current();
        if let Some(region) = attrs.opaque_region.as_ref() {
            let (w, h) = (geo_size.w, geo_size.h);
            fully_opaque = [
                (0, 0),
                (w.saturating_sub(1), 0),
                (0, h.saturating_sub(1)),
                (w.saturating_sub(1), h.saturating_sub(1)),
                (w / 2, h / 2),
            ]
            .iter()
            .all(|&p| region.contains(p));
            if region.rects.len() == 1 {
                let (kind, rect) = region.rects[0];
                if let smithay::wayland::compositor::RectangleKind::Add = kind {
                    single_rect = Some(rect);
                }
                desc = format!(
                    "1rect@{}x{}+{}x{}",
                    rect.loc.x, rect.loc.y, rect.size.w, rect.size.h
                );
            } else {
                desc = format!("{}rects", region.rects.len());
            }
            if fully_opaque {
                desc.push_str(":full");
            }
        }
    });
    (fully_opaque, single_rect, desc)
}

/// Alpha-masked backdrop-blur fragment for layer Glass. The patch
/// must *replace* the backdrop under the surface, not blend over it:
/// outputting `blurred * alpha` premultiplied still leaks
/// `(1 - alpha)^2` of the sharp scene through translucent pixels
/// (the dock stays sharp). Instead the fragment mixes sharp→blurred
/// by the surface alpha (from an offscreen render of its elements)
/// and writes opaque, so translucent widget fills composite over a
/// genuinely frosted backdrop while fully transparent areas keep
/// the sharp scene untouched. Fullscreen shell canvases frost only
/// their widgets — no square leak, no whole-desktop frost.
/// Alpha-masked backdrop-blur fragment for XDG popups.
/// Captures the live framebuffer right behind the popup (including its
/// own parent window) and masks strictly by the popup's own surface
/// alpha: low-alpha transparent padding and drop shadows stay untouched,
/// rounded corners follow the exact client pixels, and fading-in menus
/// never flash an opaque blurred wall behind faint text.
pub const POPUP_MASK_FRAGMENT: &str = r#"
precision mediump float;
uniform sampler2D clarion_tex;
uniform sampler2D clarion_mask;
uniform vec2 mask_min;
uniform vec2 mask_max;
uniform float alpha;
void main() {
    vec2 t = clarion_v_coords;
    vec2 muv = mix(mask_min, mask_max, t);
    float a = texture2D(clarion_mask, muv).a * alpha;
    float m = smoothstep(0.28, 0.72, a);
    vec3 blurred = texture2D(clarion_tex, t).rgb;
    gl_FragColor = vec4(blurred * m, m);
}
"#;

pub const LAYER_MASK_FRAGMENT: &str = r#"
precision mediump float;
uniform sampler2D clarion_tex;
uniform sampler2D clarion_sharp;
uniform sampler2D clarion_mask;
uniform vec2 blur_min;
uniform vec2 blur_max;
uniform vec2 mask_min;
uniform vec2 mask_max;
uniform float alpha;
void main() {
    vec2 t = clarion_v_coords;
    vec2 buv = mix(blur_min, blur_max, t);
    vec2 muv = mix(mask_min, mask_max, t);
    vec3 blurred = texture2D(clarion_tex, buv).rgb;
    vec3 sharp = texture2D(clarion_sharp, buv).rgb;
    float a = texture2D(clarion_mask, muv).a * alpha;
    // Replacement coverage is (near-)binary: wherever the surface
    // has meaningful alpha the backdrop becomes fully blurred and
    // opaque (the surface then composites its own translucency over
    // the frost); wherever alpha is zero the patch writes nothing,
    // so earlier same-band surfaces are never overwritten with this
    // entry's sharp capture. A wide ramp leaked sharp scene through
    // translucent widget fills at partial weight.
    float m = smoothstep(0.0, 0.25, a);
    vec3 col = mix(sharp, blurred, m);
    gl_FragColor = vec4(col * m, m);
}
"#;

/// Resolves (and caches) the alpha-mask texture for one layer
/// surface: its elements rendered into an offscreen texture covering
/// only the surface's alpha bbox (from a quarter-resolution render,
/// padded and clamped to the surface), sampled by the caller with
/// the bbox offset. Re-rendered on every element commit or
/// geometry/scale change — realtime: a stale mask during shell
/// animations (dock magnification/morphs) frosts the wrong shape
/// and reads as a solid-color halo around the live surface. The
/// bbox-cropped render is what keeps this cheap on huge shell
/// canvases (widgets are small; the surface is not).
#[allow(clippy::too_many_arguments)]
fn layer_mask_texture(
    renderer: &mut glint::vulkan::NativeRenderer,
    state: &mut Kitwm,
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    geo: Rectangle<i32, Physical>,
    scale: f64,
    elements: &[smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
        glint::vulkan::NativeRenderer,
    >],
    format: Fourcc,
    band: smithay::wayland::shell::wlr_layer::Layer,
    huge: bool,
) -> Option<(
    glint::vulkan::VulkanTexture,
    Option<Rectangle<i32, Physical>>,
    f32,
)> {
    use smithay::backend::renderer::element::Element as _;
    use smithay::backend::renderer::Frame as _;
    use smithay::reexports::wayland_server::Resource as _;
    let commit_key: u64 = elements.iter().fold(
        0xcbf2_9ce4_8422_2325_u64,
        |mut acc, element| {
            let n = element
                .current_commit()
                .distance(Some(smithay::backend::renderer::utils::CommitCounter::default()))
                .unwrap_or(usize::MAX) as u64;
            acc ^= n.wrapping_add(0x9e37_79b9_7f4a_7c15).wrapping_mul(0x0000_0100_0000_01b3);
            acc
        },
    );
    let scale_bits = scale.to_bits();
    let id = surface.id();
    if let Some((key, cached_geo, cached_scale, _, tex, bbox, max_alpha)) =
        state.layer_mask_cache.get(&id)
    {
        if *cached_geo == geo && *cached_scale == scale_bits && *key == commit_key {
            return Some((tex.clone(), *bbox, *max_alpha));
        }
        // No time-based throttle otherwise: re-render on commit
        // (below). Stale masks frost wrong shapes during dock morphs.
    }
    // Quarter-resolution alpha bbox + max alpha first: bounds both
    // the mask render below and the caller's backdrop capture to the
    // region that actually has content (shell canvases are fullscreen
    // with small widgets). Failures fall back to a full-surface mask.
    let (mask_rect, stored_bbox, max_alpha) = if huge {
        // Fullscreen overlay: bbox would be the whole surface anyway;
        // skip the quarter-res measure + readback sync per commit.
        (
            Rectangle::from_size(Size::<i32, Physical>::from((
                geo.size.w.max(1),
                geo.size.h.max(1),
            ))),
            None,
            1.0,
        )
    } else {
        match mask_alpha_bbox(renderer, surface, geo, scale, format) {
        Some((Some(bbox), peak)) => {
            // Pad generously past the quarter-res threshold contour
            // (the shader's smoothstep ignores alpha <= ~0.04 anyway)
            // and clamp to the surface.
            let loc = Point::<i32, Physical>::from((
                (bbox.loc.x - 8).max(0),
                (bbox.loc.y - 8).max(0),
            ));
            let end = Point::<i32, Physical>::from((
                (bbox.loc.x + bbox.size.w + 8).min(geo.size.w),
                (bbox.loc.y + bbox.size.h + 8).min(geo.size.h),
            ));
            let rect = Rectangle::from_extremities(
                loc,
                Point::<i32, Physical>::from((end.x.max(loc.x + 1), end.y.max(loc.y + 1))),
            );
            (rect, Some(rect), peak)
        }
        Some((None, peak)) if peak <= 0.0 => {
            // No alpha anywhere: 1x1 placeholder; callers skip the
            // patch on max_alpha alone.
            let rect = Rectangle::from_size(Size::<i32, Physical>::from((1, 1)));
            (rect, None, peak)
        }
        _ => {
            let rect = Rectangle::from_size(Size::<i32, Physical>::from((
                geo.size.w.max(1),
                geo.size.h.max(1),
            )));
            (rect, None, 1.0)
        }
        }
    };
    let size = mask_rect.size;
    let mut texture = renderer
        .create_buffer(format, Size::<i32, Buffer>::from((size.w, size.h)))
        .ok()?;
    let origin_elements = smithay::backend::renderer::element::surface::render_elements_from_surface_tree::<
        glint::vulkan::NativeRenderer,
        smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            glint::vulkan::NativeRenderer,
        >,
    >(
        renderer,
        surface,
        // Offset so the mask texture covers exactly mask_rect
        // (surface-local) instead of the whole surface.
        Point::<i32, Physical>::from((-mask_rect.loc.x, -mask_rect.loc.y)),
        Scale::from(scale),
        1.0,
        smithay::backend::renderer::element::Kind::Unspecified,
    );
    let mut framebuffer = renderer.bind(&mut texture).ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(_) => return None,
        }
    };
    let full = [Rectangle::<i32, Physical>::from_size(size)];
    if frame.clear([0.0, 0.0, 0.0, 0.0].into(), &full).is_err() {
        let _ = frame.finish();
        return None;
    }
    for element in origin_elements.iter().rev() {
        let geometry = element.geometry(Scale::from(scale));
        // Damage is dst-relative: cover the element's own rect, not
        // the (offset) crop rect — with negative offsets the crop
        // rect at the origin covers offscreen texels and the pill
        // never drew into its mask (dock blur missing).
        let damage = [Rectangle::<i32, Physical>::from_size(geometry.size)];
        if element
            .draw(&mut frame, element.src(), geometry, &damage, &[], None)
            .is_err()
        {
            let _ = frame.finish();
            return None;
        }
    }
    let _ = frame.finish().ok()?;
    state.layer_mask_cache.insert(
        id.clone(),
        (
            commit_key,
            geo,
            scale_bits,
            band,
            texture.clone(),
            stored_bbox,
            max_alpha,
        ),
    );
    CHROME_GATE.with(|gate| {
        gate.borrow_mut()
            .layer_mask_at
            .insert(id.clone(), std::time::Instant::now());
    });
    Some((texture, stored_bbox, max_alpha))
}

/// Measures mask alpha content (bbox in surface-local physical
/// coords + max alpha) from a quarter-resolution offscreen render.
fn mask_alpha_bbox(
    renderer: &mut glint::vulkan::NativeRenderer,
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    geo: Rectangle<i32, Physical>,
    scale: f64,
    format: Fourcc,
) -> Option<(Option<Rectangle<i32, Physical>>, f32)> {
    use smithay::backend::renderer::element::Element as _;
    use smithay::backend::renderer::Frame as _;
    let small_scale = (scale * 0.25).max(0.01);
    let small_size = Size::<i32, Physical>::from((
        ((geo.size.w.max(1) + 3) / 4).max(1),
        ((geo.size.h.max(1) + 3) / 4).max(1),
    ));
    let mut small = renderer
        .create_buffer(format, Size::<i32, Buffer>::from((small_size.w, small_size.h)))
        .ok()?;
    let origin_elements = smithay::backend::renderer::element::surface::render_elements_from_surface_tree::<
        glint::vulkan::NativeRenderer,
        smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            glint::vulkan::NativeRenderer,
        >,
    >(
        renderer,
        surface,
        Point::<i32, Physical>::from((0, 0)),
        Scale::from(small_scale),
        1.0,
        smithay::backend::renderer::element::Kind::Unspecified,
    );
    if origin_elements.is_empty() {
        return Some((None, 0.0));
    }
    let mut framebuffer = renderer.bind(&mut small).ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, small_size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(_) => return None,
        }
    };
    let full = [Rectangle::<i32, Physical>::from_size(small_size)];
    if frame.clear([0.0, 0.0, 0.0, 0.0].into(), &full).is_err() {
        let _ = frame.finish();
        return None;
    }
    for element in origin_elements.iter().rev() {
        let geometry = element.geometry(Scale::from(small_scale));
        if element
            .draw(&mut frame, element.src(), geometry, &full, &[], None)
            .is_err()
        {
            let _ = frame.finish();
            return None;
        }
    }
    let _ = frame.finish().ok()?;
    let region = Rectangle::<i32, Buffer>::from_size((small_size.w, small_size.h).into());
    let mapping = renderer.copy_texture(&small, region, Fourcc::Argb8888).ok()?;
    let data = renderer.map_texture(&mapping).ok()?;
    let (w, h) = (small_size.w as usize, small_size.h as usize);
    let (mut min_x, mut min_y) = (usize::MAX, usize::MAX);
    let (mut max_x, mut max_y) = (0usize, 0usize);
    let mut peak = 0u8;
    for y in 0..h {
        for x in 0..w {
            let a = data.get((y * w + x) * 4 + 3).copied().unwrap_or(0);
            peak = peak.max(a);
            if a > 10 {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    if peak == 0 || min_x == usize::MAX {
        return Some((None, 0.0));
    }
    // Back to full-res local coords (x4), padded by 4px, clamped.
    let loc = Point::<i32, Physical>::from((
        (min_x as i32 * 4 - 4).max(0),
        (min_y as i32 * 4 - 4).max(0),
    ));
    let end = Point::<i32, Physical>::from((
        ((max_x as i32 + 1) * 4 + 4).min(geo.size.w),
        ((max_y as i32 + 1) * 4 + 4).min(geo.size.h),
    ));
    let bbox = Rectangle::from_extremities(loc, end);
    Some((
        (bbox.size.w > 0 && bbox.size.h > 0).then_some(bbox),
        f32::from(peak) / 255.0,
    ))
}

/// Resolves layer rules for one surface: (blur allowed, force opaque).
fn layer_rule_flags(
    settings: &crate::settings::Settings,
    namespace: &str,
    band_name: &str,
) -> (bool, bool) {
    // Never blur the fullscreen startup/reveal overlay, even while fading out
    // or before user layer rules finish applying.
    if namespace.eq_ignore_ascii_case("bwliss-loading") {
        return (false, false);
    }
    // Never blur the desktop marquee (click-drag selection box): it lives
    // on its own overlay surface precisely so this holds without dropping
    // the sheets/widgets frost, and it must win over any user layer rule
    // that substring-matches the widget namespaces.
    if namespace.eq_ignore_ascii_case("bwliss-widgets-selection") {
        return (false, false);
    }
    for rule in &settings.layer_rules {
        if let Some(want) = &rule.namespace {
            let want = want.trim();
            let matches = !want.is_empty()
                && (namespace.eq_ignore_ascii_case(want)
                    || namespace
                        .to_ascii_lowercase()
                        .contains(&want.to_ascii_lowercase()));
            if !matches {
                continue;
            }
        }
        if let Some(want) = &rule.layer
            && !want.trim().eq_ignore_ascii_case(band_name)
        {
            continue;
        }
        return (rule.blur.unwrap_or(true), rule.opaque.unwrap_or(false));
    }
    (true, false)
}

/// Draws one layer band (Background/Bottom below windows, Top/Overlay above).
///
/// With layer blur enabled, the backdrop beneath the band is captured
/// once (union of needing surfaces, expanded by a blur-support margin),
/// blurred once, and drawn per surface alpha-masked by the surface's
/// own pixels (`LAYER_MASK_FRAGMENT`) before the surface itself — so
/// translucent shell widgets frost over the live scene while fully
/// transparent areas stay untouched, at any surface size. The blurred
/// capture is cached per band by layer backdrop version (bumped by
/// intersecting commits and by compositor-side geometry changes), so
/// steady-state presents do no capture/blur work while drags and
/// animations recapture on the very next present. Mask textures are
/// cached per surface by element commit. Surfaces with no buffer yet
/// are skipped, and fully opaque surfaces skip the patch entirely.
///
/// `xray_pair` (xray) is the shared `(blurred, sharp)` full-frame
/// source the backend refreshes on lower-band layer commits; xray
/// entries sample it directly (screen-space UVs) so neither windows
/// nor higher layers leak into a layer's frost, and no per-entry
/// capture or blur runs. Without it, layer Glass captures and blurs
/// the composed scene beneath the surface.
#[allow(clippy::too_many_arguments)]
pub fn draw_layers(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    output: &smithay::output::Output,
    band: smithay::wayland::shell::wlr_layer::Layer,
    xray_pair: Option<&(glint::vulkan::VulkanTexture, glint::vulkan::VulkanTexture)>,
    blur: &mut glint::vulkan::NativeBlur,
) -> anyhow::Result<()> {
    use smithay::backend::renderer::element::AsRenderElements as _;
    use smithay::backend::renderer::element::surface::{
        WaylandSurfaceRenderElement, WaylandSurfaceTexture,
    };
    use smithay::backend::renderer::element::Element as _;
    use smithay::desktop::layer_map_for_output;
    use smithay::reexports::wayland_server::Resource as _;

    let scale = output.current_scale().fractional_scale();
    let options = glint::vulkan::BlurOptions {
        passes: state.settings.effects.blur_passes,
        offset: state.settings.effects.blur_radius,
        downsample: state.settings.effects.blur_downsample,
        noise: state.settings.effects.blur_noise,
        noise_mono: state.settings.effects.blur_noise_mono,
    };
    let layer_now = std::time::Instant::now();
    let blur_layers = state.settings.effects.blur_layers;
    let blur_key = (
        state.settings.effects.blur_passes,
        state.settings.effects.blur_radius,
        state.settings.effects.blur_downsample,
        state.settings.effects.blur_noise.to_bits(),
        state.settings.effects.blur_noise_mono,
    );

    struct Entry {
        elements: Vec<WaylandSurfaceRenderElement<glint::vulkan::NativeRenderer>>,
        rect: Rectangle<i32, Physical>,
        namespace: String,
        id: smithay::reexports::wayland_server::backend::ObjectId,
        fade_alpha: f32,
        opaque: bool,
        surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        region_desc: String,
    }
    let mut entries = Vec::new();
    {
        let map = layer_map_for_output(output);
        for layer in map.layers_on(band) {
            let Some(geo) = map.layer_geometry(layer) else {
                continue;
            };
            if geo.size.w <= 0 || geo.size.h <= 0 {
                continue;
            }
            let mut elements = layer
                .render_elements::<WaylandSurfaceRenderElement<glint::vulkan::NativeRenderer>>(
                    renderer,
                    geo.loc.to_physical_precise_round(scale),
                    Scale::from(scale),
                    1.0,
                );
            elements.reverse();
            if elements.is_empty() {
                if crate::state::Kitwm::zdebug() {
                    tracing::debug!(
                        band = ?band,
                        namespace = %layer.namespace(),
                        "layer surface skipped: no render elements"
                    );
                }
                continue;
            }
            let loc: Point<i32, Physical> = geo.loc.to_physical_precise_round(scale);
            let end: Point<i32, Physical> = (geo.loc + geo.size).to_physical_precise_round(scale);
            let rect = Rectangle::new(
                loc,
                Size::<i32, Physical>::from(((end.x - loc.x).max(1), (end.y - loc.y).max(1))),
            );
            let (root_opaque, region_desc, elements_cover) = if blur_layers {
            let (root_opaque, _single_rect, region_desc) =
                layer_root_opaque(layer.wl_surface(), geo.size);
            // Subsurface/popups can also cover the rect opaquely even
            // when the root surface alone does not claim it.
            let elements_cover = {
                let (w, h) = (rect.size.w, rect.size.h);
                let samples = [
                    (rect.loc.x, rect.loc.y),
                    (rect.loc.x + w.saturating_sub(1), rect.loc.y),
                    (rect.loc.x, rect.loc.y + h.saturating_sub(1)),
                    (
                        rect.loc.x + w.saturating_sub(1),
                        rect.loc.y + h.saturating_sub(1),
                    ),
                    (rect.loc.x + w / 2, rect.loc.y + h / 2),
                ];
                let mut regions: Vec<Rectangle<i32, Physical>> = Vec::new();
                for element in &elements {
                    regions.extend(element.opaque_regions(Scale::from(scale)).iter().copied());
                }
                !regions.is_empty()
                    && samples
                        .iter()
                        .all(|&p| regions.iter().any(|r| r.contains(p)))
            };
                (root_opaque, region_desc, elements_cover)
            } else {
                (false, String::new(), false)
            };
            let fade_since = *state
                .layer_seen_at
                .entry(layer.wl_surface().id())
                .or_insert(layer_now);
            let fade_alpha = leaf_fade_factor(
                state,
                crate::anim_tree::Leaf::FadeLayersIn,
                fade_since,
                layer_now,
            );
            entries.push(Entry {
                fade_alpha,
                elements,
                rect,
                namespace: if blur_layers || crate::state::Kitwm::zdebug() {
                    layer.namespace().to_string()
                } else {
                    String::new()
                },
                id: layer.wl_surface().id(),
                opaque: root_opaque || elements_cover,
                surface: layer.wl_surface().clone(),
                region_desc,
            });
        }
    }
    // Prune masks of surfaces no longer mapped in this band (other
    // bands keep theirs; draw_layers runs once per band per present).
    {
        let live: Vec<_> = entries.iter().map(|entry| entry.id.clone()).collect();
        state
            .layer_mask_cache
            .retain(|id, (_, _, _, entry_band, _, _, _)| {
                *entry_band != band || live.contains(id)
            });
        state
            .layer_blur_cache
            .retain(|id, (_, _, _, _, _, entry_band)| {
                *entry_band != band || live.contains(id)
            });
        CHROME_GATE.with(|gate| {
            let mut gate = gate.borrow_mut();
            gate.layer_capture_at
                .retain(|id, _| state.layer_blur_cache.contains_key(id));
            gate.layer_mask_at
                .retain(|id, _| state.layer_mask_cache.contains_key(id));
        });
    }
    if entries.is_empty() {
        return Ok(());
    }
    if crate::state::Kitwm::zdebug() {
        let sig = entries
            .iter()
            .map(|e| {
                format!(
                    "{}@{:?}{}x{}[{}]",
                    e.namespace, e.rect.loc, e.rect.size.w, e.rect.size.h, e.region_desc
                )
            })
            .collect::<Vec<_>>()
            .join(" | ");
        let key = format!("{band:?}");
        if state.zdebug_draw_sigs.get(&key) != Some(&sig) {
            tracing::debug!(zorder = %sig, band = %key, blur_layers, "draw_layers order");
            state.zdebug_draw_sigs.insert(key, sig);
        }
    }
    if band == smithay::wayland::shell::wlr_layer::Layer::Background {
        let alive: std::collections::HashSet<
            smithay::reexports::wayland_server::backend::ObjectId,
        > = layer_map_for_output(output)
            .layers()
            .map(|layer| layer.wl_surface().id())
            .collect();
        state.layer_seen_at.retain(|id, _| alive.contains(id));
    }
    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];

    let draw_surface = |frame: &mut glint::vulkan::NativeFrame<'_>, entry: &Entry| {
        for element in &entry.elements {
            draw_element(frame, element, &full, scale, None)?;
        }
        Ok::<(), anyhow::Error>(())
    };

    if !blur_layers {
        let mut framebuffer = renderer.bind(target)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
        let mut frame = loop {
            match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
                Ok(frame) => break frame,
                Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(err) => return Err(err.into()),
            }
        };
        for entry in &entries {
            frame.set_content_alpha(entry.fade_alpha);
            draw_surface(&mut frame, entry)?;
            frame.set_content_alpha(1.0);
        }
        let _sync = frame.finish()?;
        let _deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
        return Ok(());
    }

    // Scene-change stamp: compositor-side moves (window drags,
    // layout rearranges, animations) change the scene beneath glass
    // without any client commit bumping the version. Bump whenever
    // the visible geometry set changes so the next present recaptures
    // — no time-based throttling, no stale frost.
    {
        use std::hash::{Hash as _, Hasher as _};
        // Recomputed every present: caching this stamp froze it at its
        // first value, so compositor-side moves (drags, layout
        // changes, animations) never bumped the layer backdrop
        // version again — glass frost lagged the scene forever. The
        // fold is a few hundred integer hashes, not render work.
        let stamp = {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for view in &state.views {
            view.active_tags.hash(&mut hasher);
            for client in &view.clients {
                client.id.hash(&mut hasher);
                client.tags.hash(&mut hasher);
                client.minimized.hash(&mut hasher);
                client.maximized.hash(&mut hasher);
                client.fullscreen.hash(&mut hasher);
                if let Some(frame) = &client.frame {
                    let outer = frame.outer();
                    (outer.loc.x, outer.loc.y, outer.size.w, outer.size.h).hash(&mut hasher);
                }
            }
        }
        for output in state.space.outputs() {
            let map = smithay::desktop::layer_map_for_output(output);
            for layer in map.layers() {
                if let Some(geo) = map.layer_geometry(layer) {
                    (geo.loc.x, geo.loc.y, geo.size.w, geo.size.h).hash(&mut hasher);
                    layer.namespace().hash(&mut hasher);
                }
            }
        }
        match &state.genie {
            Some(genie) => {
                let t = genie.frame_transform(std::time::Instant::now());
                t.as_ref().map_or(1u64, |t| {
                    ((t.rect.0 * 16.0) as i64)
                        .wrapping_add(((t.rect.1 * 16.0) as i64) << 21)
                        .wrapping_add(((t.warp_progress * 4096.0) as i64) << 42)
                        .wrapping_add(2) as u64
                }).hash(&mut hasher);
            }
            None => 0u64.hash(&mut hasher),
        }
        state.pending_maximize.is_some().hash(&mut hasher);
        state.workspace_transition.is_some().hash(&mut hasher);
        state.overview.is_some().hash(&mut hasher);
        state.switcher.is_some().hash(&mut hasher);
        state.edge_resize_active.hash(&mut hasher);
        state.titlebar_drag.is_some().hash(&mut hasher);
            hasher.finish()
        };
        if stamp != state.layer_scene_hash {
            state.layer_scene_hash = stamp;
            state.layer_backdrop_version = state.layer_backdrop_version.wrapping_add(1);
        }
    }

    let full_rect = Rectangle::from_size(size);
    // Per-entry patches, captured sequentially in draw order: each
    // entry's backdrop is captured after earlier same-band entries
    // have been drawn into the target, so glass stacks correctly
    // (a band-wide capture taken up front lets later entries'
    // opaque replacement patches erase earlier same-band surfaces
    // — it swallowed the dock — and Background widgets would frost
    // over the clear colour instead of the wallpaper layer surface
    // drawn in the same band). Cache hits (steady state) skip all
    // capture work; misses capture+blur once per backdrop version.
    let margin = layer_blur_margin(options.passes, options.offset, options.downsample);
    let program = if renderer.animation_program_ready(
        glint::vulkan::ProgramType::Open,
        LAYER_MASK_FRAGMENT,
    ) {
        renderer
            .animation_program(glint::vulkan::ProgramType::Open, LAYER_MASK_FRAGMENT)
            .ok()
    } else {
        let _ = renderer.animation_program(
            glint::vulkan::ProgramType::Open,
            LAYER_MASK_FRAGMENT,
        );
        None
    };
    let capture_format = target.format().unwrap_or(Fourcc::Abgr8888);

    enum Plan {
        Skip,
        Cached(
            glint::vulkan::VulkanTexture,
            glint::vulkan::VulkanTexture,
            Rectangle<i32, Physical>,
            Rectangle<i32, Physical>,
        ),
        Miss(Rectangle<i32, Physical>, Rectangle<i32, Physical>),
    }
    let band_name = match band {
        smithay::wayland::shell::wlr_layer::Layer::Background => "background",
        smithay::wayland::shell::wlr_layer::Layer::Bottom => "bottom",
        smithay::wayland::shell::wlr_layer::Layer::Top => "top",
        smithay::wayland::shell::wlr_layer::Layer::Overlay => "overlay",
    };
    // Resolve masks up front (cached by commit): the alpha bbox
    // bounds both the capture rect and the patch draw, and empty
    // canvases (max alpha ~0) skip patching entirely. This is the
    // single biggest layer-blur cost saver: shell canvases are
    // fullscreen but their content is not.
    struct MaskInfo {
        texture: glint::vulkan::VulkanTexture,
        bbox: Option<Rectangle<i32, Physical>>,
        max_alpha: f32,
    }
    let mut masks: Vec<Option<MaskInfo>> = Vec::with_capacity(entries.len());
    for entry in &entries {
        let (rule_blur, rule_opaque) =
            layer_rule_flags(&state.settings, &entry.namespace, band_name);
        let candidate = blur_layers
            && rule_blur
            && !rule_opaque
            && !entry.opaque
            && program.is_some()
            && entry.rect.intersection(full_rect).is_some();
        let mask = if candidate {
            let huge = i64::from(entry.rect.size.w) * i64::from(entry.rect.size.h) * 100
                > i64::from(full_rect.size.w) * i64::from(full_rect.size.h) * 85;
            // Small surfaces (dock, bar widgets): the quarter-res
            // measure is a synchronizing readback whose result is
            // the full surface anyway; skip it per commit.
            let small = i64::from(entry.rect.size.w) * i64::from(entry.rect.size.h) * 4
                <= i64::from(full_rect.size.w) * i64::from(full_rect.size.h);
            let full_mask = huge || small;
            // A single untiled, axis-aligned surface drawn 1:1 into the
            // full-sized mask texture carries exactly the texture's own
            // alpha channel. Sample that texture directly as the mask and
            // skip allocating/rendering a separate mask image per commit.
            let direct = if full_mask && entry.elements.len() == 1 {
                let element = &entry.elements[0];
                if element.alpha() == 1.0
                    && element.transform() == smithay::utils::Transform::Normal
                    && element.geometry(Scale::from(scale)) == entry.rect
                    && let WaylandSurfaceTexture::Texture(texture) = element.texture()
                    && texture.has_alpha
                    && !texture.is_y_inverted()
                    && texture.width as i32 == entry.rect.size.w
                    && texture.height as i32 == entry.rect.size.h
                    && element.src()
                        == Rectangle::<f64, Buffer>::from_size(
                            (f64::from(texture.width), f64::from(texture.height)).into(),
                        )
                {
                    Some(MaskInfo {
                        texture: texture.clone(),
                        bbox: None,
                        max_alpha: 1.0,
                    })
                } else {
                    None
                }
            } else {
                None
            };
            direct.or_else(|| {
                layer_mask_texture(
                    renderer,
                    state,
                    &entry.surface,
                    entry.rect,
                    scale,
                    &entry.elements,
                    capture_format,
                    band,
                    full_mask,
                )
                .map(|(texture, bbox, max_alpha)| MaskInfo {
                    texture,
                    bbox,
                    max_alpha,
                })
            })
        } else {
            None
        };
        masks.push(mask);
    }
    let mut plans: Vec<Plan> = Vec::with_capacity(entries.len());
    for (entry, mask_info) in entries.iter().zip(masks.iter()) {
        let inner = match mask_info {
            None => None,
            Some(mask_info) if mask_info.max_alpha < 0.02 => None,
            Some(mask_info) => {
                let base = entry.rect.intersection(full_rect);
                match (base, mask_info.bbox) {
                    (Some(base), Some(bbox)) => {
                        let global = Rectangle::new(
                            (entry.rect.loc.x + bbox.loc.x, entry.rect.loc.y + bbox.loc.y)
                                .into(),
                            bbox.size,
                        );
                        global.intersection(base)
                    }
                    (Some(base), None) => Some(base),
                    _ => None,
                }
            }
        };
        match inner {
            None => plans.push(Plan::Skip),
            Some(inner) => {
                if let Some((blurred, sharp)) = xray_pair {
                    // Xray: sample the shared full-frame source
                    // directly — the capture rect is the whole frame
                    // so draw_masked_patch's UV math stays
                    // screen-space.
                    plans.push(Plan::Cached(
                        blurred.clone(),
                        sharp.clone(),
                        Rectangle::from_size(full_rect.size),
                        inner,
                    ));
                    continue;
                }
                let capture = Rectangle::from_extremities(
                    ((inner.loc.x - margin).max(0), (inner.loc.y - margin).max(0)),
                    (
                        (inner.loc.x + inner.size.w + margin).min(size.w),
                        (inner.loc.y + inner.size.h + margin).min(size.h),
                    ),
                );
                // The layer cache tuple (state.rs) carries no
                // capture timestamp; scene-local capture times give
                // bounded-staleness reuse as for window backdrops:
                // <500ms old patches are reused across version bumps
                // (shell canvas ticks intersecting the panel).
                // Exception: during an active edge-resize the scene
                // under glass changes every frame, so age reuse is
                // disabled and the (per-frame bumped) version drives
                // a recapture — frost stays registered to the scene
                // instead of lagging the dragged window. Settled
                // frames recapture and are pixel-identical.
                let capture_age = CHROME_GATE.with(|gate| {
                    gate.borrow()
                        .layer_capture_at
                        .get(&entry.id)
                        .map(|at| at.elapsed())
                });
                let _ = capture_age;
                let cached = state
                    .layer_blur_cache
                    .get(&entry.id)
                    .and_then(|(version, cap, key, tex, sharp, _)| {
                        (*cap == capture
                            && *key == blur_key
                            && *version == state.layer_backdrop_version)
                        .then(|| (tex.clone(), sharp.clone()))
                    });
                match cached {
                    Some((tex, sharp)) => plans.push(Plan::Cached(tex, sharp, capture, inner)),
                    None => plans.push(Plan::Miss(capture, inner)),
                }
            }
        }
    }

    if crate::state::Kitwm::zdebug() {
        tracing::debug!(
            band = ?band,
            program_ready = program.is_some(),
            misses = plans.iter().filter(|p| matches!(p, Plan::Miss(_, _))).count(),
            version = state.layer_backdrop_version,
            "layer glass state"
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_masked_patch(
        frame: &mut glint::vulkan::NativeFrame<'_>,
        entry_rect: Rectangle<i32, Physical>,
        inner: Rectangle<i32, Physical>,
        blur_tex: &glint::vulkan::VulkanTexture,
        sharp_tex: &glint::vulkan::VulkanTexture,
        capture: Rectangle<i32, Physical>,
        mask: &glint::vulkan::VulkanTexture,
        // Surface-local rect the mask texture covers (its alpha bbox,
        // padded; the full surface rect for fallback masks).
        mask_bbox: Rectangle<i32, Physical>,
        alpha: f32,
        program: &std::sync::Arc<glint::vulkan::Program>,
    ) {
        use smithay::backend::renderer::gles::{Uniform, UniformValue};
        if blur_tex.width as i32 != capture.size.w
            || blur_tex.height as i32 != capture.size.h
            || sharp_tex.width as i32 != capture.size.w
            || sharp_tex.height as i32 != capture.size.h
            || mask.width as i32 != mask_bbox.size.w
            || mask.height as i32 != mask_bbox.size.h
        {
            return;
        }
        let bw = blur_tex.width as f32;
        let bh = blur_tex.height as f32;
        let mw = mask.width as f32;
        let mh = mask.height as f32;
        thread_local! {
            static MASK_TEXTURES: std::cell::RefCell<
                std::collections::HashMap<String, glint::vulkan::VulkanTexture>,
            > = std::cell::RefCell::new(std::collections::HashMap::new());
        }
        let uniforms = [
            Uniform::new(
                "blur_min",
                UniformValue::_2f(
                    (inner.loc.x - capture.loc.x) as f32 / bw,
                    (inner.loc.y - capture.loc.y) as f32 / bh,
                ),
            ),
            Uniform::new(
                "blur_max",
                UniformValue::_2f(
                    (inner.loc.x + inner.size.w - capture.loc.x) as f32 / bw,
                    (inner.loc.y + inner.size.h - capture.loc.y) as f32 / bh,
                ),
            ),
            Uniform::new(
                "mask_min",
                UniformValue::_2f(
                    (inner.loc.x - entry_rect.loc.x - mask_bbox.loc.x) as f32 / mw,
                    (inner.loc.y - entry_rect.loc.y - mask_bbox.loc.y) as f32 / mh,
                ),
            ),
            Uniform::new(
                "mask_max",
                UniformValue::_2f(
                    (inner.loc.x + inner.size.w - entry_rect.loc.x - mask_bbox.loc.x) as f32
                        / mw,
                    (inner.loc.y + inner.size.h - entry_rect.loc.y - mask_bbox.loc.y) as f32
                        / mh,
                ),
            ),
            Uniform::new("alpha", UniformValue::_1f(alpha)),
        ];
        let result = MASK_TEXTURES.with(|cell| {
            let mut textures = cell.borrow_mut();
            for (name, tex) in [
                ("clarion_tex", blur_tex.clone()),
                ("clarion_sharp", sharp_tex.clone()),
                ("clarion_mask", mask.clone()),
            ] {
                if let Some(v) = textures.get_mut(name) {
                    *v = tex;
                } else {
                    textures.insert(name.to_owned(), tex);
                }
            }
            let result = frame.draw_animation_shader(
                program,
                &textures,
                &uniforms,
                Rectangle::<f64, Buffer>::new((0.0, 0.0).into(), (1.0, 1.0).into()),
                inner,
                &[Rectangle::from_size(inner.size)],
            );
            // The draw cloned its texture references into the frame;
            // release this cache's extra holds so retired glass captures
            // can be recycled/reused instead of staying pinned.
            textures.clear();
            result
        });
        if let Err(err) = result {
            tracing::warn!(?err, "layer glass masked draw failed");
        }
    }

    // Fast path: every entry is cached/skipped, so the whole band is
    // one frame submission (patch-then-surface per entry).
    if program.is_some() && plans.iter().all(|plan| !matches!(plan, Plan::Miss(_, _))) {
        let mut framebuffer = renderer.bind(target)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
        let mut frame = loop {
            match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
                Ok(frame) => break frame,
                Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(err) => return Err(err.into()),
            }
        };
        for ((entry, plan), mask_info) in
            entries.iter().zip(plans.iter()).zip(masks.iter())
        {
            if let (
                Plan::Cached(blur_tex, sharp_tex, capture, inner),
                Some(mask_info),
                Some(program),
            ) = (plan, mask_info, &program)
            {
                draw_masked_patch(
                    &mut frame,
                    entry.rect,
                    *inner,
                    blur_tex,
                    sharp_tex,
                    *capture,
                    &mask_info.texture,
                    mask_info
                        .bbox
                        .unwrap_or_else(|| Rectangle::from_size(entry.rect.size)),
                    entry.fade_alpha,
                    program,
                );
            }
            frame.set_content_alpha(entry.fade_alpha);
            draw_surface(&mut frame, entry)?;
            frame.set_content_alpha(1.0);
        }
        let _sync = frame.finish()?;
        return Ok(());
    }

    // Sequential path: capture each miss after earlier entries drew.
    for ((entry, plan), mask_info) in entries.iter().zip(plans.iter()).zip(masks.iter()) {
        let mut prepared: Option<glint::vulkan::PreparedBlur> = None;
        let mut prepared_patch: Option<(
            Rectangle<i32, Physical>,
            glint::vulkan::VulkanTexture,
            Rectangle<i32, Physical>,
        )> = None;
        let mut patch_data = match plan {
            Plan::Skip => None,
            Plan::Cached(tex, sharp, capture, inner) => {
                Some((tex.clone(), sharp.clone(), *capture, *inner))
            }
            Plan::Miss(capture, inner) => {
                let capture_size: smithay::utils::Size<i32, Buffer> =
                    (capture.size.w, capture.size.h).into();
                let started = std::time::Instant::now();
                // Reuse the previous capture/blur textures for this entry
                // when the miss is a fresh backdrop (the common case for
                // an animating scene under glass): the cache entry was
                // marked stale, not dropped. Otherwise a 60fps visualiser
                // under the dock allocates new Vulkan images every frame.
                let mut reusable_sharp = None;
                if let Some((_, _, _, old_blurred, old_sharp, _)) =
                    state.layer_blur_cache.remove(&entry.id)
                {
                    if old_sharp.width == capture.size.w as u32
                        && old_sharp.height == capture.size.h as u32
                        && old_sharp.format() == Some(capture_format)
                    {
                        reusable_sharp = Some(old_sharp);
                    } else {
                        renderer.recycle_offscreen(old_sharp);
                    }
                    // Drop the stale blurred output before blur.render so
                    // NativeBlur can rotate its own retired output back in.
                    drop(old_blurred);
                }
                // One capture serves both the sharp replacement mix
                // and the blur input (the blur job only reads it).
                let sharp = match reusable_sharp {
                    Some(sharp) => Ok(sharp),
                    None => renderer.create_buffer(capture_format, capture_size),
                };
                match sharp {
                    Ok(sharp) => match blur.prepare_in_frame(renderer, &sharp, options) {
                        Ok(job) => {
                            prepared = Some(job);
                            prepared_patch = Some((*capture, sharp, *inner));
                        }
                        Err(err) => {
                            tracing::warn!(?err, "layer backdrop blur failed");
                        }
                    },
                    Err(err) => {
                        tracing::warn!(?err, "layer backdrop texture allocation failed");
                    }
                }
                if started.elapsed() > std::time::Duration::from_millis(100) {
                    tracing::warn!(
                        elapsed = ?started.elapsed(),
                        size = ?capture_size,
                        "slow layer backdrop capture"
                    );
                }
                None
            }
        };

        let mut framebuffer = renderer.bind(target)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
        let mut frame = loop {
            match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
                Ok(frame) => break frame,
                Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(err) => return Err(err.into()),
            }
        };
        if let (Some(job), Some((capture, sharp, inner))) = (prepared, prepared_patch) {
            let captured = frame.capture_into(&sharp, (capture.loc.x, capture.loc.y).into());
            match captured.map_err(|err| {
                tracing::warn!(?err, "layer backdrop capture failed");
            }) {
                Ok(()) => match job.render(&mut frame) {
                    Ok(tex) => {
                        if program.is_some() {
                            state.layer_blur_cache.insert(
                                entry.id.clone(),
                                (
                                    state.layer_backdrop_version,
                                    capture,
                                    blur_key,
                                    tex.clone(),
                                    sharp.clone(),
                                    band,
                                ),
                            );
                            CHROME_GATE.with(|gate| {
                                gate.borrow_mut()
                                    .layer_capture_at
                                    .insert(entry.id.clone(), std::time::Instant::now());
                            });
                        }
                        patch_data = Some((tex, sharp, capture, inner));
                    }
                    Err(err) => {
                        tracing::warn!(?err, "layer backdrop blur failed");
                    }
                },
                Err(()) => {}
            }
        }
        if let (Some((blur_tex, sharp_tex, capture, inner)), Some(info), Some(program)) =
            (&patch_data, &mask_info, &program)
        {
            draw_masked_patch(
                &mut frame,
                entry.rect,
                *inner,
                blur_tex,
                sharp_tex,
                *capture,
                &info.texture,
                info.bbox
                    .unwrap_or_else(|| Rectangle::from_size(entry.rect.size)),
                entry.fade_alpha,
                program,
            );
        }
        frame.set_content_alpha(entry.fade_alpha);
            draw_surface(&mut frame, entry)?;
            frame.set_content_alpha(1.0);
        let _sync = frame.finish()?;
    }
    if crate::state::Kitwm::zdebug() {
        tracing::debug!(band = ?band, "layer glass sequential done");
    }
    Ok(())
}

pub fn draw_closing(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
    blur: &mut glint::vulkan::NativeBlur,
    clean: Option<&glint::vulkan::VulkanTexture>,
) -> anyhow::Result<()> {
    use smithay::backend::renderer::element::AsRenderElements as _;
    use smithay::backend::renderer::{Bind, Frame as _, Texture as _};

    // Closing is the one snapshot case (Hyprland windowsOut keeps the
    // last texture): the surface may already be gone, so capture the
    // whole frame once — backdrop blur, shadow, content, titlebar,
    // border — then shrink/fade it live-recomputed each frame.
    let close_ms = state.settings.effects.close_ms as f64;
    let curve = state.settings.effects.close_curve.to_curve_kind();
    let fade_curve = state.settings.effects.fade_out_curve.to_curve_kind();
    let fade_ms = state.settings.effects.fade_out_ms;
    let close_zoom = f64::from(state.settings.effects.close_zoom.clamp(0.05, 1.0));
    // Expiry covers the longer of shrink/fade settle times (springs
    // settle on their own physics, not the nominal durations).
    let close_settle_ms =
        curve.settle_duration(std::time::Duration::from_millis(close_ms as u64)).as_millis() as f64;
    let fade_settle_ms = if fade_ms > 0 {
        fade_curve
            .settle_duration(std::time::Duration::from_millis(fade_ms))
            .as_millis() as f64
    } else {
        0.0
    };
    let ghost_ms = close_settle_ms.max(fade_settle_ms).max(1.0);

    struct Ghost {
        window: smithay::desktop::Window,
        rect: Rectangle<i32, Physical>,
        origin: Point<i32, Physical>,
        started: std::time::Instant,
    }
    let mut ghosts: Vec<Ghost> = Vec::new();
    let mut finished: Vec<smithay::desktop::Window> = Vec::new();
    for view in &state.views {
        for client in &view.clients {
            let Some(started) = client.closing_since else {
                continue;
            };
            // Expiry must cover the longer of shrink/fade: fade_out
            // can outlast close_ms and previously popped mid-fade.
            let t = started.elapsed().as_secs_f64() * 1000.0 / ghost_ms;
            if close_ms <= 0.0 || t >= 1.0 {
                finished.push(client.window.clone());
                continue;
            }
            let Some(frame) = client.frame.as_ref() else {
                continue;
            };
            let inset = crate::state::window_inset(&client.window);
            let origin: Point<i32, Physical> = (
                ((f64::from(frame.content.loc.x - frame.outer().loc.x - inset.x)) * scale).round()
                    as i32,
                ((f64::from(
                    (frame.content.loc.y - frame.outer().loc.y) - inset.y,
                )) * scale)
                    .round() as i32,
            )
                .into();
            ghosts.push(Ghost {
                window: client.window.clone(),
                rect: phys_rect(frame.outer(), scale),
                origin,
                started,
            });
        }
    }
    for window in &finished {
        state.finish_closing(window);
    }
    if close_ms <= 0.0 || ghosts.is_empty() {
        return Ok(());
    }
    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];

    let mut just_captured: Vec<smithay::desktop::Window> = Vec::new();
    for ghost in &ghosts {
        if !state
            .closing_snapshots
            .iter()
            .any(|(window, _)| window == &ghost.window)
        {
            let outer_phys = ghost.rect;
            let _target_rect = Rectangle::from_size(size);
            // Bake at the live mapped opacity, like the genie.
            let live_alpha = state
                .views
                .iter()
                .flat_map(|view| view.clients.iter())
                .find(|client| client.window == ghost.window)
                .map_or(1.0, |client| {
                    let focused = state.focused.as_ref() == Some(&ghost.window);
                    let base = if focused {
                        state.settings.appearance.active_opacity
                    } else {
                        state.settings.appearance.inactive_opacity
                    };
                    let (_, eff_opacity, _) =
                        crate::decor::effective_light(&state.settings, client);
                    (base * eff_opacity).clamp(0.0, 1.0)
                });
            let mut elements: Vec<
                smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
                    glint::vulkan::NativeRenderer,
                >,
            > = ghost
                .window
                .render_elements(renderer, ghost.origin, Scale::from(scale), live_alpha);
            elements.reverse();
            let mut captured = false;
            if elements.is_empty()
                && let Some(clean_tex) = clean
                && outer_phys.loc.x >= 0
                && outer_phys.loc.y >= 0
                && outer_phys.loc.x + outer_phys.size.w <= size.w
                && outer_phys.loc.y + outer_phys.size.h <= size.h
            {
                let capture_format = target.format().unwrap_or(Fourcc::Abgr8888);
                let capture_size: smithay::utils::Size<i32, Buffer> =
                    (outer_phys.size.w, outer_phys.size.h).into();
                if let Ok(mut texture) = renderer.create_buffer(capture_format, capture_size) {
                    let mut clean_clone = clean_tex.clone();
                    if capture_target_region(
                        renderer,
                        &mut clean_clone,
                        &mut texture,
                        (outer_phys.loc.x, outer_phys.loc.y).into(),
                    )
                    .is_ok()
                    {
                        state
                            .closing_snapshots
                            .push((ghost.window.clone(), texture));
                        captured = true;
                    }
                }
            }
            if !captured && !elements.is_empty() {
                let capture_format = target.format().unwrap_or(Fourcc::Abgr8888);
                let capture_size: smithay::utils::Size<i32, Buffer> =
                    (outer_phys.size.w, outer_phys.size.h).into();
                let Ok(mut texture) = renderer.create_buffer(capture_format, capture_size) else {
                    continue;
                };
                let client_ref = state
                    .views
                    .iter()
                    .flat_map(|view| view.clients.iter())
                    .find(|client| client.window == ghost.window);
                let frame_outer = client_ref
                    .and_then(|c| c.frame.as_ref().map(|f| f.outer()))
                    .unwrap_or_else(|| {
                        Rectangle::new(
                            (0, 0).into(),
                            Size::<i32, smithay::utils::Logical>::from((
                                outer_phys.size.w.max(1),
                                outer_phys.size.h.max(1),
                            )),
                        )
                    });
                let content_logical = client_ref
                    .and_then(|c| c.frame.as_ref().map(|f| f.content))
                    .unwrap_or(frame_outer);
                let bar_element = client_ref.and_then(|client| {
                    let frame = client.frame.as_ref()?;
                    let bar = frame.bar?;
                    let loc = client.titlebar.texture_location(bar.loc);
                    titlebar_element(
                        renderer,
                        &client.titlebar.buffer,
                        Point::from((
                            loc.x - frame_outer.loc.x,
                            loc.y - frame_outer.loc.y,
                        )),
                        Size::<i32, Buffer>::from((
                            bar.size.w + client.titlebar.pad * 2,
                            bar.size.h + client.titlebar.pad * 2,
                        )),
                        client.titlebar.texture_size(),
                        scale,
                    )
                });
                let border_elem = client_ref.and_then(|client| {
                    let border = client.border.as_ref()?;
                    border_element(
                        renderer,
                        Rectangle::new(
                            (
                                content_logical.loc.x - frame_outer.loc.x,
                                content_logical.loc.y - frame_outer.loc.y,
                            )
                                .into(),
                            content_logical.size,
                        ),
                        border,
                        scale,
                    )
                });
                let render_size: smithay::utils::Size<i32, Physical> =
                    (outer_phys.size.w, outer_phys.size.h).into();
                // GPU-path windows have no CPU border texture (see the
                // genie bake in genie.rs): draw the spec border into the
                // ghost snapshot at the live path's rect or the ghost
                // loses its border too.
                let gpu_border = client_ref.and_then(|client| {
                    let focused = state.focused.as_ref() == Some(&ghost.window);
                    // Rect variant: a closing client's frame may already
                    // be cleared by the time the ghost bake runs.
                    let bar_present = client
                        .frame
                        .as_ref()
                        .is_some_and(|frame| frame.bar.is_some());
                    let spec = crate::decor::gpu_border_spec_rect(
                        &state.settings,
                        client,
                        focused,
                        bar_present,
                    )?;
                    let dst = if spec.include_titlebar {
                        Rectangle::from_size(render_size)
                    } else {
                        phys_rect(
                            Rectangle::new(
                                (
                                    content_logical.loc.x - frame_outer.loc.x,
                                    content_logical.loc.y - frame_outer.loc.y,
                                )
                                    .into(),
                                content_logical.size,
                            ),
                            scale,
                        )
                    };
                    Some((spec, dst))
                });
                let result = (|| -> anyhow::Result<()> {
                    let mut framebuffer = renderer.bind(&mut texture)?;
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_millis(12);
                    let mut frame = loop {
                        match renderer.render(
                            &mut framebuffer,
                            render_size,
                            smithay::utils::Transform::Normal,
                        ) {
                            Ok(frame) => break frame,
                            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                                std::thread::sleep(std::time::Duration::from_millis(1));
                            }
                            Err(err) => return Err(err.into()),
                        }
                    };
                    let capture_full = [Rectangle::from_size(render_size)];
                    frame.clear([0.0, 0.0, 0.0, 0.0].into(), &capture_full)?;
                    for element in &elements {
                        draw_element(&mut frame, element, &capture_full, scale, None)?;
                    }
                    frame.set_content_alpha(live_alpha);
                    if let Some(element) = &bar_element {
                        draw_element(&mut frame, element, &capture_full, scale, None)?;
                    }
                    if let Some((spec, dst)) = &gpu_border {
                        if let Err(err) = draw_gpu_border(&mut frame, spec, *dst, scale, live_alpha)
                        {
                            tracing::warn!(?err, "closing ghost gpu border draw failed; skipping border");
                        }
                    } else if let Some(element) = &border_elem {
                        draw_element(&mut frame, element, &capture_full, scale, None)?;
                    }
                    frame.set_content_alpha(1.0);
                    let _sync = frame.finish()?;
                    // Final silhouette mask (see genie bake): no
                    // square raster corners in the ghost.
                    let base_r = client_ref.map_or(0, |client| {
                        crate::decor::effective_light(&state.settings, client)
                            .0
                            .max(0)
                    });
                    let attached_r = client_ref.is_some_and(|client| {
                        client.titlebar_visible
                            && client
                                .frame
                                .as_ref()
                                .is_some_and(|f| f.bar.is_some())
                            && state.settings.titlebar.attached
                    });
                    let top_r = if attached_r {
                        state.settings.titlebar_effective_radii().0 as i32
                    } else {
                        base_r
                    };
                    let radii = [top_r, top_r, base_r, base_r]
                        .map(|r| r as f32 * scale as f32);
                    let mut masked = renderer.create_buffer(
                        capture_format,
                        Size::<i32, Buffer>::from((render_size.w, render_size.h)),
                    )?;
                    let mut mfb = renderer.bind(&mut masked)?;
                    let mut mframe = renderer.render(
                        &mut mfb,
                        render_size,
                        smithay::utils::Transform::Normal,
                    )?;
                    mframe.set_corner_radii(radii);
                    mframe.clear([0.0, 0.0, 0.0, 0.0].into(), &capture_full)?;
                    mframe.render_texture_from_to(
                        &texture,
                        Rectangle::<f64, Buffer>::from_size((
                            f64::from(render_size.w),
                            f64::from(render_size.h),
                        )
                            .into()),
                        Rectangle::from_size(render_size),
                        &capture_full,
                        &[],
                        smithay::utils::Transform::Normal,
                        1.0,
                    )?;
                    let _msync = mframe.finish()?;
                    texture = masked;
                    Ok(())
                })();
                if result.is_ok() {
                    state
                        .closing_snapshots
                        .push((ghost.window.clone(), texture));
                    captured = true;
                }
            }
            if captured {
                just_captured.push(ghost.window.clone());
                for view in &mut state.views {
                    for client in &mut view.clients {
                        if client.window == ghost.window {
                            client.closing_since = Some(std::time::Instant::now());
                        }
                    }
                }
            }
        }
        let e = f64::from(curve.eval_progress(
            ghost.started.elapsed(),
            std::time::Duration::from_millis(close_ms as u64),
        ));
        let fade_begin = f64::from(state.settings.effects.fade_out_begin.clamp(0.0, 1.0));
        let alpha = (if just_captured.contains(&ghost.window) {
            fade_begin
        } else if fade_ms > 0 {
            let fe = f64::from(fade_curve.eval_progress(
                ghost.started.elapsed(),
                std::time::Duration::from_millis(fade_ms),
            ));
            fade_begin * (1.0 - fe)
        } else {
            fade_begin * (1.0 - e)
        })
        .clamp(0.0, 1.0) as f32;
        let Some((_, snapshot)) = state
            .closing_snapshots
            .iter()
            .find(|(window, _)| window == &ghost.window)
            .cloned()
        else {
            // No snapshot and no live elements: nothing to draw.
            continue;
        };
        if alpha <= 0.001 {
            continue;
        }
        let shrink = (1.0 - (1.0 - close_zoom) * e).max(0.05);
        let dw = (ghost.rect.size.w as f64 * shrink).round() as i32;
        let dh = (ghost.rect.size.h as f64 * shrink).round() as i32;
        let dest = Rectangle::<i32, Physical>::new(
            (
                ghost.rect.loc.x + (ghost.rect.size.w - dw) / 2,
                ghost.rect.loc.y + (ghost.rect.size.h - dh) / 2,
            )
                .into(),
            (dw.max(1), dh.max(1)).into(),
        );
        let source = Rectangle::<f64, Buffer>::from_size(
            (f64::from(snapshot.width), f64::from(snapshot.height)).into(),
        );
        // Live screen-space backdrop for the shrinking ghost: capture
        // the target behind the current dest rect each frame and blur it
        // there, so the glass shows the real scene instead of a scaled
        // crop from close-start. The content snapshot stays frozen.
        let backdrop_rect = dest.intersection(Rectangle::from_size(size));
        let live_blurred = if state.settings.effects.blur_enabled {
            backdrop_rect.and_then(|rect| {
                live_blur_region(renderer, target, rect, blur, &state.settings)
            })
        } else {
            None
        };
        let mut framebuffer = renderer.bind(target)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
        let mut frame = loop {
            match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
                Ok(frame) => break frame,
                Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Err(err) => return Err(err.into()),
            }
        };
        let client_ref = state
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| client.window == ghost.window);
        let ghost_radii = {
            let base = client_ref.map_or(0, |client| {
                crate::decor::effective_light(&state.settings, client)
                    .0
                    .max(0)
            });
            let attached = client_ref.is_some_and(|client| {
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
            [top, top, base, base].map(|r| r as f32 * scale as f32 * shrink as f32)
        };
        // Live analytic shadow at the current shrinking geometry: blurred
        // in screen space, not baked into the frozen content snapshot.
        if let Some(client) = client_ref {
            let focused = state.focused.as_ref() == Some(&ghost.window);
            if let Some(mut spec) = crate::decor::gpu_shadow_spec_rect(
                &state.settings,
                client,
                focused,
                smithay::utils::Rectangle::<i32, smithay::utils::Logical>::new(
                    (0, 0).into(),
                    (dest.size.w, dest.size.h).into(),
                ),
            ) {
                spec.radii = ghost_radii.map(|r| r / scale as f32);
                let (_, eff_opacity, _) = crate::decor::effective_light(&state.settings, client);
                let base = if focused {
                    state.settings.appearance.active_opacity
                } else {
                    state.settings.appearance.inactive_opacity
                };
                let live_alpha = (base * eff_opacity).clamp(0.0, 1.0) as f32;
                if let Err(err) = draw_gpu_shadow(
                    &mut frame,
                    &spec,
                    dest,
                    scale,
                    alpha * live_alpha,
                ) {
                    tracing::warn!(?err, "closing ghost shadow draw failed");
                }
            }
        }
        if let (Some(blurred), Some(rect)) = (&live_blurred, backdrop_rect) {
            // Corner radii are dst-relative; when the target clips an
            // offscreen edge, only corners still on the window keep the
            // rounding (a clipped screen edge is a flat cut, not a corner).
            let mut radii = ghost_radii;
            let dest_right = dest.loc.x + dest.size.w;
            let dest_bottom = dest.loc.y + dest.size.h;
            let rect_right = rect.loc.x + rect.size.w;
            let rect_bottom = rect.loc.y + rect.size.h;
            if rect.loc.x != dest.loc.x || rect.loc.y != dest.loc.y {
                radii[0] = 0.0;
            }
            if rect_right != dest_right || rect.loc.y != dest.loc.y {
                radii[1] = 0.0;
            }
            if rect_right != dest_right || rect_bottom != dest_bottom {
                radii[2] = 0.0;
            }
            if rect.loc.x != dest.loc.x || rect_bottom != dest_bottom {
                radii[3] = 0.0;
            }
            frame.set_corner_radii(radii);
            let bsrc = Rectangle::<f64, Buffer>::from_size((
                f64::from(blurred.width),
                f64::from(blurred.height),
            )
            .into());
            frame.render_texture_from_to(
                blurred,
                bsrc,
                rect,
                &full,
                &[],
                smithay::utils::Transform::Normal,
                alpha.sqrt(),
            )?;
        }
        frame.set_corner_radii(ghost_radii);
        frame.render_texture_from_to(
            &snapshot,
            source,
            dest,
            &full,
            &[],
            smithay::utils::Transform::Normal,
            alpha,
        )?;
        frame.set_corner_radii([0.0; 4]);
        let _sync = frame.finish()?;
    }
    Ok(())
}

/// Draws overlay-flagged windows above the Overlay layer band
/// (gsr-ui-style fullscreen overlays). The normal window pass
/// skips them via DRAW_OVERLAY_ONLY.
pub fn draw_overlay_windows(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
    now: std::time::Instant,
) -> anyhow::Result<()> {
    let prev = WINDOW_DRAW_PASS.with(|c| c.replace(WindowDrawPass::Overlay));
    let result = draw_windows(renderer, target, state, scale, now);
    WINDOW_DRAW_PASS.with(|c| c.set(prev));
    result
}

/// Fullscreen windows (and OR X11 menus) drawn between the Top and
/// Overlay layer bands.
pub fn draw_fullscreen_windows(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
    now: std::time::Instant,
) -> anyhow::Result<()> {
    let prev = WINDOW_DRAW_PASS.with(|c| c.replace(WindowDrawPass::Fullscreen));
    let result = draw_windows(renderer, target, state, scale, now);
    WINDOW_DRAW_PASS.with(|c| c.set(prev));
    result
}

/// Clears finished maximize animations (live morph happens in the
/// window draw paths through the visual rect).
pub fn draw_maximize(
    _renderer: &mut glint::vulkan::NativeRenderer,
    _target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    _scale: f64,
    now: std::time::Instant,
) -> anyhow::Result<()> {
    if state.settings.effects.maximize_ms == 0 {
        // Never strand a maximize anim: content/titlebar draws skip
        // clients with a live anim, so a runtime-disable would hide
        // the window permanently.
        for view in &mut state.views {
            for client in &mut view.clients {
                client.maximize_anim = None;
            }
        }
        return Ok(());
    }
    for view in &mut state.views {
        for client in &mut view.clients {
            if client.maximize_anim.is_some()
                && crate::state::maximize_progress(client, &state.settings, now).is_none()
            {
                client.maximize_anim = None;
                state.anim.cancel(crate::anim_tree::AnimKey::new(
                    client.id,
                    crate::anim_tree::Leaf::WindowsMove,
                ));
            }
        }
    }
    Ok(())
}

/// Captures a window's surface tree into an offscreen texture (overview /
/// switcher thumbnails). Returns None on failure.
#[allow(dead_code)] // Kept for overview and switcher thumbnail capture.
pub(crate) fn capture_window_texture(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &glint::vulkan::VulkanTexture,
    window: &smithay::desktop::Window,
    width: i32,
    height: i32,
    scale: f64,
) -> Option<glint::vulkan::VulkanTexture> {
    use smithay::backend::renderer::element::AsRenderElements as _;
    let format = target.format().unwrap_or(Fourcc::Abgr8888);
    let size: smithay::utils::Size<i32, Buffer> = (width, height).into();
    let mut texture = renderer.create_buffer(format, size).ok()?;
    let elements: Vec<
        smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
            glint::vulkan::NativeRenderer,
        >,
    > = window.render_elements(renderer, (0, 0).into(), Scale::from(scale), 1.0);
    let render_size: smithay::utils::Size<i32, Physical> = (width, height).into();
    let mut framebuffer = renderer.bind(&mut texture).ok()?;
    // Never stall the overview on a busy queue: try for 2ms, then
    // leave the placeholder and retry on a later present.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2);
    let mut frame = loop {
        match renderer.render(
            &mut framebuffer,
            render_size,
            smithay::utils::Transform::Normal,
        ) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_micros(100));
            }
            Err(_) => return None,
        }
    };
    let full = [Rectangle::from_size(render_size)];
    frame.clear([0.0, 0.0, 0.0, 0.0].into(), &full).ok()?;
    for element in elements.iter().rev() {
        draw_element(&mut frame, element, &full, scale, None).ok()?;
    }
    let _sync = frame.finish().ok()?;
    let _deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    Some(texture)
}

/// Draws the overview grid: dimmed desktop with window thumbnails.
/// Captures thumbnails lazily on first draw; click handling lives in input.
pub fn draw_overview(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
) -> anyhow::Result<()> {
    use smithay::backend::renderer::element::AsRenderElements as _;
    if state.overview.is_none() {
        return Ok(());
    }
    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];

    // Populate the grid once (cheap), then capture one thumbnail per
    // present. Opening the grid used to render every window into a
    // texture in the first frame — with blur-heavy windows that
    // stalled the compositor for a noticeable moment.
    if state
        .overview
        .as_ref()
        .is_some_and(|o| o.windows.is_empty())
    {
        let windows: Vec<smithay::desktop::Window> = state
            .views
            .first()
            .map(|view| {
                view.visible()
                    .iter()
                    .map(|client| client.window.clone())
                    .collect()
            })
            .unwrap_or_default();
        let count = windows.len().max(1);
        let cols = ((count as f64).sqrt().ceil() as i32).max(1);
        let margin = (32.0 * scale) as i32;
        let gap = (16.0 * scale) as i32;
        let cell_w = ((size.w - margin * 2 - gap * (cols - 1)).max(1)) / cols.max(1);
        let cell_h = (cell_w as f64 * 0.62) as i32;
        let rows = ((count as i32) + cols - 1) / cols.max(1);
        let total_h = rows * cell_h + (rows - 1) * gap;
        let origin_x = margin;
        let origin_y = ((size.h - total_h) / 2).max(margin);
        let mut cell_rects = Vec::new();
        for i in 0..count {
            let col = i % cols.max(1) as usize;
            let row = i / cols.max(1) as usize;
            cell_rects.push(Rectangle::new(
                (
                    origin_x + col as i32 * (cell_w + gap),
                    origin_y + row as i32 * (cell_h + gap),
                )
                    .into(),
                (cell_w, cell_h).into(),
            ));
        }
        let placeholder = renderer
            .create_buffer(Fourcc::Abgr8888, (1, 1).into())
            .unwrap_or_else(|_| texture_placeholder(renderer));
        let snapshots = vec![placeholder; count];
        if let Some(overview) = state.overview.as_mut() {
            overview.windows = windows;
            overview.snapshots = snapshots;
            overview.cell_rects = cell_rects;
            overview.captured = vec![false; count];
        }
    }
    // Live thumbnails: no offscreen captures at all. Each window's
    // elements are collected once and drawn scaled into its cell, which
    // removes the capture pass (and its busy-queue stalls) entirely.
    let windows = state
        .overview
        .as_ref()
        .map(|overview| overview.windows.clone())
        .unwrap_or_default();
    let cell_rects = state
        .overview
        .as_ref()
        .map(|overview| overview.cell_rects.clone())
        .unwrap_or_default();
    let mut live: Vec<(
        usize,
        Rectangle<i32, Physical>,
        Vec<
            smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
                glint::vulkan::NativeRenderer,
            >,
        >,
    )> = Vec::new();
    for (i, window) in windows.iter().enumerate() {
        let Some(client) = state
            .views
            .iter()
            .flat_map(|view| view.clients.iter())
            .find(|client| &client.window == window)
        else {
            continue;
        };
        let Some(frame_data) = client.frame.as_ref() else {
            continue;
        };
        let content_phys = phys_rect(frame_data.content, scale);
        let location: smithay::utils::Point<i32, Physical> =
            frame_data.content.loc.to_physical_precise_round(scale);
        let elements = window
            .render_elements::<
                smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
                    glint::vulkan::NativeRenderer,
                >,
            >(renderer, location, smithay::utils::Scale::from(scale), 1.0);
        live.push((i, content_phys, elements));
    }
    let focused = state.focused.clone();

    let mut framebuffer = renderer.bind(target)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => return Err(err.into()),
        }
    };
    frame.draw_solid(
        Rectangle::from_size(size),
        &full,
        smithay::backend::renderer::Color32F::new(0.0, 0.0, 0.0, 0.55),
    )?;
    for (i, content_phys, elements) in &live {
        let Some(cell) = cell_rects.get(*i) else {
            continue;
        };
        for element in elements.iter().rev() {
            draw_element_scaled(
                &mut frame,
                element,
                &full,
                scale,
                Some(*cell),
                Some((*content_phys, *cell)),
            )?;
        }
        if focused.as_ref() == windows.get(*i) {
            let t = ((3.0 * scale).round() as i32).max(2);
            let color = smithay::backend::renderer::Color32F::new(0.4, 0.7, 1.0, 1.0);
            for rect in [
                Rectangle::new(cell.loc, (cell.size.w, t).into()),
                Rectangle::new(
                    (cell.loc.x, cell.loc.y + cell.size.h - t).into(),
                    (cell.size.w, t).into(),
                ),
                Rectangle::new(cell.loc, (t, cell.size.h).into()),
                Rectangle::new(
                    (cell.loc.x + cell.size.w - t, cell.loc.y).into(),
                    (t, cell.size.h).into(),
                ),
            ] {
                frame.draw_solid(rect, &full, color)?;
            }
        }
    }
    let _sync = frame.finish()?;
    let _deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    Ok(())
}

fn texture_placeholder(
    renderer: &mut glint::vulkan::NativeRenderer,
) -> glint::vulkan::VulkanTexture {
    renderer
        .create_buffer(Fourcc::Abgr8888, (1, 1).into())
        .expect("1x1 placeholder texture")
}

/// Draws the alt-tab style switcher panel while it is fresh (<1.5s).
pub fn draw_switcher(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
) -> anyhow::Result<()> {
    let Some(switcher) = state.switcher.as_ref() else {
        return Ok(());
    };
    if switcher.started.elapsed() > std::time::Duration::from_millis(4000) {
        state.switcher = None;
        return Ok(());
    }
    let selected = switcher.index;
    let windows: Vec<(smithay::desktop::Window, String, String)> = state
        .views
        .iter()
        .flat_map(|view| view.clients.iter())
        .filter(|client| !client.minimized)
        .map(|client| {
            let (title, app) = crate::state::window_title(&client.window);
            (
                client.window.clone(),
                if title.is_empty() { app.clone() } else { title },
                app,
            )
        })
        .collect();
    if windows.is_empty() {
        state.switcher = None;
        return Ok(());
    }
    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];
    let row_h = (34.0 * scale).round() as i32;
    let panel_w = ((520.0 * scale).round() as i32).min((size.w as f64 * 0.8) as i32);
    let panel_h = row_h * windows.len() as i32 + (12.0 * scale).round() as i32;
    let panel: Rectangle<i32, Physical> = Rectangle::new(
        ((size.w - panel_w) / 2, (size.h - panel_h) / 2).into(),
        (panel_w, panel_h).into(),
    );

    // Text buffer for titles.
    let stride = panel_w.max(1) as usize * 4;
    let mut pixels = vec![0u8; stride * panel_h.max(1) as usize];
    for y in 0..panel_h.max(0) {
        for x in 0..panel_w.max(0) {
            let idx = ((y as usize) * stride) + (x as usize) * 4;
            let (r, g, b, a) = if (y as usize) % (row_h.max(1) as usize) < (row_h.max(1) as usize) {
                (24.0f32, 26.0f32, 32.0f32, 0.92f32)
            } else {
                (24.0, 26.0, 32.0, 0.92)
            };
            pixels[idx] = (b * a) as u8;
            pixels[idx + 1] = (g * a) as u8;
            pixels[idx + 2] = (r * a) as u8;
            pixels[idx + 3] = (a * 255.0) as u8;
        }
    }
    if let Some(font) = crate::titlebar::load_font("Google Sans Flex", 600) {
        let font_size = 15.0 * scale as f32;
        for (i, (_, title, _)) in windows.iter().enumerate() {
            let y = (6.0 * scale) as i32 + i as i32 * row_h;
            let layout = crate::titlebar::layout_text(&font, title, font_size);
            crate::titlebar::draw_text(
                &mut pixels,
                stride,
                &layout,
                14.0 * scale as f32,
                y as f32 + font_size,
                (0.0, f32::MAX),
                [0.92, 0.92, 0.95, 1.0],
            );
        }
    }
    let buffer_size: smithay::utils::Size<i32, Buffer> = (panel_w, panel_h).into();
    let buffer = smithay::backend::renderer::element::memory::MemoryRenderBuffer::from_slice(
        &pixels,
        Fourcc::Abgr8888,
        buffer_size,
        1,
        smithay::utils::Transform::Normal,
        None,
    );
    let element =
        smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::<f64, Physical>::from((f64::from(panel.loc.x), f64::from(panel.loc.y))),
            &buffer,
            None,
            None,
            Some(smithay::utils::Size::<i32, smithay::utils::Logical>::from(
                (
                    (panel_w as f64 / scale).round() as i32,
                    (panel_h as f64 / scale).round() as i32,
                ),
            )),
            Kind::Unspecified,
        )?;

    let mut framebuffer = renderer.bind(target)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => return Err(err.into()),
        }
    };
    draw_element(&mut frame, &element, &full, scale, None)?;
    // Selection highlight strip.
    let sel_y = panel.loc.y + (6.0 * scale).round() as i32 + selected as i32 * row_h;
    let sel = Rectangle::new((panel.loc.x, sel_y).into(), (panel_w, row_h).into());
    frame.draw_solid(
        sel,
        &full,
        smithay::backend::renderer::Color32F::new(0.4, 0.7, 1.0, 0.35),
    )?;
    let _sync = frame.finish()?;
    let _deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let _ = texture_placeholder;
    Ok(())
}

/// Draws input-method popup surfaces above their parent windows.
pub fn draw_im_popups(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
) -> anyhow::Result<()> {
    use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
    if state.im_popups.is_empty() {
        return Ok(());
    }
    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];
    let mut all_elements: Vec<WaylandSurfaceRenderElement<glint::vulkan::NativeRenderer>> =
        Vec::new();
    for popup in &state.im_popups {
        if !popup.alive() {
            continue;
        }
        let Some(parent) = popup.get_parent() else {
            continue;
        };
        let logical = parent.location.loc + popup.location();
        let phys: Point<i32, Physical> = logical.to_physical_precise_round(scale);
        let mut elements =
            smithay::backend::renderer::element::surface::render_elements_from_surface_tree(
                renderer,
                popup.wl_surface(),
                phys,
                scale,
                1.0,
                Kind::Unspecified,
            );
        elements.reverse();
        all_elements.extend(elements);
    }
    if all_elements.is_empty() {
        return Ok(());
    }
    let mut framebuffer = renderer.bind(target)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => return Err(err.into()),
        }
    };
    for element in &all_elements {
        draw_element(&mut frame, element, &full, scale, None)?;
    }
    let _sync = frame.finish()?;
    let _deadline = std::time::Instant::now() + std::time::Duration::from_millis(12);
    Ok(())
}

/// Draws the Wayland drag-and-drop icon at the pointer, above the window
/// and layer planes (Hyprland draws the drag icon on top of everything
/// except the cursor).
pub fn draw_dnd_icon(
    renderer: &mut glint::vulkan::NativeRenderer,
    target: &mut glint::vulkan::VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
) -> anyhow::Result<()> {
    use smithay::backend::renderer::element::surface::render_elements_from_surface_tree;
    use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
    use smithay::reexports::wayland_server::Resource as _;
    let Some(icon) = state.dnd_icon.clone() else {
        return Ok(());
    };
    if !icon.is_alive() {
        state.dnd_icon = None;
        return Ok(());
    }
    let size: smithay::utils::Size<i32, Physical> =
        (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];
    let loc: Point<i32, Physical> = state.pointer_location.to_physical_precise_round(scale);
    let elements = render_elements_from_surface_tree::<
        glint::vulkan::NativeRenderer,
        WaylandSurfaceRenderElement<glint::vulkan::NativeRenderer>,
    >(
        renderer,
        &icon,
        loc,
        smithay::utils::Scale::from(scale),
        1.0,
        smithay::backend::renderer::element::Kind::Unspecified,
    );
    if elements.is_empty() {
        return Ok(());
    }
    let mut framebuffer = renderer.bind(target)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, smithay::utils::Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => return Err(err.into()),
        }
    };
    for element in elements.iter().rev() {
        draw_element(&mut frame, element, &full, scale, None)?;
    }
    let _ = frame.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_layer_is_hardcoded_no_blur() {
        use crate::settings::{LayerRuleConfig, Settings};
        let mut settings = Settings::default();
        // Even a catch-all user rule asking for blur must not frost the
        // marquee surface, while the sheets surface keeps its rule.
        settings.layer_rules = vec![
            LayerRuleConfig {
                namespace: Some("bwliss-widgets".into()),
                layer: None,
                blur: Some(true),
                opaque: None,
            },
            LayerRuleConfig {
                namespace: Some("bwliss-widgets-sheets".into()),
                layer: Some("overlay".into()),
                blur: Some(true),
                opaque: None,
            },
        ];
        assert_eq!(
            layer_rule_flags(&settings, "bwliss-widgets-selection", "overlay"),
            (false, false)
        );
        assert_eq!(
            layer_rule_flags(&settings, "BWliss-Widgets-Selection", "overlay"),
            (false, false)
        );
        assert_eq!(
            layer_rule_flags(&settings, "bwliss-widgets-sheets", "overlay"),
            (true, false)
        );
    }

    #[test]
    fn lagging_geometry_transform_preserves_window_inset() {
        let content =
            Rectangle::<i32, Physical>::new((323, 203).into(), (801, 541).into());
        let inset = Point::<i32, Physical>::from((16, 10));
        let element_loc = content.loc - inset;
        let element_size = Size::<i32, Physical>::from((834, 583));
        let buffer_geo = Size::<i32, Physical>::from((802, 541));
        let src = content_transform_source(content, buffer_geo);
        assert_eq!(src.loc, content.loc);
        let dst = remap_content_dst(
            Rectangle::new(element_loc, element_size),
            src,
            content,
            false,
        );
        let scale_x = dst.size.w as f64 / element_size.w as f64;
        let scale_y = dst.size.h as f64 / element_size.h as f64;
        let visible_x = dst.loc.x + (inset.x as f64 * scale_x).round() as i32;
        let visible_y = dst.loc.y + (inset.y as f64 * scale_y).round() as i32;
        assert_eq!((visible_x, visible_y), (content.loc.x, content.loc.y));
        let right =
            visible_x + (buffer_geo.w as f64 * scale_x).round() as i32;
        let bottom =
            visible_y + (buffer_geo.h as f64 * scale_y).round() as i32;
        assert!((right - (content.loc.x + content.size.w)).abs() <= 1);
        assert!((bottom - (content.loc.y + content.size.h)).abs() <= 1);
    }

    #[test]
    fn settled_chromium_oversize_is_never_resampled_or_shifted() {
        let content =
            Rectangle::<i32, Physical>::new((164, 198).into(), (1546, 699).into());
        // Chromium xdg geometry is one logical pixel larger per axis.
        let buffer = Size::<i32, Physical>::from((1547, 700));
        // Settled (no resize grab) stays on the identity draw: no 1px
        // downsample, so text is crisp.
        assert_eq!(lagging_content_transform(buffer, content, false, 1.0), None);
        // The same window resizing still crops naturally instead of
        // stretching the old buffer.
        assert_eq!(lagging_content_transform(buffer, content, true, 1.0), None);
        // An unrelated window resizing no longer touches this decision:
        // `resizing` is per-window, so still identity.
        let unrelated = false;
        assert_eq!(
            lagging_content_transform(buffer, content, unrelated, 1.0),
            None
        );

        // A genuine lag (buffer far from the frame) still stretches...
        let lagging = Size::<i32, Physical>::from((1600, 720));
        assert_eq!(
            lagging_content_transform(lagging, content, false, 1.0),
            Some((content_transform_source(content, lagging), content))
        );
        // ...except while this window itself owns the resize grab.
        assert_eq!(lagging_content_transform(lagging, content, true, 1.0), None);

        // Natural 1:1 crop keeps the buffer's top-left and pixel size
        // (no fractional shift compared with a resample onto 1546x699).
        let element = Rectangle::new(content.loc, buffer);
        let cropped = remap_content_dst(element, content, content, true);
        assert_eq!(cropped.loc, element.loc);
        assert_eq!(cropped.size, buffer);
    }

    #[test]
    fn visible_margins_clamp_biased_oversize_to_zero() {
        use smithay::utils::{Logical, Size as LSize};
        let geometry = Rectangle::<i32, Logical>::new((0, 0).into(), (1547, 700).into());
        let content = LSize::<i32, Logical>::from((1546, 699));
        // Chromium's geometry is larger than the frame content: every
        // margin clamps to zero instead of nudging the clip rect.
        assert_eq!(visible_margins_for(geometry, content), (0, 0, 0, 0));
        // A geometry offset inside a larger frame still maps to margins.
        let padded = Rectangle::<i32, Logical>::new((16, 10).into(), (100, 80).into());
        let padded_content = LSize::<i32, Logical>::from((132, 100));
        assert_eq!(visible_margins_for(padded, padded_content), (0, 0, 32, 20));
    }

    #[test]
    fn visible_margins_origin_smaller_geometry_stay_zero() {
        use smithay::utils::{Logical, Size as LSize};
        let geometry = Rectangle::<i32, Logical>::new((0, 0).into(), (265, 471).into());
        let content = LSize::<i32, Logical>::from((320, 568));
        assert_eq!(visible_margins_for(geometry, content), (0, 0, 0, 0));
        // A one-axis oversize bias must not reintroduce a margin on the other.
        let biased = Rectangle::<i32, Logical>::new((0, 0).into(), (321, 471).into());
        assert_eq!(visible_margins_for(biased, content), (0, 0, 0, 0));
    }
}
