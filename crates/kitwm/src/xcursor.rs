//! XCursor theme loading for compositor-drawn cursors.
//!
//! Only the compositor's fallback cursor comes from here. A client that
//! publishes a cursor surface (GTK, Qt, games) keeps its own image; Kit draws
//! that surface unchanged.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One decoded cursor image. `pixels` are little-endian ARGB bytes, which map
/// to Smithay's `Fourcc::Argb8888` without conversion.
#[derive(Clone, Debug)]
pub struct Image {
    /// Pixel width.
    pub width: i32,
    /// Pixel height.
    pub height: i32,
    /// Hotspot x from the top-left.
    pub xhot: i32,
    /// Hotspot y from the top-left.
    pub yhot: i32,
    /// Nominal size declared by the theme.
    pub nominal: u32,
    /// ARGB pixels, top-down.
    pub pixels: Vec<u8>,
}

/// A resolved XCursor theme.
#[derive(Clone, Debug)]
pub struct Theme {
    directory: PathBuf,
    inherits: Vec<String>,
    cache: HashMap<(String, u32), Option<Image>>,
}

impl Theme {
    /// Resolves a theme by name, following `Inherits` and falling back to the
    /// `default` theme.
    #[must_use]
    pub fn load(name: &str) -> Option<Self> {
        let directory = find_theme(name)?;
        let inherits = read_inherits(&directory);
        Some(Self {
            directory,
            inherits,
            cache: HashMap::new(),
        })
    }

    /// Loads a cursor by its XCursor name, choosing the image closest to
    /// `size`. Falls back through inherited themes and `default`.
    pub fn cursor(&mut self, name: &str, size: u32) -> Option<Image> {
        let key = (name.to_ascii_lowercase(), size);
        if let Some(cached) = self.cache.get(&key) {
            return cached.clone();
        }
        let mut image = read_cursor(&self.directory, name, size);
        if image.is_none() {
            for inherited in &self.inherits {
                if let Some(directory) = find_theme(inherited) {
                    image = read_cursor(&directory, name, size);
                    if image.is_some() {
                        break;
                    }
                }
            }
        }
        if image.is_none() && name != "default" {
            image = self.cursor_fallback(size);
        }
        self.cache.insert(key, image.clone());
        image
    }

    fn cursor_fallback(&mut self, size: u32) -> Option<Image> {
        for inherited in &self.inherits {
            if let Some(directory) = find_theme(inherited) {
                if let Some(image) = read_cursor(&directory, "default", size) {
                    return Some(image);
                }
            }
        }
        let directory = find_theme("default")?;
        read_cursor(&directory, "default", size)
    }
}

fn search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(path) = std::env::var_os("XCURSOR_PATH") {
        roots.extend(std::env::split_paths(&path));
    }
    if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
        roots.push(PathBuf::from(data).join("icons"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        roots.push(home.join(".icons"));
        roots.push(home.join(".local/share/icons"));
    }
    roots.push(PathBuf::from("/usr/local/share/icons"));
    roots.push(PathBuf::from("/usr/share/icons"));
    roots.push(PathBuf::from("/usr/share/pixmaps"));
    let bundled = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/cursors"));
    if bundled.is_dir() {
        roots.push(bundled);
    }
    roots
}

fn find_theme(name: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let direct = PathBuf::from(name);
    if direct.join("cursors").is_dir() {
        return Some(direct);
    }
    for root in search_roots() {
        let candidate = root.join(name);
        if candidate.join("cursors").is_dir() {
            return Some(candidate);
        }
    }
    None
}

fn read_inherits(directory: &Path) -> Vec<String> {
    let Ok(contents) = std::fs::read_to_string(directory.join("index.theme")) else {
        return Vec::new();
    };
    for line in contents.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("Inherits") {
            return value
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty() && *name != "hicolor")
                .map(str::to_owned)
                .collect();
        }
    }
    Vec::new()
}

fn read_cursor(directory: &Path, name: &str, size: u32) -> Option<Image> {
    let path = directory.join("cursors").join(name);
    let data = std::fs::read(path).ok()?;
    parse(&data, size)
}

