//! `kit-picker` — Kit-native screen-share chooser for xdg-desktop-portal-wlr.
//!
//! Implements the xdpw "simple" chooser contract
//! (`chooser_type=simple` in `~/.config/xdg-desktop-portal-wlr/Kit`):
//! xdg-desktop-portal-wlr execs this binary with no stdin list; the picker
//! enumerates `wl_output`s and `ext-foreign-toplevel-list-v1` handles itself
//! and prints exactly one line to stdout, then exits 0:
//!
//! ```text
//! Monitor: <wl_output name>
//! Window: <ext-foreign-toplevel-list identifier>
//! ```
//!
//! Declining (Esc, titlebar close, empty list confirmed) exits 0 with no
//! stdout output, which xdpw treats as a cancelled capture. Diagnostics
//! go to stderr only.
//!
//! Rendering is software rasterisation into a `wl_shm` ARGB8888 buffer
//! (rounded-rect SDF anti-aliasing in the same style as kitwm's titlebar),
//! with fontdue text from a system font (nothing is embedded). Colors come
//! from `~/.config/kit/matugen_colors.py` when present, else from the
//! `kit.ui(...)` hexes in `~/.config/kit/config.py`, else Material 3
//! baseline dark defaults.

#![allow(clippy::too_many_lines)]

use std::collections::HashMap;
use std::ffi::CString;
use std::io::Write as _;
use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fontdue::{Font, FontSettings};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry,
    wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{
    delegate_noop, event_created_child, Connection, Dispatch, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1, ext_foreign_toplevel_list_v1,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1, wp_fractional_scale_v1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1;

const APP_ID: &str = "kit-picker";
const TITLE: &str = "Share screen";
const SUBTITLE: &str = "Choose a screen or window to share";

const LOGICAL_W: i32 = 460;
const PAD: f64 = 24.0;
const ROW_H: f64 = 72.0;
const ROW_GAP: f64 = 8.0;
const FOOTER_H: f64 = 68.0;
const TAB_BAR_Y: f64 = PAD + 62.0;
const TAB_BAR_H: f64 = 40.0;
const LIST_TOP: f64 = PAD + 118.0;

type Rgba = [f32; 4];

fn rgba(rgb: [u8; 3], alpha: f32) -> Rgba {
    [
        f32::from(rgb[0]) / 255.0,
        f32::from(rgb[1]) / 255.0,
        f32::from(rgb[2]) / 255.0,
        alpha,
    ]
}

fn premultiply(color: Rgba, scale: f32) -> Rgba {
    let a = (color[3] * scale).clamp(0.0, 1.0);
    [
        color[0].clamp(0.0, 1.0) * a,
        color[1].clamp(0.0, 1.0) * a,
        color[2].clamp(0.0, 1.0) * a,
        a,
    ]
}

/// Blend a premultiplied RGBA float color into one ARGB8888 pixel
/// (little-endian byte order B, G, R, A).
fn blend_px(dst: &mut [u8], src: Rgba) {
    let inv = 1.0 - src[3];
    dst[0] = ((src[2] * 255.0) + f32::from(dst[0]) * inv).round() as u8;
    dst[1] = ((src[1] * 255.0) + f32::from(dst[1]) * inv).round() as u8;
    dst[2] = ((src[0] * 255.0) + f32::from(dst[2]) * inv).round() as u8;
    dst[3] = ((src[3] * 255.0) + f32::from(dst[3]) * inv).round() as u8;
}

// ── palette ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
#[allow(dead_code)] // all M3 roles are parsed; not every one is painted
struct Palette {
    surface: Rgba,
    surface_container: Rgba,
    surface_container_high: Rgba,
    surface_container_low: Rgba,
    on_surface: Rgba,
    on_surface_variant: Rgba,
    primary: Rgba,
    primary_container: Rgba,
    on_primary_container: Rgba,
    secondary_container: Rgba,
    outline: Rgba,
    outline_variant: Rgba,
}

fn parse_hex6(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#')?;
    if hex.len() < 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

fn quoted_before(text: &str) -> Option<String> {
    // Last quoted token ending before `text`'s end (the key in `"k": "#v"`).
    let bytes = text.as_bytes();
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            let start = i;
            let mut j = start;
            while j > 0 {
                j -= 1;
                if bytes[j] == quote {
                    return Some(text[j + 1..start].to_owned());
                }
            }
            return None;
        }
    }
    None
}

/// Parse `"key": "#rrggbb"` / `'key' = "#rrggbb"` style assignments.
fn parse_color_assignments(text: &str, into: &mut HashMap<String, [u8; 3]>) {
    for line in text.lines() {
        let Some(hash) = line.find('#') else { continue };
        let Some(rgb) = parse_hex6(&line[hash..]) else {
            continue;
        };
        // Drop the value's opening quote so `quoted_before` finds the key.
        let head = line[..hash]
            .trim_end()
            .trim_end_matches(['"', '\''])
            .trim_end();
        let Some(key) = quoted_before(head) else {
            // `key = "#hex"` without quotes on the key.
            let lhs = head.trim_end_matches(['=', ':', ' ']);
            let key = lhs
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap_or("")
                .trim();
            if key.is_empty() {
                continue;
            }
            into.entry(key.to_owned()).or_insert(rgb);
            continue;
        };
        let key = key.trim();
        if !key.is_empty()
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            into.entry(key.to_owned()).or_insert(rgb);
        }
    }
}

fn parse_kit_ui_block(text: &str, into: &mut HashMap<String, [u8; 3]>) {
    let Some(start) = text.find("kit.ui(") else {
        return;
    };
    let rest = &text[start..];
    let mut depth = 0i32;
    let mut end = rest.len();
    for (i, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end = i;
                    break;
                }
            }
            _ => {}
        }
    }
    parse_color_assignments(&rest[..end], into);
}

fn relative_luminance(c: Rgba) -> f32 {
    let lin = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// Readable ink on a filled chip/container of color `bg`.
fn on_color_for(bg: Rgba) -> Rgba {
    if relative_luminance(bg) > 0.35 {
        rgba([0x1c, 0x1b, 0x1f], 1.0)
    } else {
        rgba([0xf5, 0xf2, 0xfa], 1.0)
    }
}

fn load_palette() -> Palette {
    let mut colors: HashMap<String, [u8; 3]> = HashMap::new();
    if let Some(home) = std::env::var_os("HOME") {
        let kit_dir = PathBuf::from(home).join(".config/kit");
        if let Ok(text) = std::fs::read_to_string(kit_dir.join("matugen_colors.py")) {
            parse_color_assignments(&text, &mut colors);
        }
        if colors.is_empty() {
            if let Ok(text) = std::fs::read_to_string(kit_dir.join("config.py")) {
                parse_kit_ui_block(&text, &mut colors);
            }
        }
    }
    // Material 3 baseline (dark) fallbacks for any missing role.
    let get = |key: &str, default: [u8; 3]| rgba(*colors.get(key).unwrap_or(&default), 1.0);
    let surface = get("surface", [0x14, 0x12, 0x18]);
    let surface_container = get("surface_container", [0x21, 0x1f, 0x26]);
    let primary = get("primary", [0xd0, 0xbc, 0xff]);
    let primary_container = get("primary_container", [0x4f, 0x37, 0x8b]);
    let secondary_container = get("secondary_container", [0x4a, 0x44, 0x58]);
    let on_primary_container = match colors.get("on_primary_container") {
        Some(rgb) => rgba(*rgb, 1.0),
        None => on_color_for(primary_container),
    };
    Palette {
        surface,
        surface_container,
        surface_container_high: get("surface_container_high", [0x2b, 0x29, 0x30]),
        surface_container_low: get("surface_container_low", [0x1d, 0x1b, 0x20]),
        on_surface: get("on_surface", [0xe6, 0xe0, 0xe9]),
        on_surface_variant: get("on_surface_variant", [0xca, 0xc4, 0xd0]),
        primary,
        primary_container,
        on_primary_container,
        secondary_container,
        outline: get("outline", [0x93, 0x8f, 0x99]),
        outline_variant: get("outline_variant", [0x49, 0x45, 0x4f]),
    }
}

// ── fonts ──────────────────────────────────────────────────────────────────

fn find_font(dirs: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    fn walk(dir: &Path, names: &[&str], depth: usize, budget: &mut usize) -> Option<PathBuf> {
        if depth == 0 || *budget == 0 {
            return None;
        }
        *budget -= 1;
        for entry in std::fs::read_dir(dir).ok()? {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path.is_dir() {
                if let Some(found) = walk(&path, names, depth - 1, budget) {
                    return Some(found);
                }
            } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if names.contains(&name) {
                    return Some(path);
                }
            }
        }
        None
    }
    let mut budget = 4000usize;
    for wanted in names {
        for dir in dirs {
            if let Some(found) = walk(dir, &[wanted], 4, &mut budget) {
                return Some(found);
            }
        }
    }
    None
}

