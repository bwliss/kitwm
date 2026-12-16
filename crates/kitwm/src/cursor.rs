//! Compositor cursor rendering.
//!
//! Named cursors come from the XCursor theme selected in the Python
//! configuration. Clients that publish a cursor surface (GTK, Qt, games) keep
//! that surface and its hotspot; Kit never replaces a client cursor with its
//! own arrow. A built-in arrow is only the last-resort fallback when no theme
//! can be found at all.

use anyhow::Context as _;
use copland::vulkan::{NativeError, NativeRenderer, VulkanTexture};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::sync::SyncPoint,
        renderer::{
            Bind, Frame as _, ImportMem, Renderer as _,
            element::{Element, Kind, surface::WaylandSurfaceRenderElement},
        },
    },
    input::pointer::{CursorIcon, CursorImageStatus},
    utils::{Physical, Point, Rectangle, Scale, Size, Transform},
};

use crate::Kitwm;

/// Side length of the built-in arrow cursor.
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

/// Updates the compositor cursor after a pointer move.
///
/// Resize zones win over a client cursor while the pointer is on an edge. When
/// the pointer is over a client, a cursor surface published by that client is
/// kept; otherwise the configured theme cursor is used.
pub fn update_for_pointer(state: &mut Kitwm) {
    let under = state.surface_under(state.pointer_location).map(|(surface, _)| surface);
    update_for_pointer_with(state, under.as_ref());
}

pub fn update_for_pointer_with(
    state: &mut Kitwm,
    under: Option<&smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
) {
    let position = state.pointer_location;
    if let Some((_, edges)) = state.resize_zone_at(position) {
        state.cursor_status = CursorImageStatus::Named(resize_icon(edges));
        return;
    }
    // Titlebar is compositor territory: an arrow over the bar and a
    // hand over the traffic buttons, never the app's cursor.
    if let Some((_, _bar, button)) = state.titlebar_at(position) {
        state.cursor_status = CursorImageStatus::Named(if button.is_some() {
            CursorIcon::Pointer
        } else {
            CursorIcon::Default
        });
        return;
    }
    let under = under.cloned();
    if let Some((surface, image)) = state.client_cursor.as_ref() {
        if under.as_ref() == Some(surface) {
            if !matches!(image, CursorImageStatus::Hidden) {
                state.cursor_status = image.clone();
                return;
            }
        }
    }
    if matches!(
        state.cursor_status,
        CursorImageStatus::Named(icon)
            if matches!(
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
    ) {
        state.cursor_status = CursorImageStatus::default_named();
    }
}

fn theme_image(
    state: &mut Kitwm,
    icon: CursorIcon,
    scale: f64,
) -> Option<(crate::xcursor::Image, &'static str)> {
    let theme_name = state.settings.cursor.theme.clone();
    // Pick the theme variant at the physical size so fractional scaling
    // does not upscale (and blur) the 1x image.
    let size = ((state.settings.cursor.size as f64 * scale).round() as u32).clamp(1, 1024);
    if state.cursor_theme_key != (theme_name.clone(), size) {
        state.cursor_theme = crate::xcursor::Theme::load(&theme_name);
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

/// Draws the current cursor on top of `target`.
pub fn draw_cursor(
    renderer: &mut NativeRenderer,
    target: &mut VulkanTexture,
    state: &mut Kitwm,
    scale: f64,
) -> anyhow::Result<()> {
    let location = state.pointer_location;
    if state.pointer_locked || matches!(state.cursor_status, CursorImageStatus::Hidden) {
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
                    location.to_physical_precise_round(scale),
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
    if let Err(err) = renderer.wait_for_uploads() {
        tracing::trace!(?err, "texture uploads pending; drawing cursor anyway");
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
        // Theme images are loaded at the physical size (see theme_image).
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
    fn built_in_arrow_has_transparent_corners() {
        let pixels = arrow_pixels();
        assert_eq!(pixels.len(), (ARROW_WIDTH * ARROW_HEIGHT * 4) as usize);
        assert_eq!(pixels[(11 * 4) + 3], 0);
        let centre = ((9 * ARROW_WIDTH + 2) * 4) as usize;
        assert_eq!(pixels[centre + 3], 255);
    }
}
