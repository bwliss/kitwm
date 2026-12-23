//! Session lock rendering and the emergency password screen.
//!
//! Lock screens are ordinary `ext-session-lock` clients owned by the shell.
//! If that client disappears while the session is locked, Kit keeps the screen
//! covered and shows a compositor-drawn password prompt instead of silently
//! unlocking. Authentication happens through PAM; the compositor never stores
//! the password beyond the request.

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use glint::vulkan::{NativeRenderer, VulkanTexture};
use fontdue::Font;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::backend::renderer::Renderer as _;
use smithay::output::Output;
use smithay::utils::{Buffer, Logical, Physical, Rectangle, Size, Transform};
use smithay::wayland::session_lock::LockSurface;

use crate::titlebar::{draw_text, fill_rounded, layout_text, load_font, stroke_rounded};
use glint::auth_field::{bead_dot_diameter, bead_slot_width, LockBead, LockField};

/// One lock surface and the output it covers.
pub struct LockEntry {
    /// The protocol surface.
    pub surface: LockSurface,
    /// Output it was created for.
    pub output: Output,
}

/// Bead timing (ms): shapes hold this long before melting to circles.
pub const BEAD_HOLD_MS: f32 = 1000.0;
/// Melt duration shape -> circle.
pub const BEAD_MELT_MS: f32 = 450.0;
/// Entrance duration for the whole card.
pub const ENTER_MS: f32 = 450.0;

/// Pure bead curve at `age_ms` (after lag): (pop 0..~1.1, melt 0..1,
/// twist ease 0..1).
pub fn bead_curve(age_ms: f32) -> (f32, f32, f32) {
    let pop_u = (age_ms / 220.0).clamp(0.0, 1.0);
    let c1 = 1.70158f32;
    let u = pop_u - 1.0;
    let pop = 1.0 + (c1 + 1.0) * u * u * u + c1 * u * u;
    let melt_u = ((age_ms - BEAD_HOLD_MS) / BEAD_MELT_MS).clamp(0.0, 1.0);
    let melt = melt_u * melt_u * (3.0 - 2.0 * melt_u);
    let twist_u = (age_ms / 900.0).clamp(0.0, 1.0);
    let twist = (twist_u * std::f32::consts::FRAC_PI_2).sin();
    (pop.max(0.0), melt, twist)
}

/// Card height for a wrapped body of `lines` lines (error line reserved).
pub fn card_height_for(lines: usize) -> i32 {
    (PADDING * 2 + HEADER_HEIGHT + lines as i32 * LINE_HEIGHT + 18 + INPUT_HEIGHT + 26 + 26)
        .max(220)
}