fn load_font_file(path: &Path) -> Option<Arc<Font>> {
    let bytes = std::fs::read(path).ok()?;
    Font::from_bytes(bytes, FontSettings::default())
        .ok()
        .map(Arc::new)
}

struct Fonts {
    regular: Option<Arc<Font>>,
    medium: Option<Arc<Font>>,
    bold: Option<Arc<Font>>,
    symbols: Option<Arc<Font>>,
    symbols_filled: Option<Arc<Font>>,
}

impl Fonts {
    fn load() -> Self {
        let mut dirs = vec![
            PathBuf::from("/usr/share/fonts"),
            PathBuf::from("/usr/local/share/fonts"),
        ];
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            dirs.push(home.join(".local/share/fonts"));
            dirs.push(home.join(".fonts"));
        }
        let embedded = |bytes: &[u8]| {
            Font::from_bytes(bytes.to_vec(), FontSettings::default())
                .ok()
                .map(Arc::new)
        };
        // Bundled kit fonts first (Roboto Flex + Material Symbols),
        // system faces only as fallback.
        let regular = embedded(include_bytes!("../../assets/fonts/RobotoFlex-Regular.ttf"))
            .or_else(|| {
                find_font(
                    &dirs,
                    &[
                        "RobotoFlex-Regular.ttf",
                        "DejaVuSans.ttf",
                        "NotoSans-Regular.ttf",
                        "LiberationSans-Regular.ttf",
                        "Cantarell-Regular.ttf",
                    ],
                )
                .and_then(|p| load_font_file(&p))
            });
        let medium = embedded(include_bytes!("../../assets/fonts/RobotoFlex-Medium.ttf"))
            .or_else(|| regular.clone());
        let bold = embedded(include_bytes!("../../assets/fonts/RobotoFlex-Bold.ttf"))
            .or_else(|| medium.clone())
            .or_else(|| regular.clone());
        let symbols =
            embedded(include_bytes!("../../assets/fonts/MaterialSymbolsRounded-Outlined.ttf"));
        let symbols_filled =
            embedded(include_bytes!("../../assets/fonts/MaterialSymbolsRounded-Filled.ttf"));
        atomical::log_diag!(
            "kit-picker: fonts regular={} medium={} bold={} symbols={}/{}",
            regular.is_some(),
            medium.is_some(),
            bold.is_some(),
            symbols.is_some(),
            symbols_filled.is_some()
        );
        Self { regular, bold, medium, symbols, symbols_filled }
    }
}

// ── canvas ─────────────────────────────────────────────────────────────────

struct Canvas<'a> {
    px: &'a mut [u8],
    stride: usize,
    w: i32,
    h: i32,
    s: f64,
}

/// M3 expressive springs (ExpressiveMotionTokens): spatial specs are
/// underdamped (default zeta 0.8/stiffness 380, fast 0.6/800), effects
/// critically damped (1.0/1600). Semi-implicit Euler substeps.
fn spring_step(x: &mut f64, v: &mut f64, target: f64, dt: f64, zeta: f64, stiffness: f64) {
    let steps = ((dt / (1.0 / 240.0)).ceil() as u32).clamp(1, 64);
    let h = dt / steps as f64;
    let w = stiffness.sqrt();
    for _ in 0..steps {
        let a = -stiffness * (*x - target) - 2.0 * zeta * w * *v;
        *v += a * h;
        *x += *v * h;
    }
    if spring_settled(*x, *v, target) {
        *x = target;
        *v = 0.0;
    }
}

fn spring_settled(x: f64, v: f64, target: f64) -> bool {
    (x - target).abs() < 0.05 && v.abs() < 0.5
}

/// M3 emphasized easing: cubic-bezier(0.2, 0, 0, 1), Newton-solved.
fn emphasized(t: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let (x1, y1, x2, y2) = (0.2f64, 0.0f64, 0.0f64, 1.0f64);
    let bez = |a: f64, b: f64, u: f64| {
        let m = 1.0 - u;
        3.0 * m * m * u * a + 3.0 * m * u * u * b + u * u * u
    };
    let mut u = t;
    for _ in 0..8 {
        let x = bez(x1, x2, u) - t;
        if x.abs() < 1e-6 {
            break;
        }
        // d/du of x(u): 3(1-u)^2 x1 + 6(1-u)u (x2-x1) + 3u^2 (1-x2)
        let d = 3.0 * (1.0 - u) * (1.0 - u) * x1
            + 6.0 * (1.0 - u) * u * (x2 - x1)
            + 3.0 * u * u * (1.0 - x2);
        if d.abs() < 1e-9 {
            break;
        }
        u = (u - x / d).clamp(0.0, 1.0);
    }
    bez(y1, y2, u)
}

fn rounded_sdf(x: f64, y: f64, w: f64, h: f64, r: f64) -> f64 {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let cx = w * 0.5;
    let cy = h * 0.5;
    let qx = (x - cx).abs() - (cx - r);
    let qy = (y - cy).abs() - (cy - r);
    if qx <= 0.0 && qy <= 0.0 {
        qx.max(qy) - r
    } else if qx <= 0.0 {
        qy - r
    } else if qy <= 0.0 {
        qx - r
    } else {
        (qx * qx + qy * qy).sqrt() - r
    }
}

impl Canvas<'_> {
    fn put(&mut self, bx: i32, by: i32, src: Rgba) {
        if bx < 0 || by < 0 || bx >= self.w || by >= self.h {
            return;
        }
        let idx = by as usize * self.stride + bx as usize * 4;
        if let Some(dst) = self.px.get_mut(idx..idx + 4) {
            blend_px(dst, src);
        }
    }

    fn fill_rounded(
        &mut self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
        color: Rgba,
        clip: (f64, f64, f64, f64),
    ) {
        let (cx0, cy0, cx1, cy1) = clip;
        let bx0 = (((x.max(cx0)) * self.s).floor() as i32 - 1).max(0);
        let by0 = (((y.max(cy0)) * self.s).floor() as i32 - 1).max(0);
        let bx1 = (((x + w).min(cx1)) * self.s).ceil() as i32 + 1;
        let by1 = (((y + h).min(cy1)) * self.s).ceil() as i32 + 1;
        let bx1 = bx1.min(self.w);
        let by1 = by1.min(self.h);
        if bx1 <= bx0 || by1 <= by0 {
            return;
        }
        for by in by0..by1 {
            for bx in bx0..bx1 {
                let lx = (f64::from(bx) + 0.5) / self.s - x;
                let ly = (f64::from(by) + 0.5) / self.s - y;
                let sdf = rounded_sdf(lx, ly, w, h, r);
                let coverage = (0.5 - sdf * self.s).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    self.put(bx, by, premultiply(color, coverage as f32));
                }
            }
        }
    }

    fn stroke_rounded(
        &mut self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
        thickness: f64,
        color: Rgba,
        clip: (f64, f64, f64, f64),
    ) {
        let half = thickness * 0.5 * self.s;
        let pad = half + 1.0;
        let bx0 = (((x * self.s) - pad).floor() as i32).max(0);
        let by0 = (((y * self.s) - pad).floor() as i32).max(0);
        let bx1 = ((((x + w) * self.s) + pad).ceil() as i32).min(self.w);
        let by1 = ((((y + h) * self.s) + pad).ceil() as i32).min(self.h);
        let (ccx0, ccy0, ccx1, ccy1) = clip;
        for by in by0..by1 {
            let ly = (f64::from(by) + 0.5) / self.s;
            if ly < ccy0 || ly >= ccy1 {
                continue;
            }
            for bx in bx0..bx1 {
                let lx = (f64::from(bx) + 0.5) / self.s;
                if lx < ccx0 || lx >= ccx1 {
                    continue;
                }
                let sdf = rounded_sdf(lx - x, ly - y, w, h, r) * self.s;
                let coverage = (half + 0.5 - sdf.abs()).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    self.put(bx, by, premultiply(color, coverage as f32));
                }
            }
        }
    }

    fn text_width(&self, font: &Font, text: &str, size: f64) -> f64 {
        let px_size = (size * self.s) as f32;
        let mut advance = 0.0f32;
        for ch in text.chars() {
            let (metrics, _) = font.rasterize(ch, px_size);
            advance += metrics.advance_width;
        }
        f64::from(advance) / self.s
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        font: &Font,
        text: &str,
        size: f64,
        x: f64,
        baseline: f64,
        color: Rgba,
        clip: (f64, f64, f64, f64),
    ) {
        let px_size = (size * self.s) as f32;
        let base_px = baseline * self.s;
        let mut pen = x * self.s;
        let premult = premultiply(color, 1.0);
        for ch in text.chars() {
            let (metrics, bitmap) = font.rasterize(ch, px_size);
            let left = pen + f64::from(metrics.xmin);
            let top = base_px - f64::from(metrics.ymin) - metrics.height as f64;
            for gy in 0..metrics.height {
                let py = top + gy as f64;
                let ly = py / self.s;
                if ly < clip.1 || ly >= clip.3 {
                    continue;
                }
                for gx in 0..metrics.width {
                    let px_f = left + gx as f64;
                    let lx = px_f / self.s;
                    if lx < clip.0 || lx >= clip.2 {
                        continue;
                    }
                    let coverage = f32::from(bitmap[gy * metrics.width + gx]) / 255.0;
                    if coverage <= 0.0 {
                        continue;
                    }
                    let mut src = premult;
                    src[0] *= coverage;
                    src[1] *= coverage;
                    src[2] *= coverage;
                    src[3] *= coverage;
                    self.put(px_f as i32, py as i32, src);
                }
            }
            pen += f64::from(metrics.advance_width);
        }
    }

    fn ellipsize(&self, font: &Font, text: &str, size: f64, max_w: f64) -> String {
        if max_w <= 0.0 || self.text_width(font, text, size) <= max_w {
            return text.to_owned();
        }
        let ellipsis = "\u{2026}";
        let mut keep: Vec<char> = text.chars().collect();
        while !keep.is_empty() {
            let candidate: String = keep.iter().collect::<String>() + ellipsis;
            if self.text_width(font, &candidate, size) <= max_w {
                return candidate;
            }
            keep.pop();
        }
        ellipsis.to_owned()
    }
}

