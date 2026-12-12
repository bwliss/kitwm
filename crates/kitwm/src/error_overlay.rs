//! Compositor-drawn configuration error panel.
//!
//! The Python interpreter is deliberately isolated, so a syntax error or a
//! rejected document must surface somewhere the user can see. The card uses
//! the same Material 3 Expressive surface language as the emergency lock
//! screen: a large tonal shape, a cookie accent, and role-based colour tokens.

use std::time::{Duration, Instant};

use fontdue::Font;
use smithay::backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer};
use smithay::utils::{Buffer, Logical, Rectangle, Size, Transform};

use crate::titlebar::{draw_text, fill_rounded, layout_text, load_font, stroke_rounded};
use crate::ui::{self, Palette};

/// One visible configuration error.
#[derive(Debug)]
pub struct Overlay {
    buffer: MemoryRenderBuffer,
    rect: Rectangle<i32, Logical>,
    texture_size: Size<i32, Buffer>,
    message: String,
    opened: Instant,
}

const TITLE: &str = "Configuration error";
const SUBTITLE: &str = "Kit kept the previous working settings";
const FOOTER: &str = "Click anywhere on this card, or press Escape, to dismiss";
const PADDING: i32 = 24;
const BADGE: i32 = 64;
const HEADER_HEIGHT: i32 = 82;
const LINE_HEIGHT: i32 = 17;
const FOOTER_HEIGHT: i32 = 20;
const MAX_LINES: usize = 24;
const BODY_SIZE: f32 = 12.5;

impl Overlay {
    /// Builds a panel for `message` on an output of `output` size.
    #[must_use]
    pub fn new(message: String, output: Size<i32, Logical>, palette: Palette) -> Self {
        let width = (output.w as f32 * 0.78).round() as i32;
        let width = width.clamp(460, 980).min(output.w.max(1));
        let body_font = load_font("Google Sans Code", 400)
            .or_else(|| load_font("Roboto Mono", 400))
            .or_else(|| load_font("DejaVu Sans Mono", 400))
            .or_else(|| load_font("sans-serif", 400));
        let title_font = load_font("Google Sans Flex", 850)
            .or_else(|| load_font("Plus Jakarta Sans", 800))
            .or_else(|| load_font("sans-serif", 700));
        let sans_font = load_font("Plus Jakarta Sans", 700)
            .or_else(|| load_font("Roboto Flex", 500))
            .or_else(|| load_font("sans-serif", 500));
        let lines = wrap(
            &message,
            body_font.as_deref(),
            width - PADDING * 2,
            BODY_SIZE,
        );
        let height = PADDING * 2
            + HEADER_HEIGHT
            + (lines.len() as i32).min(MAX_LINES as i32) * LINE_HEIGHT
            + FOOTER_HEIGHT;
        let size = Size::<i32, Buffer>::from((width, height));
        let pixels = paint(
            &lines,
            width,
            height,
            body_font.as_deref(),
            title_font.as_deref(),
            sans_font.as_deref(),
            palette,
        );
        let buffer = MemoryRenderBuffer::from_slice(
            &pixels,
            Fourcc::Abgr8888,
            size,
            1,
            Transform::Normal,
            None,
        );
        let rect = Rectangle::new(((output.w - width) / 2, 40).into(), (width, height).into());
        Self {
            buffer,
            rect,
            texture_size: size,
            message,
            opened: Instant::now(),
        }
    }

    /// The panel rectangle in output coordinates.
    #[must_use]
    pub fn rect(&self) -> Rectangle<i32, Logical> {
        self.rect
    }

    /// Shared-memory texture composited by the renderer.
    #[must_use]
    pub fn buffer(&self) -> &MemoryRenderBuffer {
        &self.buffer
    }

    /// Texture size including any padding.
    #[must_use]
    pub fn texture_size(&self) -> Size<i32, Buffer> {
        self.texture_size
    }

    /// How long the card has been visible.
    #[must_use]
    pub fn age(&self) -> Duration {
        self.opened.elapsed()
    }