/// Compositor-drawn fallback shown when the lock client dies.
pub struct FallbackLock {
    buffer: MemoryRenderBuffer,
    rect: Rectangle<i32, Logical>,
    texture_size: Size<i32, Buffer>,
    /// Shared password field state/editing (libglint `auth_field`):
    /// typed password (never rendered in clear) plus its echo beads.
    pub field: LockField,
    /// Human-readable authentication error.
    pub error: Option<String>,
    /// A PAM request is in flight.
    pub checking: bool,
    palette: crate::ui::Palette,
    born: Instant,
    error_at: Option<Instant>,
    last_caret_phase: u64,
    base_x: i32,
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
        let lines = wrap(BODY, font().as_deref(), width - PADDING * 2, FONT_SIZE).len();
        let height = card_height_for(lines).min(output.h.saturating_sub(16)).max(220);
        let rect = Rectangle::new(
            ((output.w - width) / 2, (output.h - height) / 2).into(),
            (width, height).into(),
        );
        let size: Size<i32, Buffer> = (width, height).into();
        let now = Instant::now();
        let pixels = paint(
            width, height, "", None, false, font().as_deref(), palette, &[], now, now, None, 0,
        );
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
            field: LockField::default(),
            error: None,
            checking: false,
            palette,
            born: now,
            error_at: None,
            last_caret_phase: 0,
            base_x: rect.loc.x,
        }
    }

    /// Updates the role palette after a live configuration reload.
    pub fn set_palette(&mut self, palette: crate::ui::Palette) {
        if self.palette != palette {
            self.palette = palette;
            self.rebuild();
        }
    }

    pub(crate) fn rebuild(&mut self) {
        self.rebuild_at(Instant::now());
    }

    pub(crate) fn rebuild_at(&mut self, now: Instant) {
        let now_ms = now.duration_since(self.born).as_millis() as u64;
        self.field.sync_beads(now_ms);
        self.last_caret_phase = now.duration_since(self.born).as_millis() as u64 / 530;
        let width = self.rect.size.w;
        let height = self.rect.size.h;
        let pixels = paint(
            width,
            height,
            &self.field.text.clone(),
            self.error.as_deref(),
            self.checking,
            font().as_deref(),
            self.palette,
            &self.field.beads.clone(),
            self.born,
            now,
            self.error_at,
            now_ms,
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

    /// Adds one printable character (and its bead).
    pub fn push(&mut self, character: char) {
        if self.field.insert_char(character) {
            self.rebuild();
        }
    }

    /// Removes the last character; its bead dies in place.
    pub fn backspace(&mut self) {
        if self.field.backspace() {
            self.rebuild();
        }
    }

    /// Clears the typed password after a failed attempt (beads die
    /// via the next bead sync in `rebuild_at`).
    pub fn clear(&mut self) {
        if !self.field.is_empty() {
            self.field.clear();
            self.rebuild();
        }
    }

    /// Shows an authentication error (starts the shake).
    pub fn set_error(&mut self, error: Option<String>) {
        self.error_at = error.as_ref().map(|_| Instant::now());
        self.error = error;
        self.checking = false;
        self.rebuild();
    }

    /// Marks the PAM request as in flight.
    pub fn set_checking(&mut self) {
        self.checking = true;
        self.error = None;
        self.error_at = None;
        self.rebuild();
    }

    /// Horizontal shake offset (px) after an error, decaying over 400ms.
    pub fn shake_offset(&self, now: Instant) -> i32 {
        let Some(at) = self.error_at else { return 0 };
        let t = now.duration_since(at).as_secs_f32() / 0.4;
        if t >= 1.0 {
            return 0;
        }
        ((t * std::f32::consts::TAU * 1.5).sin() * (1.0 - t) * 8.0).round() as i32
    }

    /// Rect x including the shake offset (the rect itself is repositioned
    /// by the caller each frame).
    pub fn shaken_x(&self, now: Instant) -> i32 {
        self.base_x + self.shake_offset(now)
    }

    /// Repositions the card rect for the current shake offset.
    pub fn apply_shake(&mut self, now: Instant) {
        self.rect.loc.x = self.shaken_x(now);
    }

    /// True when a repaint is needed for time-based animation: entrance,
    /// bead pop/melt windows, dying beads, shake, caret blink phase
    /// change, or the checking spinner.
    pub fn needs_repaint(&self, now: Instant) -> bool {
        let elapsed = now.duration_since(self.born);
        if elapsed < Duration::from_millis(650) {
            return true;
        }
        if self.checking {
            return true;
        }
        if self.shake_offset(now) != 0 {
            return true;
        }
        let caret_phase = elapsed.as_millis() as u64 / 530;
        if caret_phase != self.last_caret_phase && !self.field.is_empty() {
            return true;
        }
        let now_ms = elapsed.as_millis() as u64;
        self.field.beads.iter().any(|bead| match bead.dying_since {
            Some(since) => now_ms.saturating_sub(since) < 700,
            None => {
                (now_ms.saturating_sub(bead.born_ms + bead.lag_ms) as f32)
                    < (BEAD_HOLD_MS + BEAD_MELT_MS + 50.0)
            }
        })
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


/// Maps a shared-widget bead shape onto Kit's polar bead kinds.
fn bead_shape_kind(shape: glint::shapes::MaterialShape) -> u8 {
    use glint::shapes::MaterialShape as M;
    match shape {
        M::Cookie4Sided => crate::ui::SHAPE_COOKIE4,
        M::Cookie9Sided => crate::ui::SHAPE_COOKIE9,
        M::Cookie12Sided => crate::ui::SHAPE_COOKIE12,
        M::Sunny | M::VerySunny | M::Fan => crate::ui::SHAPE_SUNNY,
        M::SoftBurst | M::Ghostish => crate::ui::SHAPE_SOFT_BURST,
        M::Pentagon | M::Triangle | M::Slanted => crate::ui::SHAPE_PENTAGON,
        M::Diamond | M::Gem | M::Arrow => crate::ui::SHAPE_DIAMOND,
        M::Oval | M::Arch | M::SemiCircle => crate::ui::SHAPE_OVAL,
        M::ClamShell => crate::ui::SHAPE_COOKIE9,
        _ => crate::ui::SHAPE_COOKIE9,
    }
}

#[allow(clippy::too_many_arguments)]
fn paint(
    width: i32,
    height: i32,
    input: &str,
    error: Option<&str>,
    checking: bool,
    font: Option<&Font>,
    palette: crate::ui::Palette,
    beads: &[LockBead],
    born: Instant,
    now: Instant,
    error_at: Option<Instant>,
    now_ms: u64,
) -> Vec<u8> {
    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    let elapsed = now.duration_since(born);
    let enter_t = (elapsed.as_secs_f32() / (ENTER_MS / 1000.0)).clamp(0.0, 1.0);
    let enter = 1.0 - (1.0 - enter_t).powi(3);
    let yo = ((1.0 - enter) * 12.0).round() as i32;
    fill_rounded(
        &mut pixels,
        stride,
        (0, yo, width, height),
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
        (1, 1 + yo, width - 1, height - 1),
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

    // Badge: slow spin settling over the first two seconds, continuous
    // spin while checking, gentle pulse while checking.
    let spin = if checking {
        elapsed.as_secs_f32() * 0.8
    } else {
        elapsed.as_secs_f32().min(2.0) * 0.175
    };
    let pulse = if checking {
        1.0 + 0.03 * (elapsed.as_secs_f32() * std::f32::consts::TAU / 2.4).sin()
    } else {
        1.0
    };
    let (badge_cx, badge_cy) =
        crate::ui::badge_center(PADDING as f32, (PADDING + yo) as f32, BADGE as f32 * pulse);
    crate::ui::fill_cookie(
        &mut pixels,
        stride,
        badge_cx,
        badge_cy,
        BADGE as f32 * pulse,
        -0.18 + spin,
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
        BADGE as f32 * 0.92 * pulse,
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
        (PADDING + yo) as f32 + 42.0,
        ((PADDING + BADGE + 22) as f32, (width - PADDING) as f32),
        [
            palette.on_surface[0],
            palette.on_surface[1],
            palette.on_surface[2],
            1.0,
        ],
    );

    let mut y = PADDING + HEADER_HEIGHT + yo;
    // On short outputs the card height is clamped to the screen; never
    // let the body push the field off the bottom of the buffer.
    let fixed = PADDING * 2 + HEADER_HEIGHT + 18 + INPUT_HEIGHT + 26 + 26;
    let max_lines = (((height - fixed) / LINE_HEIGHT).max(1)) as usize;
    for line in wrap(BODY, Some(font), width - PADDING * 2, FONT_SIZE)
        .into_iter()
        .take(max_lines)
    {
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

    // Password beads: dealt shapes hold ~1s, then melt to dots while the
    // colour fades accent -> on-surface. Caret blinks at 530ms.
    let empty = input.is_empty();
    if checking {
        let layout = layout_text(font, "Checking...", 17.0);
        draw_text(
            &mut pixels,
            stride,
            &layout,
            (field_x + 22) as f32,
            y as f32 + 36.0,
            ((field_x + 22) as f32, (field.2 - 22) as f32),
            [
                palette.on_surface_variant[0],
                palette.on_surface_variant[1],
                palette.on_surface_variant[2],
                0.78,
            ],
        );
    } else if empty {
        let layout = layout_text(font, "Password", 17.0);
        draw_text(
            &mut pixels,
            stride,
            &layout,
            (field_x + 22) as f32,
            y as f32 + 36.0,
            ((field_x + 22) as f32, (field.2 - 22) as f32),
            [
                palette.on_surface_variant[0],
                palette.on_surface_variant[1],
                palette.on_surface_variant[2],
                0.78,
            ],
        );
    } else {
        let pitch = 16.0f32;
        let dot = 12.0f32;
        let avail = (field_width - 44) as f32;
        let mut caret_x = field_x as f32 + 22.0;
        let mut widths: Vec<f32> = Vec::with_capacity(beads.len());
        for bead in beads {
            let w = if let Some(since) = bead.dying_since {
                let u = (now_ms.saturating_sub(since) as f32 / 350.0).clamp(0.0, 1.0);
                let e = 1.0 - (1.0 - u).powi(3);
                (pitch * (1.0 - e)).max(1.0)
            } else {
                let age = now_ms.saturating_sub(bead.born_ms + bead.lag_ms) as f32;
                let (_, melt, _) = bead_curve(age);
                let grow_u = (age / 220.0).clamp(0.0, 1.0);
                bead_slot_width(pitch, grow_u, melt)
            };
            widths.push(w);
        }
        let total_w: f32 = widths.iter().sum();
        let mut bx = field_x as f32 + 22.0 + (avail - total_w).min(0.0);
        let field_cy = y as f32 + INPUT_HEIGHT as f32 * 0.5;
        for (bead, slot_w) in beads.iter().zip(widths.iter()) {
            let cx = bx + slot_w * 0.5;
            bx += slot_w;
            caret_x = bx;
            let age = now_ms.saturating_sub(bead.born_ms + bead.lag_ms) as f32;
            let (pop, melt, twist) = bead_curve(age);
            let rotation =
                bead.tilt_mdeg as f32 / 1000.0 + bead.turn_mdeg as f32 / 1000.0 * twist;
            let (gone_alpha, gone_scale) = match bead.dying_since {
                Some(since) => {
                    let u = (now_ms.saturating_sub(since) as f32 / 250.0).clamp(0.0, 1.0);
                    (1.0 - u, 1.0 - u * 0.5)
                }
                None => (1.0, 1.0),
            };
            let lit = (age / 200.0).clamp(0.0, 1.0);
            let size = bead_dot_diameter(dot, pop.max(0.05), melt) * gone_scale;
            let mix = melt;
            let color = [
                palette.primary[0] + (palette.on_surface[0] - palette.primary[0]) * mix,
                palette.primary[1] + (palette.on_surface[1] - palette.primary[1]) * mix,
                palette.primary[2] + (palette.on_surface[2] - palette.primary[2]) * mix,
                lit * gone_alpha,
            ];
            if color[3] > 0.003 && size > 0.5 {
                crate::ui::fill_shape(
                    &mut pixels,
                    stride,
                    cx,
                    field_cy,
                    size,
                    rotation,
                    bead_shape_kind(bead.shape),
                    melt,
                    color,
                );
            }
        }
        let blink_on = (elapsed.as_millis() / 530) % 2 == 0;
        if blink_on {
            let caret_xi = caret_x as i32 + 3;
            if caret_xi < field.2 - 22 {
                fill_rounded(
                    &mut pixels,
                    stride,
                    (
                        caret_xi,
                        y + 19,
                        caret_xi + 2,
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
        }
    }
    y += INPUT_HEIGHT + 22;
    if let Some(error) = error {
        let ramp = error_at.map_or(1.0, |at| {
            (now.duration_since(at).as_secs_f32() / 0.2).clamp(0.0, 1.0)
        });
        let layout = layout_text(font, error, 12.5);
        draw_text(
            &mut pixels,
            stride,
            &layout,
            PADDING as f32,
            y as f32,
            (PADDING as f32, (width - PADDING) as f32),
            [
                palette.error[0],
                palette.error[1],
                palette.error[2],
                ramp,
            ],
        );
    }
    let hint_font = load_font("Roboto Flex", 500);
    let hint_font = hint_font.as_deref().unwrap_or(font);
    let hint = layout_text(hint_font, "Press Enter to unlock", 11.5);
    let hint_alpha = ((elapsed.as_secs_f32() - 0.3) / 0.3).clamp(0.0, 1.0) * 0.66;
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
            hint_alpha,
        ],
    );
    if enter_t < 1.0 {
        for pixel in pixels.chunks_exact_mut(4) {
            for channel in pixel.iter_mut() {
                *channel = (*channel as f32 * enter).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    pixels
}

fn wait(
    _renderer: &mut NativeRenderer,
    _sync: &smithay::backend::renderer::sync::SyncPoint,
) {
}

/// Draws the active lock screen: black background, lock surfaces, fallback.
pub fn draw(
    renderer: &mut NativeRenderer,
    target: &mut VulkanTexture,
    state: &mut crate::Kitwm,
    scale: f64,
) -> anyhow::Result<()> {
    use smithay::backend::renderer::element::{Element as _, RenderElement as _};
    use smithay::backend::renderer::{Bind, Frame as _};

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
        assert!(lock.field.is_empty());
        lock.push('a');
        lock.push('b');
        assert_eq!(lock.field.text, "ab");
        lock.backspace();
        assert_eq!(lock.field.text, "a");
        lock.clear();
        assert!(lock.field.is_empty());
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
    fn emergency_beads_melt_to_twelve_px_with_four_px_gap() {
        let dot = 12.0;
        let pitch = 16.0;
        assert!((bead_dot_diameter(dot, 1.0, 1.0) - 12.0).abs() < 1e-6);
        assert!((bead_dot_diameter(dot, 1.0, 0.0) - 18.0).abs() < 1e-6);
        assert!((bead_dot_diameter(dot, 1.0, 0.5) - 15.0).abs() < 1e-6);
        assert!((bead_slot_width(pitch, 1.0, 1.0) - pitch).abs() < 1e-6);
        assert!(
            (pitch - bead_dot_diameter(dot, 1.0, 1.0) - 4.0).abs() < 1e-6,
            "settled dots keep a 4px gap"
        );
        assert!(bead_slot_width(pitch, 1.0, 0.0) > pitch, "landing bead opens");
    }

    #[test]
    fn bead_curve_holds_then_melts() {
        let (pop0, melt0, _) = bead_curve(0.0);
        assert_eq!(pop0, 0.0);
        assert_eq!(melt0, 0.0);
        // Still the dealt shape just before the 1s hold expires.
        assert_eq!(bead_curve(BEAD_HOLD_MS - 1.0).1, 0.0);
        // Halfway through the melt, half morphed.
        let mid = bead_curve(BEAD_HOLD_MS + BEAD_MELT_MS * 0.5).1;
        assert!((mid - 0.5).abs() < 1e-6, "melt {mid}");
        assert_eq!(bead_curve(BEAD_HOLD_MS + BEAD_MELT_MS + 1.0).1, 1.0);
        // Twist settles by 900ms.
        assert!((bead_curve(900.0).2 - 1.0).abs() < 1e-6);
    }

    #[test]
    fn card_height_grows_with_wrapped_lines() {
        assert!(card_height_for(6) > card_height_for(2));
        // Small output: the fitted card still holds header + body +
        // field + error line without the field falling off the bottom.
        let lock = FallbackLock::new(
            Size::from((420, 300)),
            crate::ui::Palette::default(),
        );
        assert!(lock.rect.size.h <= 300);
        assert!(lock.rect.size.w <= 420);
        let fitted = ((lock.rect.size.h - (PADDING * 2 + HEADER_HEIGHT + 18 + INPUT_HEIGHT + 26 + 26))
            / LINE_HEIGHT)
            .max(1) as usize;
        let lines = wrap(
            BODY,
            font().as_deref(),
            lock.rect.size.w - PADDING * 2,
            FONT_SIZE,
        )
        .len()
        .min(fitted);
        let needed = PADDING + HEADER_HEIGHT + lines as i32 * LINE_HEIGHT + 18 + INPUT_HEIGHT;
        assert!(
            needed <= lock.rect.size.h,
            "field bottom {needed} exceeds card height {}",
            lock.rect.size.h
        );
    }

    #[test]
    fn beads_deal_on_push_and_die_on_backspace() {
        let mut lock = FallbackLock::new(
            Size::from((1280, 800)),
            crate::ui::Palette::default(),
        );
        lock.push('a');
        lock.push('b');
        assert_eq!(lock.field.beads.iter().filter(|b| b.dying_since.is_none()).count(), 2);
        assert_ne!(lock.field.beads[0].shape, lock.field.beads[1].shape);
        lock.backspace();
        assert_eq!(lock.field.text, "a");
        assert_eq!(lock.field.beads.iter().filter(|b| b.dying_since.is_some()).count(), 1);
        lock.clear();
        assert_eq!(lock.field.text, "");
        assert!(lock.field.beads.iter().all(|b| b.dying_since.is_some()));
    }

    #[test]
    fn body_text_wraps_to_the_card_width() {
        let lines = wrap(BODY, None, 600, 14.0);
        assert!(lines.len() >= 2);
        assert!(lines.iter().all(|line| line.chars().count() <= 120));
    }
}