// ── model ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct OutputInfo {
    global_name: u32,
    proxy: wl_output::WlOutput,
    name: String,
    xdg_name: String,
    description: String,
    xdg_description: String,
    make: String,
    model: String,
    mode_w: i32,
    mode_h: i32,
    scale: i32,
    done: bool,
}

impl OutputInfo {
    fn display_name(&self) -> String {
        if !self.name.is_empty() {
            self.name.clone()
        } else if !self.xdg_name.is_empty() {
            self.xdg_name.clone()
        } else {
            String::new()
        }
    }
    fn subtitle(&self) -> String {
        let desc = if !self.description.is_empty() {
            self.description.as_str()
        } else if !self.xdg_description.is_empty() {
            self.xdg_description.as_str()
        } else if !self.model.is_empty() || !self.make.is_empty() {
            return [self.make.as_str(), self.model.as_str()]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(" ");
        } else {
            ""
        };
        if self.mode_w > 0 && self.mode_h > 0 {
            if desc.is_empty() {
                format!("{}\u{d7}{}", self.mode_w, self.mode_h)
            } else {
                format!("{desc} \u{b7} {}\u{d7}{}", self.mode_w, self.mode_h)
            }
        } else {
            desc.to_owned()
        }
    }
}

#[derive(Debug)]
struct TopInfo {
    handle: ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
    identifier: String,
    title: String,
    app_id: String,
    pending_identifier: Option<String>,
    pending_title: Option<String>,
    pending_app_id: Option<String>,
    done_seen: bool,
    closed: bool,
}

#[derive(Debug, Clone)]
enum EntryKind {
    Monitor { name: String },
    Window { identifier: String },
}

#[derive(Debug, Clone)]
struct Entry {
    kind: EntryKind,
    title: String,
    subtitle: String,
    /// Leading chip glyph: monitor icon for displays, app initial otherwise.
    chip_initial: Option<char>,
    key: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ScaleMode {
    Integer(i32),
    Fractional(u32),
}

struct BufferSlot {
    buffer: wl_buffer::WlBuffer,
    pool: wl_shm_pool::WlShmPool,
    addr: usize,
    len: usize,
    w_px: i32,
    h_px: i32,
}

struct App {
    palette: Palette,
    fonts: Fonts,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    fractional_mgr: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    xdg_output_mgr: Option<wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1>,
    outputs: Vec<OutputInfo>,
    /// (xdg_output object id, index into outputs)
    xdg_outputs: Vec<(wayland_client::backend::ObjectId, usize)>,
    tops: Vec<TopInfo>,
    foreign_finished: bool,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    viewport: Option<wp_viewport::WpViewport>,
    fractional: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    buffer: Option<BufferSlot>,
    retiring: Vec<(wayland_client::backend::ObjectId, wl_buffer::WlBuffer, wl_shm_pool::WlShmPool, usize, usize)>,
    entries: Vec<Entry>,
    selected: usize,
    selected_key: Option<String>,
    hover: Option<usize>,
    scroll: f64,
    pointer: Option<(f64, f64)>,
    logical_w: i32,
    logical_h: i32,
    desired_w: i32,
    desired_h: i32,
    configured: bool,
    scale_mode: ScaleMode,
    dirty: bool,
    /// None = running, Some(Some(line)) = chosen, Some(None) = cancelled.
    result: Option<Option<String>>,
    /// On-screen row rects from the last layout (logical px): (entry, x, y, w, h).
    row_rects: Vec<(usize, f64, f64, f64, f64)>,
    cancel_rect: Option<(f64, f64, f64, f64)>,
    share_rect: Option<(f64, f64, f64, f64)>,
    /// Active tab: 0 = Screens, 1 = Windows.
    tab: usize,
    tab_keys: [Option<String>; 2],
    tab_rects: [(f64, f64, f64, f64); 2],
    tab_switch_at: Option<Instant>,
    shown_at: Option<Instant>,
    last_draw_at: Option<Instant>,
    /// Tab indicator spring (fast spatial: zeta 0.6, stiffness 800).
    ind_x: f64,
    ind_w: f64,
    ind_vx: f64,
    ind_vw: f64,
    ind_tx: f64,
    ind_tw: f64,
    ind_init: bool,
    /// Selection pill spring (default spatial: zeta 0.8, stiffness 380).
    hl_y: f64,
    hl_h: f64,
    hl_vy: f64,
    hl_vh: f64,
    hl_ty: f64,
    hl_th: f64,
    hl_init: bool,
    last_scroll: f64,
    content_height: f64,
}

impl App {
    fn new(palette: Palette, fonts: Fonts) -> Self {
        Self {
            palette,
            fonts,
            compositor: None,
            shm: None,
            wm_base: None,
            viewporter: None,
            fractional_mgr: None,
            xdg_output_mgr: None,
            outputs: Vec::new(),
            xdg_outputs: Vec::new(),
            tops: Vec::new(),
            foreign_finished: false,
            surface: None,
            xdg_surface: None,
            toplevel: None,
            viewport: None,
            fractional: None,
            buffer: None,
            retiring: Vec::new(),
            entries: Vec::new(),
            selected: 0,
            selected_key: None,
            hover: None,
            scroll: 0.0,
            pointer: None,
            logical_w: LOGICAL_W,
            logical_h: 440,
            desired_w: LOGICAL_W,
            desired_h: 440,
            configured: false,
            scale_mode: ScaleMode::Integer(1),
            dirty: true,
            result: None,
            row_rects: Vec::new(),
            cancel_rect: None,
            share_rect: None,
            tab: 0,
            tab_keys: [None, None],
            tab_rects: [(0.0, 0.0, 0.0, 0.0); 2],
            tab_switch_at: None,
            shown_at: None,
            last_draw_at: None,
            ind_x: 0.0,
            ind_w: 0.0,
            ind_vx: 0.0,
            ind_vw: 0.0,
            ind_tx: 0.0,
            ind_tw: 0.0,
            ind_init: false,
            hl_y: 0.0,
            hl_h: 0.0,
            hl_vy: 0.0,
            hl_vh: 0.0,
            hl_ty: 0.0,
            hl_th: 0.0,
            hl_init: false,
            last_scroll: 0.0,
            content_height: 0.0,
        }
    }