    /// The message text.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

fn wrap(message: &str, font: Option<&Font>, max_width: i32, size: f32) -> Vec<String> {
    let Some(font) = font else {
        return message.lines().map(str::to_owned).collect();
    };
    let mut lines = Vec::new();
    for raw in message.lines() {
        let mut rest = raw.trim_end();
        if rest.is_empty() {
            lines.push(String::new());
            continue;
        }
        while layout_text(font, rest, size).width > max_width as f32 {
            let chars: Vec<(usize, char)> = rest.char_indices().collect();
            let mut split = chars.len();
            for (index, (byte, _)) in chars.iter().enumerate().rev() {
                if layout_text(font, &rest[..*byte], size).width <= max_width as f32 {
                    split = index + 1;
                    break;
                }
            }
            if split == 0 || split >= rest.len() {
                break;
            }
            let boundary = rest
                .char_indices()
                .nth(split)
                .map_or(rest.len(), |(i, _)| i);
            let mut cut = boundary;
            if let Some(space) = rest[..cut].rfind(' ') {
                cut = space;
            }
            lines.push(rest[..cut].to_string());
            rest = rest[cut..].trim_start();
        }
        lines.push(rest.to_string());
        if lines.len() >= MAX_LINES {
            break;
        }
    }
    if lines.len() > MAX_LINES {
        lines.truncate(MAX_LINES);
    }
    if lines.len() == MAX_LINES {
        lines.push("…".into());
    }
    lines
}

fn rgba(color: [f32; 3], opacity: f32) -> [f32; 4] {
    [color[0], color[1], color[2], opacity]
}

fn paint(
    lines: &[String],
    width: i32,
    height: i32,
    body_font: Option<&Font>,
    title_font: Option<&Font>,
    sans_font: Option<&Font>,
    palette: Palette,
) -> Vec<u8> {
    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    fill_rounded(
        &mut pixels,
        stride,
        (0, 0, width, height),
        width as f32,
        height as f32,
        [28.0; 4],
        rgba(palette.surface_container, 0.98),
    );
    stroke_rounded(
        &mut pixels,
        stride,
        (1, 1, width - 1, height - 1),
        (width - 2) as f32,
        (height - 2) as f32,
        [27.0; 4],
        1.0,
        rgba(palette.outline, 0.24),
    );

    let badge_left = PADDING as f32;
    let badge_top = PADDING as f32 + 4.0;
    let (badge_cx, badge_cy) = ui::badge_center(badge_left, badge_top, BADGE as f32);
    ui::fill_cookie(
        &mut pixels,
        stride,
        badge_cx,
        badge_cy,
        BADGE as f32,
        -0.12,
        rgba(palette.error_container, 1.0),
    );
    ui::draw_error_glyph(
        &mut pixels,
        stride,
        badge_cx,
        badge_cy,
        title_font,
        rgba(palette.on_error_container, 1.0),
    );

    if let Some(title_font) = title_font {
        let title = layout_text(title_font, TITLE, 26.0);
        draw_text(
            &mut pixels,
            stride,
            &title,
            (PADDING + BADGE + 18) as f32,
            PADDING as f32 + 30.0,
            ((PADDING + BADGE + 18) as f32, (width - PADDING) as f32),
            rgba(palette.on_surface, 1.0),
        );
    }
    if let Some(sans_font) = sans_font {
        let subtitle = layout_text(sans_font, SUBTITLE, 13.5);
        draw_text(
            &mut pixels,
            stride,
            &subtitle,
            (PADDING + BADGE + 18) as f32,
            PADDING as f32 + 51.0,
            ((PADDING + BADGE + 18) as f32, (width - PADDING) as f32),
            rgba(palette.on_surface_variant, 0.95),
        );
    }

    if let Some(body_font) = body_font {
        let mut baseline = PADDING as f32 + HEADER_HEIGHT as f32 + BODY_SIZE;
        for line in lines.iter().take(MAX_LINES) {
            let layout = layout_text(body_font, line, BODY_SIZE);
            draw_text(
                &mut pixels,
                stride,
                &layout,
                PADDING as f32,
                baseline,
                (PADDING as f32, (width - PADDING) as f32),
                rgba(palette.on_surface_variant, 0.96),
            );
            baseline += LINE_HEIGHT as f32;
        }
    }

    if let Some(sans_font) = sans_font {
        let footer = layout_text(sans_font, FOOTER, 11.5);
        draw_text(
            &mut pixels,
            stride,
            &footer,
            PADDING as f32,
            (height - PADDING) as f32,
            (PADDING as f32, (width - PADDING) as f32),
            rgba(palette.on_surface_variant, 0.72),
        );
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huge_traceback_is_bounded() {
        let message = "line with a great deal of text that should wrap cleanly\n".repeat(5000);
        let overlay = Overlay::new(message, Size::from((1280, 800)), Palette::default());
        assert!(overlay.rect().size.w <= 980);
        assert!(overlay.rect().size.h < 800);
        assert_eq!(overlay.rect().loc.y, 40);
    }

    #[test]
    fn empty_message_still_builds() {
        let overlay = Overlay::new(String::new(), Size::from((800, 600)), Palette::default());
        assert!(overlay.texture_size().w > 0);
        assert!(overlay.texture_size().h > 0);
    }
}
