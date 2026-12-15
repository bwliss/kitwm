//! Session lock rendering and the emergency password screen.
//!
//! Lock screens are ordinary `ext-session-lock` clients owned by the shell.
//! If that client disappears while the session is locked, Kit keeps the screen
//! covered and shows a compositor-drawn password prompt instead of silently
//! unlocking. Authentication happens through PAM; the compositor never stores
//! the password beyond the request.

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use copland::vulkan::{NativeRenderer, VulkanTexture};
use fontdue::Font;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::output::Output;
use smithay::utils::{Buffer, Logical, Physical, Rectangle, Size, Transform};
use smithay::wayland::session_lock::LockSurface;

use crate::titlebar::{draw_text, fill_rounded, layout_text, load_font, stroke_rounded};

/// One lock surface and the output it covers.
pub struct LockEntry {
    /// The protocol surface.
    pub surface: LockSurface,
    /// Output it was created for.
    pub output: Output,
}

/// Compositor-drawn fallback shown when the lock client dies.
pub struct FallbackLock {
    buffer: MemoryRenderBuffer,
    rect: Rectangle<i32, Logical>,
    texture_size: Size<i32, Buffer>,
    /// Typed password, never rendered in clear.
    pub input: String,
    /// Human-readable authentication error.
    pub error: Option<String>,
    /// A PAM request is in flight.
    pub checking: bool,
    palette: crate::ui::Palette,
}

const TITLE: &str = "Whoops...";
const BODY: &str = "Your shell process responsible for locking your session died. Enter your password to get back:";
const CARD_WIDTH: i32 = 760;
const PADDING: i32 = 32;
const BADGE: i32 = 76;
const HEADER_HEIGHT: i32 = 104;
const FONT_SIZE: f32 = 14.0;
const LINE_HEIGHT: i32 = 22;
const INPUT_HEIGHT: i32 = 60;

impl FallbackLock {
    /// Builds the prompt centered on an output.
    #[must_use]
    pub fn new(output: Size<i32, Logical>, palette: crate::ui::Palette) -> Self {
        let width = CARD_WIDTH.min(output.w.saturating_sub(32)).max(360);
        let height = (PADDING * 2 + HEADER_HEIGHT + 3 * LINE_HEIGHT + 18 + INPUT_HEIGHT + 26)
            .min(output.h.saturating_sub(16))
            .max(220);
        let rect = Rectangle::new(
            ((output.w - width) / 2, (output.h - height) / 2).into(),
            (width, height).into(),
        );
        let size: Size<i32, Buffer> = (width, height).into();
        let pixels = paint(width, height, "", None, false, font().as_deref(), palette);
        Self {
            buffer: MemoryRenderBuffer::from_slice(
                &pixels,
                smithay::backend::allocator::Fourcc::Abgr8888,
                size,
                1,
                Transform::Normal,
                None,
            ),
            rect,
            texture_size: size,
            input: String::new(),
            error: None,
            checking: false,
            palette,
        }
    }

    /// Updates the role palette after a live configuration reload.
    pub fn set_palette(&mut self, palette: crate::ui::Palette) {
        if self.palette != palette {
            self.palette = palette;
            self.rebuild();
        }
    }

    fn rebuild(&mut self) {
        let width = self.rect.size.w;
        let height = self.rect.size.h;
        let pixels = paint(
            width,
            height,
            &self.input,
            self.error.as_deref(),
            self.checking,
            font().as_deref(),
            self.palette,
        );
        self.buffer = MemoryRenderBuffer::from_slice(
            &pixels,
            smithay::backend::allocator::Fourcc::Abgr8888,
            Size::<i32, Buffer>::from((width, height)),
            1,
            Transform::Normal,
            None,
        );
    }

    /// Adds one printable character.
    pub fn push(&mut self, character: char) {
        if self.input.len() < 512 && !character.is_control() {
            self.input.push(character);
            self.rebuild();
        }
    }

    /// Removes the last character.
    pub fn backspace(&mut self) {
        if self.input.pop().is_some() {
            self.rebuild();
        }
    }