    fn rebuild_entries(&mut self) {
        let mut entries: Vec<Entry> = Vec::new();
        for output in &self.outputs {
            let name = output.display_name();
            entries.push(Entry {
                kind: EntryKind::Monitor { name: name.clone() },
                title: if name.is_empty() {
                    "Display".to_owned()
                } else {
                    name.clone()
                },
                subtitle: output.subtitle(),
                chip_initial: None,
                key: format!("monitor:{name}"),
            });
        }
        for top in &self.tops {
            if top.closed || top.app_id == APP_ID || top.identifier.is_empty() {
                continue;
            }
            let title = if !top.title.is_empty() {
                top.title.clone()
            } else if !top.app_id.is_empty() {
                top.app_id.clone()
            } else {
                "Window".to_owned()
            };
            let subtitle = if !top.app_id.is_empty() && top.app_id != title {
                top.app_id.clone()
            } else {
                String::new()
            };
            let initial = chip_initial_for(&top.app_id, &title);
            entries.push(Entry {
                kind: EntryKind::Window {
                    identifier: top.identifier.clone(),
                },
                title,
                subtitle,
                chip_initial: initial,
                key: format!("window:{}", top.identifier),
            });
        }
        self.entries = entries;
        // Restore selection by stable key when possible.
        if let Some(key) = &self.selected_key {
            if let Some(pos) = self.entries.iter().position(|e| &e.key == key) {
                self.selected = pos;
            }
        }
        if !self.entries.is_empty() && self.selected >= self.entries.len() {
            self.selected = self.entries.len() - 1;
        }
        // Selection must live in the active tab; flip tabs if the
        // current one is empty but the other has entries.
        let in_tab = |e: &Entry, tab: usize| {
            matches!(e.kind, EntryKind::Monitor { .. }) == (tab == 0)
        };
        if !self.entries.iter().any(|e| in_tab(e, self.tab))
            && self.entries.iter().any(|e| in_tab(e, 1 - self.tab))
        {
            self.tab = 1 - self.tab;
        }
        if self.entries.get(self.selected).is_none_or(|e| !in_tab(e, self.tab))
            && let Some(pos) = self.entries.iter().position(|e| in_tab(e, self.tab))
        {
            self.selected = pos;
        }
        if let Some(entry) = self.entries.get(self.selected) {
            self.selected_key = Some(entry.key.clone());
        }
        self.dirty = true;
    }

    fn enumeration_complete(&self) -> bool {
        let outputs_done = !self.outputs.is_empty()
            && self.outputs.iter().all(|o| o.done);
        let tops_done = self
            .tops
            .iter()
            .all(|t| t.done_seen || t.closed);
        outputs_done && tops_done
    }

    fn entry_line(&self, entry: &Entry) -> Option<String> {
        match &entry.kind {
            EntryKind::Monitor { name } => {
                if name.is_empty() {
                    None
                } else {
                    Some(format!("Monitor: {name}"))
                }
            }
            EntryKind::Window { identifier } => Some(format!("Window: {identifier}")),
        }
    }

    fn confirm_selected(&mut self) {
        let line = self
            .entries
            .get(self.selected)
            .and_then(|e| self.entry_line(e));
        atomical::log_prod!("kit-picker: confirm {line:?}");
        self.result = Some(line);
    }

    fn cancel(&mut self) {
        atomical::log_prod!("kit-picker: cancelled");
        if self.result.is_none() {
            self.result = Some(None);
        }
    }

    fn switch_tab(&mut self, tab: usize) {
        if tab == self.tab {
            return;
        }
        self.tab_keys[self.tab] = self.selected_key.clone();
        self.tab = tab;
        self.selected_key = self.tab_keys[tab].clone();
        self.scroll = 0.0;
        self.tab_switch_at = Some(Instant::now());
        self.rebuild_entries();
        self.dirty = true;
    }

    fn animating(&self) -> bool {
        let timed = |at: &Option<Instant>, ms: u128| {
            at.is_some_and(|t| t.elapsed().as_millis() < ms)
        };
        timed(&self.shown_at, 300)
            || timed(&self.tab_switch_at, 600)
            || !spring_settled(self.ind_x, self.ind_vx, self.ind_tx)
            || !spring_settled(self.ind_w, self.ind_vw, self.ind_tw)
            || self.hl_init
                && (!spring_settled(self.hl_y, self.hl_vy, self.hl_ty)
                    || !spring_settled(self.hl_h, self.hl_vh, self.hl_th))
    }

    fn move_selection(&mut self, delta: i32) {
        let visible: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e.kind, EntryKind::Monitor { .. }) == (self.tab == 0))
            .map(|(i, _)| i)
            .collect();
        if visible.is_empty() {
            return;
        }
        let pos = visible.iter().position(|&i| i == self.selected).unwrap_or(0) as i32;
        let next = (pos + delta).rem_euclid(visible.len() as i32) as usize;
        self.selected = visible[next];
        if let Some(entry) = self.entries.get(self.selected) {
            self.selected_key = Some(entry.key.clone());
        }
        self.dirty = true;
    }
}

fn chip_initial_for(app_id: &str, title: &str) -> Option<char> {
    let source = if app_id.is_empty() { title } else { app_id };
    let last = source.rsplit('.').next().unwrap_or(source);
    let text = if last.is_empty() { source } else { last };
    text.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
}

/// Height (logical px) the content needs at zero scroll, including footer.
fn sections_height(entries: &[Entry]) -> f64 {
    // Tabbed: the window fits the taller tab; the list scrolls.
    let n_monitors = entries
        .iter()
        .filter(|e| matches!(e.kind, EntryKind::Monitor { .. }))
        .count();
    let n_windows = entries.len() - n_monitors;
    let n = n_monitors.max(n_windows);
    let mut h = LIST_TOP + n as f64 * (ROW_H + ROW_GAP);
    if n == 0 {
        h += ROW_H + ROW_GAP;
    }
    h + FOOTER_H
}

fn desired_height(entries: &[Entry]) -> i32 {
    let h = sections_height(entries).round() as i32;
    // Portrait-ish picker: tall window, list scrolls when long.
    h.clamp(560, 800)
}

// ── dispatch ───────────────────────────────────────────────────────────────

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                atomical::log_diag!("kit-picker: global {name} {interface} v{version}");
                match interface.as_str() {
                    "wl_compositor" => {
                        state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                            name,
                            version.min(4),
                            qh,
                            (),
                        ));
                    }
                    "wl_shm" => {
                        state.shm = Some(
                            registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ()),
                        );
                    }
                    "wl_output" => {
                        let proxy = registry.bind::<wl_output::WlOutput, _, _>(
                            name,
                            version.min(4),
                            qh,
                            (),
                        );
                        state.outputs.push(OutputInfo {
                            global_name: name,
                            proxy,
                            name: String::new(),
                            xdg_name: String::new(),
                            description: String::new(),
                            xdg_description: String::new(),
                            make: String::new(),
                            model: String::new(),
                            mode_w: 0,
                            mode_h: 0,
                            scale: 1,
                            done: false,
                        });
                    }
                    "wl_seat" => {
                        registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), qh, ());
                    }
                    "xdg_wm_base" => {
                        state.wm_base = Some(registry.bind::<xdg_wm_base::XdgWmBase, _, _>(
                            name,
                            version.min(2),
                            qh,
                            (),
                        ));
                    }
                    "wp_viewporter" => {
                        state.viewporter = Some(registry.bind::<wp_viewporter::WpViewporter, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ));
                    }
                    "wp_fractional_scale_manager_v1" => {
                        state.fractional_mgr = Some(
                            registry.bind::<
                                wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
                                _,
                                _,
                            >(name, 1, qh, ()),
                        );
                    }
                    "ext_foreign_toplevel_list_v1" => {
                        registry.bind::<
                            ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1,
                            _,
                            _,
                        >(name, 1, qh, ());
                    }
                    "zxdg_output_manager_v1" => {
                        state.xdg_output_mgr = Some(
                            registry.bind::<
                                wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1,
                                _,
                                _,
                            >(name, version.min(2), qh, ()),
                        );
                    }
                    _ => {}
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.outputs.retain(|o| o.global_name != name);
                state.rebuild_entries();
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for App {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = output.id();
        let Some(info) = state.outputs.iter_mut().find(|o| o.proxy.id() == id) else {
            return;
        };
        match event {
            wl_output::Event::Geometry { make, model, .. } => {
                info.make = make;
                info.model = model;
            }
            wl_output::Event::Mode { width, height, .. } => {
                info.mode_w = width;
                info.mode_h = height;
            }
            wl_output::Event::Done => {
                info.done = true;
            }
            wl_output::Event::Scale { factor } => {
                info.scale = factor.max(1);
            }
            wl_output::Event::Name { name } => {
                info.name = name;
            }
            wl_output::Event::Description { description } => {
                info.description = description;
            }
            _ => {}
        }
    }
}

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, ()> for App {
    fn event(
        state: &mut Self,
        xdg_output: &zxdg_output_v1::ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = xdg_output.id();
        let Some(&(_, idx)) = state.xdg_outputs.iter().find(|(oid, _)| *oid == id) else {
            return;
        };
        let Some(info) = state.outputs.get_mut(idx) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::Name { name } => info.xdg_name = name,
            zxdg_output_v1::Event::Description { description } => {
                info.xdg_description = description;
            }
            _ => {}
        }
    }
}

