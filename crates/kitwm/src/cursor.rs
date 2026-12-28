//! Compositor cursor rendering.

use anyhow::Context as _;
use glint::vulkan::{NativeError, NativeRenderer, VulkanTexture};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Frame as _, ImportMem, Renderer as _,
            element::{Element, Kind, surface::WaylandSurfaceRenderElement},
        },
    },
    input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};

use crate::Kitwm;

const ARROW_WIDTH: i32 = 12;
const ARROW_HEIGHT: i32 = 19;

const ARROW: &[(f64, f64)] = &[
    (0.5, 0.5),
    (0.5, 15.5),
    (4.5, 12.0),
    (7.2, 18.2),
    (9.6, 17.2),
    (7.0, 11.2),
    (11.4, 11.2),
];

fn point_in_polygon(x: f64, y: f64, polygon: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let (xi, yi) = polygon[i];
        let (xj, yj) = polygon[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn distance_to_polygon(x: f64, y: f64, polygon: &[(f64, f64)]) -> f64 {
    let mut best = f64::MAX;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let (ax, ay) = polygon[j];
        let (bx, by) = polygon[i];
        let (dx, dy) = (bx - ax, by - ay);
        let length_squared = dx * dx + dy * dy;
        let t = if length_squared > 0.0 {
            (((x - ax) * dx + (y - ay) * dy) / length_squared).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (px, py) = (ax + t * dx, ay + t * dy);
        best = best.min(((x - px).powi(2) + (y - py).powi(2)).sqrt());
        j = i;
    }
    best
}

fn arrow_pixels() -> Vec<u8> {
    let mut pixels = vec![0u8; (ARROW_WIDTH * ARROW_HEIGHT * 4) as usize];
    for y in 0..ARROW_HEIGHT {
        for x in 0..ARROW_WIDTH {
            let (cx, cy) = (x as f64 + 0.5, y as f64 + 0.5);
            let inside = point_in_polygon(cx, cy, ARROW);
            let edge = distance_to_polygon(cx, cy, ARROW);
            let index = ((y * ARROW_WIDTH + x) * 4) as usize;
            if inside {
                pixels[index] = 255;
                pixels[index + 1] = 255;
                pixels[index + 2] = 255;
                pixels[index + 3] = 255;
            } else if edge < 1.0 {
                pixels[index + 3] = 255;
            }
        }
    }
    pixels
}

fn resize_icon(edges: crate::grabs::ResizeSpec) -> CursorIcon {
    match (edges.left, edges.right, edges.top, edges.bottom) {
        (true, _, true, _) => CursorIcon::NwResize,
        (_, true, true, _) => CursorIcon::NeResize,
        (true, _, _, true) => CursorIcon::SwResize,
        (_, true, _, true) => CursorIcon::SeResize,
        (true, _, _, _) => CursorIcon::WResize,
        (_, true, _, _) => CursorIcon::EResize,
        (_, _, true, _) => CursorIcon::NResize,
        (_, _, _, true) => CursorIcon::SResize,
        _ => CursorIcon::Default,
    }
}

fn chrome_cursor_status(
    on_layer: bool,
    resize_edges: Option<crate::grabs::ResizeSpec>,
    titlebar_button: Option<Option<usize>>,
) -> Option<CursorImageStatus> {
    if on_layer {
        return None;
    }
    if let Some(edges) = resize_edges {
        return Some(CursorImageStatus::Named(resize_icon(edges)));
    }
    titlebar_button.map(|button| {
        CursorImageStatus::Named(if button.is_some() {
            CursorIcon::Pointer
        } else {
            CursorIcon::Default
        })
    })
}

fn is_resize_cursor_icon(icon: CursorIcon) -> bool {
    matches!(
        icon,
        CursorIcon::EResize
            | CursorIcon::NResize
            | CursorIcon::NeResize
            | CursorIcon::NwResize
            | CursorIcon::SResize
            | CursorIcon::SeResize
            | CursorIcon::SwResize
            | CursorIcon::WResize
            | CursorIcon::EwResize
            | CursorIcon::NsResize
            | CursorIcon::NeswResize
            | CursorIcon::NwseResize
    )
}

fn resolve_cursor_status(
    on_layer: bool,
    resize_edges: Option<crate::grabs::ResizeSpec>,
    titlebar_button: Option<Option<usize>>,
    client_cursor: Option<&CursorImageStatus>,
    current: &CursorImageStatus,
) -> CursorImageStatus {
    if let Some(status) = chrome_cursor_status(on_layer, resize_edges, titlebar_button) {
        return status;
    }
    if let Some(image) = client_cursor
        && !matches!(image, CursorImageStatus::Hidden)
    {
        return image.clone();
    }

    if matches!(current, CursorImageStatus::Named(icon) if is_resize_cursor_icon(*icon)) {
        return CursorImageStatus::default_named();
    }
    current.clone()
}

#[allow(dead_code)]
pub fn update_for_pointer(state: &mut Kitwm) {
    let under = state.surface_under(state.pointer_location).map(|(surface, _)| surface);
    let on_layer = under
        .as_ref()
        .is_some_and(|surface| state.is_layer_owned_surface(surface));
    update_for_pointer_with(state, under.as_ref(), on_layer);
}

pub fn update_for_pointer_with(
    state: &mut Kitwm,
    under: Option<&smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
    on_layer: bool,
) {
    let position = state.pointer_location;
    let resize_edges = if on_layer {
        None
    } else {
        state.resize_zone_at(position).map(|(_, edges)| edges)
    };

    let titlebar_button = if on_layer || resize_edges.is_some() {
        None
    } else {
        state.titlebar_at(position).map(|(_, _bar, button)| button)
    };
    let client_cursor = under.and_then(|surface| {
        state
            .client_cursor
            .as_ref()
            .filter(|(known, _)| known == surface)
            .map(|(_, image)| image.clone())
    });
    state.cursor_status = resolve_cursor_status(
        on_layer,
        resize_edges,
        titlebar_button,
        client_cursor.as_ref(),
        &state.cursor_status,
    );
}

fn theme_image(
    state: &mut Kitwm,
    icon: CursorIcon,
    scale: f64,
) -> Option<(crate::xcursor::Image, &'static str)> {
    let theme_name = state.settings.cursor.theme.clone();

    let size = ((state.settings.cursor.size as f64 * scale).round() as u32).clamp(1, 1024);
    if state.cursor_theme_key != (theme_name.clone(), size) {
        state.cursor_theme = crate::xcursor::Theme::load(&theme_name).or_else(|| {
            (theme_name != "aosp-cursors")
                .then(|| crate::xcursor::Theme::load("aosp-cursors"))
                .flatten()
        });
        state.cursor_theme_key = (theme_name, size);
        state.cursor_textures.clear();
    }
    let name = crate::xcursor::icon_name(icon);
    let image = state
        .cursor_theme
        .as_mut()
        .and_then(|theme| theme.cursor(name, size))
        .or_else(|| {
            state
                .cursor_theme
                .as_mut()
                .and_then(|theme| theme.cursor("default", size))
        })?;
    Some((image, name))
}

/// The point of a client's cursor image that marks the pointer position.
fn client_hotspot(surface: &WlSurface) -> Point<i32, Logical> {
    smithay::wayland::compositor::with_states(surface, |states| {
        states
            .data_map
            .get::<CursorImageSurfaceData>()
            .and_then(|data| data.lock().ok().map(|attributes| attributes.hotspot))
            .unwrap_or_default()
    })
}

/// Attaching a cursor image with an offset moves its hotspot the other way.
pub fn follow_cursor_offset(state: &Kitwm, surface: &WlSurface) {
    if !matches!(&state.cursor_status, CursorImageStatus::Surface(cursor) if cursor == surface) {
        return;
    }
    smithay::wayland::compositor::with_states(surface, |states| {
        let delta = states
            .cached_state
            .get::<smithay::wayland::compositor::SurfaceAttributes>()
            .current()
            .buffer_delta
            .take();
        if let Some(delta) = delta
            && let Some(data) = states.data_map.get::<CursorImageSurfaceData>()
            && let Ok(mut attributes) = data.lock()
        {
            attributes.hotspot -= delta;
        }
    });
}

pub fn draw_cursor(
    renderer: &mut NativeRenderer,
    target: &mut VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
) -> anyhow::Result<()> {
    let location = state.pointer_location;

    if matches!(state.cursor_status, CursorImageStatus::Hidden) {
        return Ok(());
    }

    let mut arrow: Option<&VulkanTexture> = None;
    let mut themed: Option<(VulkanTexture, i32, i32, i32, i32)> = None;
    let mut client_elements: Vec<WaylandSurfaceRenderElement<NativeRenderer>> = Vec::new();

    match &state.cursor_status {
        CursorImageStatus::Hidden => return Ok(()),
        CursorImageStatus::Surface(surface) => {
            client_elements =
                smithay::backend::renderer::element::surface::render_elements_from_surface_tree(
                    renderer,
                    surface,
                    (location - client_hotspot(surface).to_f64()).to_physical_precise_round(scale),
                    scale,
                    1.0,
                    Kind::Cursor,
                );
        }
        CursorImageStatus::Named(icon) => {
            if let Some((image, name)) = theme_image(state, *icon, scale) {
                let key = name.to_owned();
                if !state.cursor_textures.contains_key(&key) {
                    let size: Size<i32, smithay::utils::Buffer> =
                        (image.width, image.height).into();
                    match renderer.import_memory(&image.pixels, Fourcc::Argb8888, size, false) {
                        Ok(texture) => {
                            state.cursor_textures.insert(key.clone(), texture);
                        }
                        Err(err) => {
                            tracing::warn!(?err, cursor = name, "importing the theme cursor");
                        }
                    }
                }
                if let Some(texture) = state.cursor_textures.get(&key) {
                    themed = Some((
                        texture.clone(),
                        image.width,
                        image.height,
                        image.xhot,
                        image.yhot,
                    ));
                }
            }
            if themed.is_none() {
                if state.default_cursor.is_none() {
                    let size: Size<i32, smithay::utils::Buffer> =
                        (ARROW_WIDTH, ARROW_HEIGHT).into();
                    let texture = renderer
                        .import_memory(&arrow_pixels(), Fourcc::Abgr8888, size, false)
                        .context("importing the built-in cursor")?;
                    state.default_cursor = Some(texture);
                }
                arrow = state.default_cursor.as_ref();
            }
        }
    }
    if client_elements.is_empty() && arrow.is_none() && themed.is_none() {
        return Ok(());
    }

    let size: Size<i32, Physical> = (target.width as i32, target.height as i32).into();
    let mut framebuffer = renderer.bind(target).context("binding the cursor target")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, Transform::Normal) {
            Ok(frame) => break frame,
            Err(NativeError::Busy(kind)) if std::time::Instant::now() < deadline => {
                tracing::trace!(?kind, "waiting to start the cursor frame");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(err) => return Err(err).context("creating the cursor frame"),
        }
    };
    for element in client_elements.iter().rev() {
        let smithay::backend::renderer::element::surface::WaylandSurfaceTexture::Texture(texture) =
            element.texture()
        else {
            continue;
        };
        let source = element.src();
        let destination = element.geometry(Scale::from(scale));
        frame
            .render_texture_from_to(
                texture,
                source,
                destination,
                &[Rectangle::from_size(destination.size)],
                &[],
                Transform::Normal,
                1.0,
            )
            .context("drawing the client cursor")?;
    }
    if let Some((texture, width, height, xhot, yhot)) = themed {
        let point: Point<i32, Physical> = location.to_physical_precise_round(scale);

        let dw = width;
        let dh = height;
        let destination = Rectangle::<i32, Physical>::new(
            (point.x - xhot, point.y - yhot).into(),
            (dw, dh).into(),
        );
        frame
            .render_texture_from_to(
                &texture,
                Rectangle::<f64, smithay::utils::Buffer>::from_size(
                    (f64::from(width), f64::from(height)).into(),
                ),
                destination,
                &[Rectangle::from_size(destination.size)],
                &[],
                Transform::Normal,
                1.0,
            )
            .context("drawing the theme cursor")?;
    }
    if let Some(arrow) = arrow {
        let point: Point<i32, Physical> = location.to_physical_precise_round(scale);
        let destination = Rectangle::<i32, Physical>::new(
            point,
            (
                (ARROW_WIDTH as f64 * scale).round() as i32,
                (ARROW_HEIGHT as f64 * scale).round() as i32,
            )
                .into(),
        );
        frame
            .render_texture_from_to(
                arrow,
                Rectangle::<f64, smithay::utils::Buffer>::from_size(
                    (f64::from(ARROW_WIDTH), f64::from(ARROW_HEIGHT)).into(),
                ),
                destination,
                &[Rectangle::from_size(destination.size)],
                &[],
                Transform::Normal,
                1.0,
            )
            .context("drawing the built-in cursor")?;
    }
    let _sync = frame.finish().context("submitting the cursor frame")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_zones_map_to_standard_cursors() {
        let left = crate::grabs::ResizeSpec {
            left: true,
            ..Default::default()
        };
        assert_eq!(resize_icon(left), CursorIcon::WResize);
        let bottom_right = crate::grabs::ResizeSpec {
            right: true,
            bottom: true,
            ..Default::default()
        };
        assert_eq!(resize_icon(bottom_right), CursorIcon::SeResize);
        let top = crate::grabs::ResizeSpec {
            top: true,
            ..Default::default()
        };
        assert_eq!(resize_icon(top), CursorIcon::NResize);
    }

    #[test]
    fn layer_hit_suppresses_window_resize_and_titlebar_cursors() {
        use crate::grabs::ResizeSpec;
        let right = ResizeSpec {
            right: true,
            ..Default::default()
        };

        assert_eq!(
            chrome_cursor_status(true, Some(right), Some(Some(crate::titlebar::CLOSE))),
            None
        );

        assert_eq!(
            chrome_cursor_status(false, Some(right), None),
            Some(CursorImageStatus::Named(CursorIcon::EResize))
        );
        assert_eq!(
            chrome_cursor_status(false, None, Some(Some(crate::titlebar::CLOSE))),
            Some(CursorImageStatus::Named(CursorIcon::Pointer))
        );
        assert_eq!(
            chrome_cursor_status(false, None, Some(None)),
            Some(CursorImageStatus::Named(CursorIcon::Default))
        );

        let stale = CursorImageStatus::Named(CursorIcon::EResize);
        let arrow = resolve_cursor_status(
            true,
            Some(right),
            Some(Some(crate::titlebar::CLOSE)),
            None,
            &stale,
        );
        assert_eq!(arrow, CursorImageStatus::Named(CursorIcon::Default));

        assert_eq!(
            resolve_cursor_status(
                true,
                Some(right),
                None,
                Some(&CursorImageStatus::Hidden),
                &stale
            ),
            CursorImageStatus::Named(CursorIcon::Default)
        );

        let current = CursorImageStatus::Named(CursorIcon::Text);
        assert_eq!(
            resolve_cursor_status(false, None, None, None, &current),
            current
        );
    }

    #[test]
    fn built_in_arrow_has_transparent_corners() {
        let pixels = arrow_pixels();
        assert_eq!(pixels.len(), (ARROW_WIDTH * ARROW_HEIGHT * 4) as usize);
        assert_eq!(pixels[(11 * 4) + 3], 0);
        let centre = ((9 * ARROW_WIDTH + 2) * 4) as usize;
        assert_eq!(pixels[centre + 3], 255);
    }
}