    /// Clears the typed password after a failed attempt.
    pub fn clear(&mut self) {
        if !self.input.is_empty() {
            self.input.clear();
            self.rebuild();
        }
    }

    /// Shows an authentication error.
    pub fn set_error(&mut self, error: Option<String>) {
        self.error = error;
        self.checking = false;
        self.rebuild();
    }

    /// Marks the PAM request as in flight.
    pub fn set_checking(&mut self) {
        self.checking = true;
        self.error = None;
        self.rebuild();
    }
}

fn font() -> Option<std::sync::Arc<Font>> {
    load_font("Roboto Flex", 400)
        .or_else(|| load_font("Google Sans Flex", 400))
        .or_else(|| load_font("DejaVu Sans", 400))
        .or_else(|| load_font("sans-serif", 400))
}

fn wrap(text: &str, font: Option<&Font>, max_width: i32, size: f32) -> Vec<String> {
    let Some(font) = font else {
        return text.split_whitespace().map(str::to_owned).collect();
    };
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && layout_text(font, &candidate, size).width > max_width as f32 {
            lines.push(std::mem::take(&mut line));
            line.push_str(word);
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

fn paint(
    width: i32,
    height: i32,
    input: &str,
    error: Option<&str>,
    checking: bool,
    font: Option<&Font>,
    palette: crate::ui::Palette,
) -> Vec<u8> {
    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    fill_rounded(
        &mut pixels,
        stride,
        (0, 0, width, height),
        width as f32,
        height as f32,
        [32.0; 4],
        [
            palette.surface_container[0],
            palette.surface_container[1],
            palette.surface_container[2],
            0.99,
        ],
    );
    stroke_rounded(
        &mut pixels,
        stride,
        (1, 1, width - 1, height - 1),
        (width - 2) as f32,
        (height - 2) as f32,
        [31.0; 4],
        1.0,
        [
            palette.outline[0],
            palette.outline[1],
            palette.outline[2],
            0.24,
        ],
    );

    let (badge_cx, badge_cy) =
        crate::ui::badge_center(PADDING as f32, PADDING as f32, BADGE as f32);
    crate::ui::fill_cookie(
        &mut pixels,
        stride,
        badge_cx,
        badge_cy,
        BADGE as f32,
        -0.18,
        [
            palette.primary_container[0],
            palette.primary_container[1],
            palette.primary_container[2],
            1.0,
        ],
    );
    crate::ui::draw_lock_glyph(
        &mut pixels,
        stride,
        badge_cx,
        badge_cy,
        BADGE as f32 * 0.92,
        checking,
        [
            palette.on_primary_container[0],
            palette.on_primary_container[1],
            palette.on_primary_container[2],
            1.0,
        ],
    );

    let Some(font) = font else {
        return pixels;
    };
    let title_font = load_font("Plus Jakarta Sans", 800)
        .or_else(|| load_font("Google Sans Flex", 850))
        .or_else(|| load_font("sans-serif", 800));
    let title_font = title_font.as_deref().unwrap_or(font);
    let title = layout_text(title_font, TITLE, 36.0);
    draw_text(
        &mut pixels,
        stride,
        &title,
        (PADDING + BADGE + 22) as f32,
        PADDING as f32 + 42.0,
        ((PADDING + BADGE + 22) as f32, (width - PADDING) as f32),
        [
            palette.on_surface[0],
            palette.on_surface[1],
            palette.on_surface[2],
            1.0,
        ],
    );

    let mut y = PADDING + HEADER_HEIGHT;
    for line in wrap(BODY, Some(font), width - PADDING * 2, FONT_SIZE) {
        let layout = layout_text(font, &line, FONT_SIZE);
        draw_text(
            &mut pixels,
            stride,
            &layout,
            PADDING as f32,
            y as f32 + FONT_SIZE,
            (PADDING as f32, (width - PADDING) as f32),
            [
                palette.on_surface_variant[0],
                palette.on_surface_variant[1],
                palette.on_surface_variant[2],
                0.96,
            ],
        );
        y += LINE_HEIGHT;
    }
    y += 18;
    let content_width = width - PADDING * 2;
    let field_width = ((content_width as f32 * 0.6).round() as i32)
        .max(280)
        .min(content_width);
    let field_x = (width - field_width) / 2;
    let field = (field_x, y, field_x + field_width, y + INPUT_HEIGHT);
    let field_fill = [
        palette.surface_container_high[0],
        palette.surface_container_high[1],
        palette.surface_container_high[2],
        1.0,
    ];
    let outline = if error.is_some() {
        [palette.error[0], palette.error[1], palette.error[2], 0.9]
    } else {
        [
            palette.primary[0],
            palette.primary[1],
            palette.primary[2],
            0.9,
        ]
    };
    // Draw the ring as a filled outer pill with an inset filled inner pill.
    // This gives clean anti-aliasing on both edges of the curve, unlike a
    // stroke pass whose coverage can thicken around the semicircular caps.
    fill_rounded(
        &mut pixels,
        stride,
        field,
        (field.2 - field.0) as f32,
        INPUT_HEIGHT as f32,
        [INPUT_HEIGHT as f32 * 0.5; 4],
        outline,
    );
    let ring = 2;
    let inner = (
        field.0 + ring,
        field.1 + ring,
        field.2 - ring,
        field.3 - ring,
    );
    fill_rounded(
        &mut pixels,
        stride,
        inner,
        (inner.2 - inner.0) as f32,
        (inner.3 - inner.1) as f32,
        [(INPUT_HEIGHT - ring * 2) as f32 * 0.5; 4],
        field_fill,
    );

    let masked: String = if input.is_empty() {
        String::new()
    } else {
        "•".repeat(input.chars().count())
    };
    let empty = masked.is_empty();
    let display = if checking {
        "Checking...".to_string()
    } else if empty {
        "Password".to_string()
    } else {
        masked
    };
    let color = if empty {
        [
            palette.on_surface_variant[0],
            palette.on_surface_variant[1],
            palette.on_surface_variant[2],
            0.78,
        ]
    } else {
        [
            palette.on_surface[0],
            palette.on_surface[1],
            palette.on_surface[2],
            1.0,
        ]
    };
    let layout = layout_text(font, &display, 17.0);
    draw_text(
        &mut pixels,
        stride,
        &layout,
        (field_x + 22) as f32,
        y as f32 + 36.0,
        ((field_x + 22) as f32, (field.2 - 22) as f32),
        color,
    );
    if !checking && !empty {
        let caret_x = field_x as f32 + 22.0 + layout.width + 2.0;
        fill_rounded(
            &mut pixels,
            stride,
            (
                caret_x as i32,
                y + 19,
                caret_x as i32 + 2,
                y + INPUT_HEIGHT - 17,
            ),
            2.0,
            (INPUT_HEIGHT - 36) as f32,
            [1.0; 4],
            [
                palette.primary[0],
                palette.primary[1],
                palette.primary[2],
                0.9,
            ],
        );
    }
    y += INPUT_HEIGHT + 22;
    if let Some(error) = error {
        let layout = layout_text(font, error, 12.5);
        draw_text(
            &mut pixels,
            stride,
            &layout,
            PADDING as f32,
            y as f32,
            (PADDING as f32, (width - PADDING) as f32),
            [palette.error[0], palette.error[1], palette.error[2], 1.0],
        );
    }
    let hint_font = load_font("Roboto Flex", 500);
    let hint_font = hint_font.as_deref().unwrap_or(font);
    let hint = layout_text(hint_font, "Press Enter to unlock", 11.5);
    draw_text(
        &mut pixels,
        stride,
        &hint,
        (width - PADDING) as f32 - hint.width,
        (height - 12) as f32,
        (PADDING as f32, (width - PADDING) as f32),
        [
            palette.on_surface_variant[0],
            palette.on_surface_variant[1],
            palette.on_surface_variant[2],
            0.66,
        ],
    );
    pixels
}

fn wait(renderer: &mut NativeRenderer, sync: &smithay::backend::renderer::sync::SyncPoint) {
    use smithay::backend::renderer::Renderer as _;
    let deadline = Instant::now() + Duration::from_millis(500);
}

/// Draws the active lock screen: black background, lock surfaces, fallback.
pub fn draw(
    renderer: &mut NativeRenderer,
    target: &mut VulkanTexture,
    state: &mut crate::Kitwm,
    scale: f64,
) -> anyhow::Result<()> {
    use smithay::backend::renderer::element::{Element as _, RenderElement as _};
    use smithay::backend::renderer::{Bind, Frame as _, Renderer as _};

    let entries = std::mem::take(&mut state.lock_surfaces);
    let mut surface_elements = Vec::new();
    for entry in &entries {
        if !entry.surface.alive() {
            continue;
        }
        let location = state
            .space
            .output_geometry(&entry.output)
            .map_or((0, 0).into(), |geometry| geometry.loc);
        let mut elements: Vec<
            smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<
                NativeRenderer,
            >,
        > = smithay::backend::renderer::element::surface::render_elements_from_surface_tree(
            renderer,
            entry.surface.wl_surface(),
            location.to_physical_precise_round(scale),
            scale,
            1.0,
            Kind::Unspecified,
        );
        elements.reverse();
        surface_elements.extend(elements);
    }
    state.lock_surfaces = entries;

    let fallback_element = state.fallback_lock.as_ref().and_then(|fallback| {
        smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            smithay::utils::Point::<f64, Physical>::from((
                f64::from(fallback.rect.loc.x) * scale,
                f64::from(fallback.rect.loc.y) * scale,
            )),
            &fallback.buffer,
            None,
            None,
            Some(Size::<i32, Logical>::from((
                fallback.texture_size.w,
                fallback.texture_size.h,
            ))),
            Kind::Unspecified,
        )
        .ok()
    });

    let size: Size<i32, Physical> = (target.width as i32, target.height as i32).into();
    let full = [Rectangle::from_size(size)];
    let mut framebuffer = renderer.bind(target)?;
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut frame = loop {
        match renderer.render(&mut framebuffer, size, Transform::Normal) {
            Ok(frame) => break frame,
            Err(err) if err.is_busy() && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(err) => return Err(err.into()),
        }
    };
    frame.clear([0.0, 0.0, 0.0, 1.0].into(), &full)?;
    for element in &surface_elements {
        element.draw(
            &mut frame,
            element.src(),
            element.geometry(smithay::utils::Scale::from(scale)),
            &full,
            &[],
            None,
        )?;
    }
    if let Some(element) = &fallback_element {
        element.draw(
            &mut frame,
            element.src(),
            element.geometry(smithay::utils::Scale::from(scale)),
            &full,
            &[],
            None,
        )?;
    }

    let sync = frame.finish()?;
    wait(renderer, &sync);
    Ok(())
}

/// Receives a PAM result from the authentication worker.
pub type AuthResult = Receiver<Result<(), String>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_input_editing_is_bounded_and_masked() {
        let mut lock = FallbackLock::new(Size::from((1280, 800)), crate::ui::Palette::default());
        assert!(lock.input.is_empty());
        lock.push('a');
        lock.push('b');
        assert_eq!(lock.input, "ab");
        lock.backspace();
        assert_eq!(lock.input, "a");
        lock.clear();
        assert!(lock.input.is_empty());
        lock.set_error(Some("Authentication failure".into()));
        assert!(!lock.checking);
        lock.set_checking();
        assert!(lock.checking);
    }

    #[test]
    fn fallback_card_fits_small_outputs() {
        let lock = FallbackLock::new(Size::from((420, 300)), crate::ui::Palette::default());
        assert!(lock.rect.size.w <= 420);
        assert!(lock.rect.size.h <= 300);
        assert!(lock.rect.loc.x >= 0);
    }

    #[test]
    fn body_text_wraps_to_the_card_width() {
        let lines = wrap(BODY, None, 600, 14.0);
        assert!(lines.len() >= 2);
        assert!(lines.iter().all(|line| line.chars().count() <= 120));
    }
}