impl Dispatch<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } => {
                state.tops.push(TopInfo {
                    handle: toplevel,
                    identifier: String::new(),
                    title: String::new(),
                    app_id: String::new(),
                    pending_identifier: None,
                    pending_title: None,
                    pending_app_id: None,
                    done_seen: false,
                    closed: false,
                });
                let _ = qh;
            }
            ext_foreign_toplevel_list_v1::Event::Finished => {
                state.foreign_finished = true;
            }
            _ => {}
        }
    }

    // `toplevel` (opcode 0) is a server-created child object.
    event_created_child!(App, ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, [
        0 => (ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ())
    ]);
}

impl Dispatch<ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ()> for App {
    fn event(
        state: &mut Self,
        handle: &ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = handle.id();
        let mut changed = false;
        {
            let Some(top) = state.tops.iter_mut().find(|t| t.handle.id() == id) else {
                return;
            };
            match event {
                ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                    top.pending_title = Some(title);
                }
                ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                    top.pending_app_id = Some(app_id);
                }
                ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                    top.pending_identifier = Some(identifier);
                }
                ext_foreign_toplevel_handle_v1::Event::Done => {
                    if let Some(v) = top.pending_identifier.take() {
                        top.identifier = v;
                    }
                    if let Some(v) = top.pending_title.take() {
                        top.title = v;
                    }
                    if let Some(v) = top.pending_app_id.take() {
                        top.app_id = v;
                    }
                    top.done_seen = true;
                    changed = true;
                }
                ext_foreign_toplevel_handle_v1::Event::Closed => {
                    top.closed = true;
                    changed = true;
                }
                _ => {}
            }
        }
        if changed {
            state.rebuild_entries();
        }
    }
}

delegate_noop!(App: ignore wl_compositor::WlCompositor);
delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_callback::WlCallback);
delegate_noop!(
    App: ignore wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1
);
delegate_noop!(App: ignore wp_viewporter::WpViewporter);
delegate_noop!(App: ignore wp_viewport::WpViewport);
delegate_noop!(
    App: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1
);

impl Dispatch<wl_buffer::WlBuffer, ()> for App {
    fn event(
        state: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            let id = buffer.id();
            if let Some(pos) = state.retiring.iter().position(|(oid, _, _, _, _)| *oid == id) {
                let (_, old_buffer, old_pool, addr, len) = state.retiring.remove(pos);
                old_buffer.destroy();
                old_pool.destroy();
                if addr != 0 {
                    // SAFETY: addr/len came from our own mmap in draw().
                    unsafe {
                        libc::munmap(addr as *mut libc::c_void, len);
                    }
                }
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        _: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(qh, ());
            }
            if caps.contains(wl_seat::Capability::Pointer) {
                seat.get_pointer(qh, ());
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key {
            key,
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
            ..
        } = event
        {
            // Accept both raw evdev codes and evdev+8 (xkb) codes.
            match key {
                1 | 9 => state.cancel(),                 // Esc
                28 | 36 | 96 | 104 => state.confirm_selected(), // Enter / KpEnter
                103 | 111 => state.move_selection(-1), // Up
                108 | 116 => state.move_selection(1),   // Down
                15 | 23 => state.switch_tab(1 - state.tab), // Tab
                105 | 106 => state.switch_tab(1 - state.tab), // Left/Right
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer = Some((surface_x, surface_y));
                state.update_hover();
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer = None;
                state.hover = None;
                state.dirty = true;
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer = Some((surface_x, surface_y));
                state.update_hover();
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => {
                if button == 272 {
                    let (surface_x, surface_y) = state.pointer.unwrap_or((-1.0, -1.0));
                    let in_rect = |r: &Option<(f64, f64, f64, f64)>| {
                        r.is_some_and(|(rx, ry, rw, rh)| {
                            surface_x >= rx && surface_x < rx + rw && surface_y >= ry && surface_y < ry + rh
                        })
                    };
                    let tab_hit = state
                        .tab_rects
                        .iter()
                        .position(|(rx, ry, rw, rh)| {
                            surface_x >= *rx
                                && surface_x < *rx + *rw
                                && surface_y >= *ry
                                && surface_y < *ry + *rh
                        });
                    if let Some(tab) = tab_hit {
                        state.switch_tab(tab);
                    } else if in_rect(&state.share_rect) {
                        state.confirm_selected();
                    } else if in_rect(&state.cancel_rect) {
                        state.cancel();
                    } else {
                        // BTN_LEFT: select + confirm.
                        if let Some(idx) = state.hover.or(Some(state.selected)) {
                            state.selected = idx;
                        }
                        state.confirm_selected();
                    }
                }
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
                value,
                ..
            } => {
                state.scroll = (state.scroll - value * 0.5).max(0.0);
                state.dirty = true;
            }
            _ => {}
        }
    }
}

impl App {
    fn update_hover(&mut self) {
        let Some((x, y)) = self.pointer else { return };
        let hit = self
            .row_rects
            .iter()
            .find(|(_, rx, ry, rw, rh)| x >= *rx && x < *rx + *rw && y >= *ry && y < *ry + *rh)
            .map(|(idx, ..)| *idx);
        if hit != self.hover {
            self.hover = hit;
            if let Some(idx) = hit {
                self.selected = idx;
                if let Some(entry) = self.entries.get(idx) {
                    self.selected_key = Some(entry.key.clone());
                }
            }
            self.dirty = true;
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::Enter { output } = event {
            if matches!(state.scale_mode, ScaleMode::Integer(_)) {
                if let Some(info) = state.outputs.iter().find(|o| o.proxy.id() == output.id()) {
                    let s = info.scale.max(1);
                    if state.scale_mode != ScaleMode::Integer(s) {
                        state.scale_mode = ScaleMode::Integer(s);
                        state.dirty = true;
                    }
                }
            }
        }
    }
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            if scale > 0 && state.scale_mode != ScaleMode::Fractional(scale) {
                atomical::log_diag!("kit-picker: fractional scale {scale}/120");
                state.scale_mode = ScaleMode::Fractional(scale);
                state.dirty = true;
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            state.configured = true;
            state.dirty = true;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Close => state.cancel(),
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if width > 0 && height > 0 {
                    state.logical_w = width;
                    state.logical_h = height;
                    state.dirty = true;
                }
            }
            xdg_toplevel::Event::ConfigureBounds { width, height } => {
                atomical::log_diag!("kit-picker: configure bounds {width}x{height}");
            }
            _ => {}
        }
    }
}

// ── rendering ──────────────────────────────────────────────────────────────

struct LayoutRow {
    entry: usize,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn compute_layout(
    app: &App,
    width: f64,
    scroll: f64,
) -> (Vec<LayoutRow>, Vec<(String, f64, f64)>, f64) {
    // Returns (rows on screen, section headers (label, x, baseline_y) in
    // unscrolled content coords, content bottom in unscrolled coords).
    let mut rows = Vec::new();
    let mut cursor = LIST_TOP;
    let row_w = width - PAD * 2.0;
    for (idx, entry) in app.entries.iter().enumerate() {
        let is_mon = matches!(entry.kind, EntryKind::Monitor { .. });
        if is_mon != (app.tab == 0) {
            continue;
        }
        rows.push(LayoutRow {
            entry: idx,
            x: PAD,
            y: cursor - scroll,
            w: row_w,
            h: ROW_H,
        });
        cursor += ROW_H + ROW_GAP;
    }
    if rows.is_empty() {
        cursor += ROW_H + ROW_GAP;
    }
    (rows, Vec::new(), cursor)
}

impl App {
    fn scale_factor(&self) -> f64 {
        match self.scale_mode {
            ScaleMode::Fractional(s) => f64::from(s.max(1)) / 120.0,
            ScaleMode::Integer(s) => f64::from(s.max(1)),
        }
    }