/// Parses an XCursor file and returns the image nearest to `size`.
#[must_use]
pub fn parse(data: &[u8], size: u32) -> Option<Image> {
    if data.len() < 16 || &data[..4] != b"Xcur" {
        return None;
    }
    let header = read_u32(data, 4)? as usize;
    let count = read_u32(data, 12)? as usize;
    if count > 4096 || header > data.len() {
        return None;
    }
    let mut best: Option<(u32, Image)> = None;
    for index in 0..count {
        let toc = header.checked_add(index.checked_mul(12)?)?;
        let kind = read_u32(data, toc)?;
        let subtype = read_u32(data, toc + 4)?;
        let position = read_u32(data, toc + 8)? as usize;
        // 0xfffd0002 is a still image. Animated cursors are intentionally
        // ignored; a static cursor is better than a flickering one.
        if kind != 0xfffd_0002 {
            continue;
        }
        let Some(width) = read_u32(data, position + 16) else {
            continue;
        };
        let Some(height) = read_u32(data, position + 20) else {
            continue;
        };
        let (Some(xhot), Some(yhot)) =
            (read_u32(data, position + 24), read_u32(data, position + 28))
        else {
            continue;
        };
        let Some(pixels_start) = position.checked_add(36) else {
            continue;
        };
        let pixel_count = (width as usize).checked_mul(height as usize)?;
        let bytes = pixel_count.checked_mul(4)?;
        let pixels_end = pixels_start.checked_add(bytes)?;
        if pixels_end > data.len() || width == 0 || height == 0 || width > 1024 || height > 1024 {
            continue;
        }
        let image = Image {
            width: width as i32,
            height: height as i32,
            xhot: xhot as i32,
            yhot: yhot as i32,
            nominal: subtype,
            pixels: data[pixels_start..pixels_end].to_vec(),
        };
        let distance = subtype.abs_diff(size);
        if best
            .as_ref()
            .is_none_or(|(best_distance, _)| distance < *best_distance)
        {
            best = Some((distance, image));
        }
    }
    best.map(|(_, image)| image)
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

/// Maps a Smithay/Winit cursor icon to the conventional XCursor name.
#[must_use]
pub fn icon_name(icon: smithay::input::pointer::CursorIcon) -> &'static str {
    use smithay::input::pointer::CursorIcon as Icon;
    match icon {
        Icon::Default => "default",
        Icon::ContextMenu => "context-menu",
        Icon::Help => "help",
        Icon::Pointer => "pointer",
        Icon::Progress => "progress",
        Icon::Wait => "wait",
        Icon::Cell => "cell",
        Icon::Crosshair => "crosshair",
        Icon::Text => "text",
        Icon::VerticalText => "vertical-text",
        Icon::Alias => "alias",
        Icon::Copy => "copy",
        Icon::Move => "move",
        Icon::NoDrop => "no-drop",
        Icon::NotAllowed => "not-allowed",
        Icon::Grab => "grab",
        Icon::Grabbing => "grabbing",
        Icon::EResize => "e-resize",
        Icon::NResize => "n-resize",
        Icon::NeResize => "ne-resize",
        Icon::NwResize => "nw-resize",
        Icon::SResize => "s-resize",
        Icon::SeResize => "se-resize",
        Icon::SwResize => "sw-resize",
        Icon::WResize => "w-resize",
        Icon::EwResize => "ew-resize",
        Icon::NsResize => "ns-resize",
        Icon::NeswResize => "nesw-resize",
        Icon::NwseResize => "nwse-resize",
        Icon::ColResize => "col-resize",
        Icon::RowResize => "row-resize",
        Icon::AllScroll => "all-scroll",
        Icon::ZoomIn => "zoom-in",
        Icon::ZoomOut => "zoom-out",
        _ => "default",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_cursor(size: u32, nominal: u32) -> Vec<u8> {
        let width = size;
        let height = size;
        let mut data = Vec::new();
        data.extend_from_slice(b"Xcur");
        data.extend_from_slice(&16u32.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&0xfffd_0002u32.to_le_bytes());
        data.extend_from_slice(&nominal.to_le_bytes());
        data.extend_from_slice(&28u32.to_le_bytes());
        // Chunk header.
        data.extend_from_slice(&36u32.to_le_bytes());
        data.extend_from_slice(&0xfffd_0002u32.to_le_bytes());
        data.extend_from_slice(&nominal.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&width.to_le_bytes());
        data.extend_from_slice(&height.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&2u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend(std::iter::repeat_n(0xffu8, (width * height * 4) as usize));
        data
    }

    #[test]
    fn parses_a_cursor_and_hotspot() {
        let image = parse(&tiny_cursor(2, 24), 24).expect("valid cursor");
        assert_eq!(image.width, 2);
        assert_eq!(image.height, 2);
        assert_eq!(image.xhot, 1);
        assert_eq!(image.yhot, 2);
        assert_eq!(image.nominal, 24);
        assert_eq!(image.pixels.len(), 16);
    }

    #[test]
    fn picks_the_nearest_nominal_size() {
        let image = parse(&tiny_cursor(4, 48), 24).expect("valid cursor");
        assert_eq!(image.nominal, 48);
    }

    #[test]
    fn rejects_corrupt_files() {
        assert!(parse(b"not a cursor", 24).is_none());
        assert!(parse(&[], 24).is_none());
    }

    #[test]
    fn icon_names_are_standard() {
        use smithay::input::pointer::CursorIcon;
        assert_eq!(icon_name(CursorIcon::Default), "default");
        assert_eq!(icon_name(CursorIcon::Text), "text");
        assert_eq!(icon_name(CursorIcon::WResize), "w-resize");
        assert_eq!(icon_name(CursorIcon::SeResize), "se-resize");
    }
}