    fn ensure_buffer(&mut self, qh: &QueueHandle<Self>, bw: i32, bh: i32) {
        let need = (bw.max(1) * bh.max(1) * 4) as usize;
        let ok = self
            .buffer
            .as_ref()
            .is_some_and(|b| b.w_px == bw && b.h_px == bh && b.len >= need);
        if ok {
            return;
        }
        let Some(shm) = self.shm.clone() else {
            return;
        };
        let name = CString::new("kit-picker-buffer").unwrap();
        // SAFETY: plain libc calls with valid arguments.
        let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            atomical::log_error!("kit-picker: memfd_create failed");
            return;
        }
        // SAFETY: fd is a fresh memfd.
        let rc = unsafe { libc::ftruncate(fd, need as libc::off_t) };
        if rc != 0 {
            // SAFETY: fd still owned by us.
            unsafe { libc::close(fd) };
            atomical::log_error!("kit-picker: ftruncate failed");
            return;
        }
        // SAFETY: fresh memfd of exactly `need` bytes, private mapping.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                need,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            // SAFETY: fd still owned by us.
            unsafe { libc::close(fd) };
            atomical::log_error!("kit-picker: mmap failed");
            return;
        }
        let pool = shm.create_pool(
            // SAFETY: fd is a valid memfd we own.
            unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) },
            need as i32,
            qh,
            (),
        );
        // SAFETY: fd still owned by us; the pool duplicated it.
        unsafe { libc::close(fd) };
        let buffer = pool.create_buffer(
            0,
            bw.max(1),
            bh.max(1),
            bw.max(1) * 4,
            wl_shm::Format::Argb8888,
            qh,
            (),
        );
        let slot = BufferSlot {
            buffer,
            pool,
            addr: ptr as usize,
            len: need,
            w_px: bw,
            h_px: bh,
        };
        if let Some(old) = self.buffer.replace(slot) {
            let id = old.buffer.id();
            self.retiring
                .push((id, old.buffer, old.pool, old.addr, old.len));
        }
    }

    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let Some(surface) = self.surface.clone() else {
            return;
        };
        if !self.configured {
            return;
        }
        let lw = self.logical_w.max(1);
        let lh = self.logical_h.max(1);
        let s = self.scale_factor();
        let bw = ((f64::from(lw) * s).round() as i32).max(1);
        let bh = ((f64::from(lh) * s).round() as i32).max(1);
        self.ensure_buffer(qh, bw, bh);
        let Some(slot) = self.buffer.as_ref() else {
            return;
        };
        let stride = (bw * 4) as usize;
        let buffer_proxy = slot.buffer.clone();
        let addr = slot.addr;
        let len = slot.len;
        // SAFETY: addr/len are our own live mmap of len bytes.
        let pixels: &mut [u8] = unsafe { std::slice::from_raw_parts_mut(addr as *mut u8, len) };
        pixels.fill(0);

        let mut pal = self.palette.clone();
        let width = f64::from(lw);
        let height = f64::from(lh);
        let now = Instant::now();
        if self.shown_at.is_none() {
            self.shown_at = Some(now);
        }
        let entrance_p = self.shown_at.map_or(1.0, |at| {
            emphasized((now.duration_since(at).as_millis() as f64) / 300.0)
        }) as f32;
        if entrance_p < 1.0 {
            for c in [
                &mut pal.surface,
                &mut pal.surface_container,
                &mut pal.surface_container_high,
                &mut pal.surface_container_low,
                &mut pal.on_surface,
                &mut pal.on_surface_variant,
                &mut pal.primary,
                &mut pal.primary_container,
                &mut pal.on_primary_container,
                &mut pal.secondary_container,
                &mut pal.outline,
                &mut pal.outline_variant,
            ] {
                c[3] *= entrance_p;
            }
        }
        let dt = self
            .last_draw_at
            .map_or(0.016, |at| now.duration_since(at).as_secs_f64().clamp(0.0, 0.05));
        self.last_draw_at = Some(now);
        {
            let seg_w = (width - PAD * 2.0) * 0.5;
            self.ind_tx = PAD + 4.0 + self.tab as f64 * seg_w;
            self.ind_tw = seg_w - 8.0;
            spring_step(&mut self.ind_x, &mut self.ind_vx, self.ind_tx, dt, 0.6, 800.0);
            spring_step(&mut self.ind_w, &mut self.ind_vw, self.ind_tw, dt, 0.6, 800.0);
        }
        let viewport_bottom = height - FOOTER_H;
        let clip_all = (0.0, 0.0, width, height);
        let clip_list = (0.0, LIST_TOP, width, viewport_bottom);

        // Scroll so the selected row stays visible.
        let (pre_rows, _, content_bottom) = compute_layout(self, width, self.scroll);
        if let Some(sel) = pre_rows.iter().find(|r| r.entry == self.selected) {
            let mut scroll = self.scroll;
            if sel.y < LIST_TOP {
                scroll -= LIST_TOP - sel.y;
            } else if sel.y + sel.h > viewport_bottom {
                scroll += (sel.y + sel.h) - viewport_bottom;
            }
            let max_scroll = (content_bottom - FOOTER_H - viewport_bottom).max(0.0);
            self.scroll = scroll.clamp(0.0, max_scroll);
        }
        let (rows, headers, content_bottom) = compute_layout(self, width, self.scroll);
        self.content_height = content_bottom;

        let mut canvas = Canvas {
            px: pixels,
            stride,
            w: bw,
            h: bh,
            s,
        };
        let full = (0.0, 0.0, width, height);
        canvas.fill_rounded(0.0, 0.0, width, height, 28.0, pal.surface_container_high, full);
        {
            let mut edge = pal.outline_variant;
            edge[3] = 0.8;
            canvas.stroke_rounded(0.75, 0.75, width - 1.5, height - 1.5, 28.0, 1.5, edge, full);
        }

        let regular = self.fonts.regular.clone();
        let medium = self.fonts.medium.clone();
        let bold = self.fonts.bold.clone();
        let symbols = self.fonts.symbols.clone();
        let symbols_filled = self.fonts.symbols_filled.clone();
        // Header: tonal icon chip beside the headline (kit card language).
        {
            let chip = 44.0;
            canvas.fill_rounded(PAD, PAD, chip, chip, 16.0, pal.primary_container, full);
            let ink = pal.on_primary_container;
            let cx = PAD + chip * 0.5;
            let cy = PAD + chip * 0.5;
            if let Some(f) = &symbols {
                draw_symbol(&mut canvas, f, '\u{ec08}', 28.0, cx, cy, ink, full);
            }
        }
        let title_x = PAD + 58.0;
        if let Some(font) = &regular {
            canvas.draw_text(font, TITLE, 24.0, title_x, PAD + 30.0, pal.on_surface, clip_all);
        }
        if let Some(font) = &regular {
            canvas.draw_text(
                font,
                SUBTITLE,
                14.0,
                title_x,
                PAD + 50.0,
                pal.on_surface_variant,
                clip_all,
            );
        }

        // Tab bar: segmented pill with a spring-driven indicator.
        {
            let seg_w = (width - PAD * 2.0) * 0.5;
            let tab_y = TAB_BAR_Y;
            self.tab_rects = [
                (PAD, tab_y, seg_w, TAB_BAR_H),
                (PAD + seg_w, tab_y, seg_w, TAB_BAR_H),
            ];
            canvas.stroke_rounded(
                PAD + 0.5,
                tab_y + 0.5,
                width - PAD * 2.0 - 1.0,
                TAB_BAR_H - 1.0,
                (TAB_BAR_H - 1.0) * 0.5,
                1.0,
                pal.outline_variant,
                full,
            );
            canvas.fill_rounded(
                PAD + seg_w - 0.5,
                tab_y + 8.0,
                1.0,
                TAB_BAR_H - 16.0,
                0.5,
                pal.outline_variant,
                full,
            );
            if !self.ind_init {
                self.ind_x = PAD + 4.0 + (1 - self.tab) as f64 * seg_w;
                self.ind_w = self.ind_tw;
                self.ind_vx = 0.0;
                self.ind_vw = 0.0;
                self.ind_init = true;
            }
            canvas.fill_rounded(
                self.ind_x,
                tab_y + 4.0,
                self.ind_w,
                TAB_BAR_H - 8.0,
                (TAB_BAR_H - 8.0) * 0.5,
                pal.secondary_container,
                full,
            );
            for i in 0..2 {
                let (rx, _, rw, _) = self.tab_rects[i];
                let label = if i == 0 { "Screens" } else { "Windows" };
                let selected_tab = i == self.tab;
                let ink = if selected_tab {
                    on_color_for(pal.secondary_container)
                } else {
                    pal.on_surface_variant
                };
                let font = if selected_tab { &bold } else { &medium };
                if let Some(font) = font {
                    let tw = canvas.text_width(font, label, 14.0);
                    let glyph = 18.0;
                    let total = glyph + 8.0 + tw;
                    let gx = rx + (rw - total) * 0.5;
                    let lx = gx + glyph + 8.0;
                    let cy = tab_y + TAB_BAR_H * 0.5;
                    let glyph_ch = if i == 0 { '\u{ef5b}' } else { '\u{e069}' };
                    let glyph_font = &symbols;
                    if let Some(f) = glyph_font {
                        draw_symbol(&mut canvas, f, glyph_ch, 22.0, gx + glyph * 0.5, cy, ink, full);
                    }
                    canvas.draw_text(font, label, 14.0, lx, cy + 5.0, ink, full);
                }
            }
        }

        // Section headers (shift with scroll).
        for (label, hx, hy) in &headers {
            if let Some(font) = &bold {
                canvas.draw_text(
                    font,
                    &label.to_uppercase(),
                    12.5,
                    *hx,
                    hy - self.scroll,
                    pal.on_surface_variant,
                    clip_list,
                );
            }
        }

        self.row_rects.clear();
        // Selection pill: springs between rows (default spatial).
        if let Some(sel) = rows.iter().find(|r| r.entry == self.selected) {
            if !self.hl_init || (self.scroll - self.last_scroll).abs() > 0.01 {
                self.hl_y = sel.y;
                self.hl_h = sel.h;
                self.hl_vy = 0.0;
                self.hl_vh = 0.0;
                self.hl_init = true;
            }
            self.hl_ty = sel.y;
            self.hl_th = sel.h;
            spring_step(&mut self.hl_y, &mut self.hl_vy, self.hl_ty, dt, 0.8, 380.0);
            spring_step(&mut self.hl_h, &mut self.hl_vh, self.hl_th, dt, 0.8, 380.0);
            let pill_fade = match self.tab_switch_at {
                Some(at) => {
                    emphasized((now.duration_since(at).as_millis() as f64) / 300.0) as f32
                }
                None => 1.0,
            };
            let mut pill = pal.primary_container;
            pill[3] *= pill_fade;
            canvas.fill_rounded(PAD, self.hl_y, width - PAD * 2.0, self.hl_h, 20.0, pill, clip_list);
        }
        self.last_scroll = self.scroll;
        for (pos, row) in rows.iter().enumerate() {
            // Tab-switch stagger: rows fade/rise in, emphasized ease.
            let (dy, row_alpha) = match self.tab_switch_at {
                Some(at) => {
                    let elapsed = now.duration_since(at).as_millis() as f64 - pos as f64 * 30.0;
                    let p = emphasized((elapsed / 300.0).clamp(0.0, 1.0));
                    ((1.0 - p) * 10.0, p as f32)
                }
                None => (0.0, 1.0),
            };
            let draw_y = row.y + dy;
            self.row_rects.push((row.entry, row.x, draw_y, row.w, row.h));
            let Some(entry) = self.entries.get(row.entry) else {
                continue;
            };
            let selected = row.entry == self.selected;
            let hovered = self.hover == Some(row.entry);
            let cy = draw_y + row.h * 0.5;
            if !selected && hovered {
                let mut c = pal.surface_container_high;
                c[3] *= row_alpha;
                canvas.fill_rounded(row.x, draw_y, row.w, row.h, 20.0, c, clip_list);
            } else if !selected {
                let mut bg = pal.surface_container_low;
                bg[3] = 0.55 * row_alpha;
                canvas.fill_rounded(row.x, draw_y, row.w, row.h, 20.0, bg, clip_list);
            }
            let mut title_color = if selected {
                pal.on_primary_container
            } else {
                pal.on_surface
            };
            title_color[3] *= row_alpha;
            let mut sub_color = if selected {
                let mut c = pal.on_primary_container;
                c[3] = 0.75;
                c
            } else {
                pal.on_surface_variant
            };
            sub_color[3] *= row_alpha;
            draw_row_contents(
                &mut canvas,
                &regular,
                &bold,
                &symbols,
                &symbols_filled,
                entry,
                row.x,
                cy,
                row.w,
                &pal,
                selected,
                sub_color,
                title_color,
                clip_list,
                row_alpha,
            );
        }

        if rows.is_empty() {
            let cx = width * 0.5;
            let cy = LIST_TOP + 56.0;
            canvas.fill_rounded(
                cx - 32.0,
                cy - 32.0,
                64.0,
                64.0,
                32.0,
                pal.secondary_container,
                clip_all,
            );
            let ink = on_color_for(pal.secondary_container);
            if let Some(f) = &symbols {
                draw_symbol(&mut canvas, f, '\u{ec08}', 38.0, cx, cy, ink, clip_all);
            }
            if let Some(font) = &regular {
                let text = if self.tab == 0 {
                    "No displays found"
                } else {
                    "No windows found"
                };
                let tw = canvas.text_width(font, text, 14.0);
                canvas.draw_text(
                    font,
                    text,
                    14.0,
                    (width - tw) * 0.5,
                    cy + 58.0,
                    pal.on_surface_variant,
                    clip_all,
                );
            }
        }

        // Footer divider + hint.
        // Scrollbar thumb (only when content overflows the viewport).
        {
            let viewport_bottom = height - FOOTER_H;
            let visible = viewport_bottom - LIST_TOP;
            let total = self.content_height - LIST_TOP;
            if total > visible && visible > 0.0 {
                let track_x = width - PAD - 3.0;
                let track_h = visible;
                let thumb_h = (track_h * visible / total).max(24.0);
                let max_scroll = total - visible;
                let frac = if max_scroll > 0.0 {
                    (self.scroll / max_scroll).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let thumb_y = LIST_TOP + frac * (track_h - thumb_h);
                let mut thumb = pal.on_surface_variant;
                thumb[3] = 0.55;
                canvas.fill_rounded(
                    track_x,
                    thumb_y,
                    6.0,
                    thumb_h,
                    3.0,
                    thumb,
                    clip_all,
                );
            }
        }
        let footer_y = height - FOOTER_H + 8.0;
        let mut div = pal.outline_variant;
        div[3] = 0.6;
        canvas.fill_rounded(PAD, footer_y, width - PAD * 2.0, 1.0, 0.5, div, clip_all);
        // Dialog actions: tonal Cancel + filled Share, bottom-right.
        {
            let btn_h = 40.0;
            let btn_y = height - FOOTER_H + (FOOTER_H - btn_h) * 0.5 + 4.0;
            let share_w = 112.0;
            let cancel_w = 96.0;
            let share_x = width - PAD - share_w;
            let cancel_x = share_x - 8.0 - cancel_w;
            self.share_rect = Some((share_x, btn_y, share_w, btn_h));
            self.cancel_rect = Some((cancel_x, btn_y, cancel_w, btn_h));
            let in_btn = |x: f64, w: f64| {
                self.pointer
                    .is_some_and(|(px, py)| px >= x && px < x + w && py >= btn_y && py < btn_y + btn_h)
            };
            let share_hover = in_btn(share_x, share_w);
            let cancel_hover = in_btn(cancel_x, cancel_w);
            let share_fill = if share_hover { pal.primary } else { pal.primary_container };
            let share_ink = on_color_for(share_fill);
            canvas.fill_rounded(share_x, btn_y, share_w, btn_h, btn_h * 0.5, share_fill, clip_all);
            let cancel_fill = if cancel_hover {
                let mut c = pal.primary;
                c[3] *= 0.08;
                c
            } else {
                let mut c = pal.primary;
                c[3] = 0.0;
                c
            };
            canvas.fill_rounded(cancel_x, btn_y, cancel_w, btn_h, btn_h * 0.5, cancel_fill, clip_all);
            let cancel_ink = pal.primary;
            if let Some(font) = &medium {
                for (label, bx, bw, ink) in [
                    ("Cancel", cancel_x, cancel_w, cancel_ink),
                    ("Share", share_x, share_w, share_ink),
                ] {
                    let tw = canvas.text_width(font, label, 14.0);
                    canvas.draw_text(
                        font,
                        label,
                        14.0,
                        bx + (bw - tw) * 0.5,
                        btn_y + btn_h * 0.5 + 5.0,
                        ink,
                        clip_all,
                    );
                }
            }
        }
        drop(canvas);

        surface.set_buffer_scale(match self.scale_mode {
            ScaleMode::Fractional(_) => 1,
            ScaleMode::Integer(s) => s.max(1),
        });
        if let Some(viewport) = &self.viewport {
            if matches!(self.scale_mode, ScaleMode::Fractional(_)) {
                viewport.set_destination(lw, lh);
            }
        }
        surface.damage_buffer(0, 0, bw, bh);
        surface.attach(Some(&buffer_proxy), 0, 0);
        surface.frame(qh, ());
        surface.commit();
        self.dirty = self.animating();
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_symbol(
    canvas: &mut Canvas<'_>,
    font: &Font,
    ch: char,
    size: f64,
    cx: f64,
    cy: f64,
    ink: Rgba,
    clip: (f64, f64, f64, f64),
) {
    let text = ch.to_string();
    let tw = canvas.text_width(font, &text, size);
    let (metrics, _) = font.rasterize(ch, (size * canvas.s) as f32);
    let baseline = cy + (f64::from(metrics.ymin) + metrics.height as f64 * 0.5) / canvas.s;
    canvas.draw_text(font, &text, size, cx - tw * 0.5, baseline, ink, clip);
}

#[allow(clippy::too_many_arguments)]
fn draw_row_contents(
    canvas: &mut Canvas<'_>,
    regular: &Option<Arc<Font>>,
    bold: &Option<Arc<Font>>,
    symbols: &Option<Arc<Font>>,
    symbols_filled: &Option<Arc<Font>>,
    entry: &Entry,
    row_x: f64,
    cy: f64,
    row_w: f64,
    pal: &Palette,
    selected: bool,
    sub_color: Rgba,
    title_color: Rgba,
    clip: (f64, f64, f64, f64),
    fade: f32,
) {
    let chip = 40.0;
    let chip_x = row_x + 12.0;
    let chip_y = cy - chip * 0.5;
    let mut chip_fill = if selected {
        pal.primary
    } else {
        pal.secondary_container
    };
    chip_fill[3] *= fade;
    let mut chip_ink = on_color_for(chip_fill);
    chip_ink[3] = fade;
    canvas.fill_rounded(chip_x, chip_y, chip, chip, chip * 0.5, chip_fill, clip);

    match &entry.kind {
        EntryKind::Monitor { .. } => {
            let glyph_font = if selected { symbols_filled } else { symbols };
            if let Some(f) = glyph_font {
                draw_symbol(
                    canvas,
                    f,
                    '\u{ef5b}',
                    24.0,
                    chip_x + chip * 0.5,
                    cy,
                    chip_ink,
                    clip,
                );
            }
        }
        EntryKind::Window { .. } => {
            if let (Some(font), Some(initial)) = (regular, entry.chip_initial) {
                let size = 16.0;
                let text = initial.to_string();
                let tw = canvas.text_width(font, &text, size);
                canvas.draw_text(
                    font,
                    &text,
                    size,
                    chip_x + (chip - tw) * 0.5,
                    cy + size * 0.36,
                    chip_ink,
                    clip,
                );
            }
        }
    }

    let text_x = chip_x + chip + 12.0;
    let avail = row_w - (text_x - row_x) - 14.0;
    if let Some(font) = regular {
        let title_font = if selected {
            bold.as_deref().unwrap_or(font)
        } else {
            font
        };
        let title = canvas.ellipsize(title_font, &entry.title, 16.0, avail);
        canvas.draw_text(title_font, &title, 16.0, text_x, cy - 3.0, title_color, clip);
        if !entry.subtitle.is_empty() {
            let sub = canvas.ellipsize(font, &entry.subtitle, 12.0, avail);
            canvas.draw_text(font, &sub, 12.0, text_x, cy + 19.0, sub_color, clip);
        }
    }
}

// ── event loop helpers ─────────────────────────────────────────────────────

fn pump_for(
    queue: &mut wayland_client::EventQueue<App>,
    app: &mut App,
    deadline: Instant,
) {
    while Instant::now() < deadline && app.result.is_none() {
        if app.enumeration_complete() {
            break;
        }
        match queue.prepare_read() {
            Some(guard) => {
                let fd = guard.connection_fd().as_raw_fd();
                let mut pfd = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: pfd points to valid stack storage for the call.
                let rc = unsafe { libc::poll(&mut pfd, 1, 50) };
                if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
                    match guard.read() {
                        Ok(_) | Err(_) => {}
                    }
                }
                // Dropping the guard without reading cancels the read.
            }
            None => {
                if let Err(e) = queue.dispatch_pending(app) {
                    atomical::log_error!("kit-picker: dispatch error {e:?}");
                    break;
                }
                continue;
            }
        }
        if let Err(e) = queue.dispatch_pending(app) {
            atomical::log_error!("kit-picker: dispatch error {e:?}");
            break;
        }
    }
}

// ── main ───────────────────────────────────────────────────────────────────

fn dispatch_timeout(
    queue: &mut wayland_client::EventQueue<App>,
    app: &mut App,
    timeout_ms: i32,
) {
    match queue.prepare_read() {
        Some(guard) => {
            let fd = guard.connection_fd().as_raw_fd();
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: pfd points to valid stack storage for the call.
            let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
            if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
                match guard.read() {
                    Ok(_) | Err(_) => {}
                }
            }
        }
        None => loop {
            match queue.dispatch_pending(app) {
                Ok(_) => break,
                Err(e) => {
                    atomical::log_error!("kit-picker: dispatch error {e:?}");
                    break;
                }
            }
        },
    }
    if let Err(e) = queue.dispatch_pending(app) {
        atomical::log_error!("kit-picker: dispatch error {e:?}");
    }
}

fn main() {
    let palette = load_palette();
    let fonts = Fonts::load();
    atomical::log_diag!(
        "kit-picker: surface={:?} primary={:?}",
        palette.surface, palette.primary
    );

    let conn = match Connection::connect_to_env() {
        Ok(conn) => conn,
        Err(e) => {
            atomical::log_error!("kit-picker: cannot connect to Wayland ({e:?})");
            std::process::exit(1);
        }
    };
    let mut queue = conn.new_event_queue::<App>();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());

    let mut app = App::new(palette, fonts);
    if let Err(e) = queue.roundtrip(&mut app) {
        atomical::log_error!("kit-picker: registry roundtrip failed: {e:?}");
        std::process::exit(1);
    }

    // xdg-output names as a fallback for wl_output v4 names.
    if let Some(mgr) = app.xdg_output_mgr.clone() {
        let proxies: Vec<wl_output::WlOutput> = app.outputs.iter().map(|o| o.proxy.clone()).collect();
        for (idx, output) in proxies.iter().enumerate() {
            let xdg = mgr.get_xdg_output(output, &qh, ());
            app.xdg_outputs.push((xdg.id(), idx));
        }
    }
    if let Err(e) = queue.roundtrip(&mut app) {
        atomical::log_warn_i!("kit-picker: second roundtrip failed: {e:?}");
    }
    app.rebuild_entries();

    // Wait briefly for output/toplevel `done` batches to land.
    let deadline = Instant::now() + Duration::from_millis(1500);
    pump_for(&mut queue, &mut app, deadline);
    app.rebuild_entries();

    // Initial integer scale from the first output.
    if let Some(first) = app.outputs.first() {
        app.scale_mode = ScaleMode::Integer(first.scale.max(1));
    }

    for output in &app.outputs {
        atomical::log_diag!(
            "kit-picker: output name={:?} xdg_name={:?} desc={:?} {}x{} scale={}",
            output.name,
            output.xdg_name,
            output.description,
            output.mode_w,
            output.mode_h,
            output.scale
        );
    }
    for top in &app.tops {
        atomical::log_diag!(
            "kit-picker: window id={:?} app_id={:?} title={:?} closed={}",
            top.identifier, top.app_id, top.title, top.closed
        );
    }

    app.desired_w = LOGICAL_W;
    app.desired_h = desired_height(&app.entries);
    app.logical_w = app.desired_w;
    app.logical_h = app.desired_h;

    let (Some(compositor), Some(wm_base)) = (app.compositor.clone(), app.wm_base.clone()) else {
        atomical::log_error!("kit-picker: missing wl_compositor or xdg_wm_base");
        std::process::exit(1);
    };
    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_title(TITLE.to_owned());
    toplevel.set_app_id(APP_ID.to_owned());
    toplevel.set_min_size(app.desired_w, 480);
    toplevel.set_max_size(app.desired_w, app.desired_h.max(560));

    if let Some(viewporter) = &app.viewporter {
        app.viewport = Some(viewporter.get_viewport(&surface, &qh, ()));
    }
    if let Some(mgr) = &app.fractional_mgr {
        app.fractional = Some(mgr.get_fractional_scale(&surface, &qh, ()));
    }
    app.surface = Some(surface.clone());
    app.xdg_surface = Some(xdg_surface);
    app.toplevel = Some(toplevel);
    surface.commit();

    // Frame loop: block on events when idle; while an animation
    // runs, wake on a short timer so springs/eases advance at 120Hz.
    while app.result.is_none() {
        if app.dirty && app.configured {
            app.draw(&qh);
        }
        if app.animating() {
            dispatch_timeout(&mut queue, &mut app, 8);
        } else {
            match queue.blocking_dispatch(&mut app) {
                Ok(_) => {}
                Err(e) => {
                    atomical::log_error!("kit-picker: dispatch error {e:?}");
                    break;
                }
            }
        }
        if app.result.is_none() && app.dirty && app.configured {
            app.draw(&qh);
        }
    }

    if let Some(Some(line)) = &app.result {
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{line}");
        let _ = stdout.flush();
    }
    std::process::exit(0);
}
