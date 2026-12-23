//! Titlebar app-icon resolution.
//!
//! Ported from the mango fork's proven resolver, generalized: the
//! preferred icon theme list is configuration (`appearance.
//! icon_theme_priority`, then the GTK icon theme from
//! settings.ini, then hicolor), never hardcoded theme names.
//!
//! Resolution order mirrors the fork: desktop-file lookup by app
//! id (then by `StartupWMClass`), icon name from the desktop
//! entry, theme search across the standard icon roots (preferred
//! themes incl. their prefix variants first, hicolor last), then
//! pixmaps. Images decode via the `image` crate (PNG/JPEG) or
//! `rsvg-convert` subprocess (SVG), downscaled to at most 256px.

use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Decoded premultiply-on-draw icon pixels (straight RGBA8).
#[derive(Debug)]
pub struct DecodedIcon {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

const ICON_SIZES: [&str; 12] = [
    "1024x1024", "512x512", "256x256", "128x128", "96x96", "64x64", "48x48", "32x32",
    "24x24", "22x22", "16x16", "scalable",
];

fn try_icon_file(base: &Path, name: &str) -> Option<PathBuf> {
    for ext in [".png", ".svg", ".xpm"] {
        let candidate = base.join(format!("{name}{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let bare = base.join(name);
    bare.is_file().then_some(bare)
}

fn search_theme_dir(theme_dir: &Path, name: &str) -> Option<PathBuf> {
    for size in ICON_SIZES {
        if let Some(hit) = try_icon_file(&theme_dir.join(size).join("apps"), name) {
            return Some(hit);
        }
        if let Some(hit) = try_icon_file(&theme_dir.join("apps").join(size), name) {
            return Some(hit);
        }
    }
    if let Some(hit) = try_icon_file(&theme_dir.join("apps"), name) {
        return Some(hit);
    }
    try_icon_file(theme_dir, name)
}

#[allow(dead_code)] // Retained for icon-theme lookup roots not used by the active resolver.
fn search_icon_root(root: &Path, name: &str, preferred: &[String]) -> Option<PathBuf> {
    if let Some(hit) = try_icon_file(root, name) {
        return Some(hit);
    }
    // Preferred themes in order: exact dir, then prefix variants
    // (sorted, so the bare name precedes suffixed variants).
    let mut entries: Vec<String> = Vec::new();
    if let Ok(read) = std::fs::read_dir(root) {
        for entry in read.flatten() {
            if entry.path().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    entries.push(name.to_string());
                }
            }
        }
    }
    entries.sort();
    for pref in preferred {
        if let Some(hit) = search_theme_dir(&root.join(pref), name) {
            return Some(hit);
        }
        for entry in &entries {
            if entry != pref && entry.starts_with(pref.as_str()) {
                if let Some(hit) = search_theme_dir(&root.join(entry), name) {
                    return Some(hit);
                }
            }
        }
    }
    // No configured/GTK theme hit in this root: try the themes the user
    // actually has here before falling back to hicolor. Local roots are
    // searched before system roots, so a user-installed theme wins over
    // the system hicolor copy without needing to be named in config.
    for entry in &entries {
        if entry != "hicolor" && !preferred.iter().any(|p| entry.starts_with(p.as_str())) {
            if let Some(hit) = search_theme_dir(&root.join(entry), name) {
                return Some(hit);
            }
        }
    }
    search_theme_dir(&root.join("hicolor"), name)
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(home));
    } else {
        dirs.push(home_dir().join(".local/share"));
    }
    let system = std::env::var("XDG_DATA_DIRS")
        .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
    for part in system.split(':') {
        if !part.is_empty() {
            dirs.push(PathBuf::from(part));
        }
    }
    dirs
}

/// `IconTheme` from kdeglobals, if any.
fn kde_icon_theme() -> Option<String> {
    let path = home_dir().join(".config/kdeglobals");
    let content = std::fs::read_to_string(path).ok()?;
    for line in content.lines() {
        let (key, value) = line.split_once('=')?;
        if key.trim() == "Theme" {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// `gtk-icon-theme-name` from the GTK settings.ini files, if any.
fn gtk_icon_theme() -> Option<String> {
    for base in [home_dir().join(".config/gtk-4.0/settings.ini"), home_dir().join(".config/gtk-3.0/settings.ini")] {
        let Ok(content) = std::fs::read_to_string(&base) else {
            continue;
        };
        for line in content.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if key.trim() == "gtk-icon-theme-name" {
                let value = value.trim().trim_matches('"');
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

/// Parses `[Desktop Entry]` keys of one desktop file.
fn parse_desktop_file(path: &Path) -> Option<(Option<String>, Option<String>)> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut icon = None;
    let mut wm_class = None;
    let mut in_entry = false;
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            match key.trim() {
                "Icon" if icon.is_none() => icon = Some(value.trim().to_string()),
                "StartupWMClass" if wm_class.is_none() => {
                    wm_class = Some(value.trim().to_string())
                }
                _ => {}
            }
        }
    }
    (icon.is_some() || wm_class.is_some()).then_some((icon, wm_class))
}

/// Desktop-entry display name for an app id (letter fallback icons).
pub fn desktop_display_name(app_id: &str) -> Option<String> {
    if app_id.is_empty() {
        return None;
    }
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Option<String>>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(app_id) {
        return hit.clone();
    }
    let parse_name = |path: &Path| -> Option<String> {
        let content = std::fs::read_to_string(path).ok()?;
        let mut in_entry = false;
        for line in content.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                in_entry = line == "[Desktop Entry]";
                continue;
            }
            if in_entry
                && let Some((key, value)) = line.split_once('=')
                && key.trim() == "Name"
            {
                let name = value.trim();
                return (!name.is_empty()).then(|| name.to_string());
            }
        }
        None
    };
    let mut found = None;
    let app_dirs: Vec<PathBuf> = data_dirs()
        .iter()
        .map(|d| d.join("applications"))
        .collect();
    'outer: for dir in &app_dirs {
        for candidate in [app_id.to_string(), format!("{app_id}.desktop")] {
            let path = dir.join(&candidate);
            if path.is_file()
                && let Some(name) = parse_name(&path)
            {
                found = Some(name);
                break 'outer;
            }
        }
    }
    if found.is_none() {
        'scan: for dir in &app_dirs {
            let Ok(read) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
            paths.sort();
            for path in paths {
                if path.extension().is_some_and(|e| e == "desktop")
                    && let Some((_, Some(wm))) = parse_desktop_file(&path)
                    && wm.eq_ignore_ascii_case(app_id)
                    && let Some(name) = parse_name(&path)
                {
                    found = Some(name);
                    break 'scan;
                }
            }
        }
    }
    cache
        .lock()
        .unwrap()
        .insert(app_id.to_string(), found.clone());
    found
}

/// Resolves the icon name/path for an app id via desktop files.
fn desktop_icon_name(app_id: &str) -> Option<String> {
    if app_id.is_empty() {
        return None;
    }
    let app_dirs: Vec<PathBuf> = data_dirs()
        .iter()
        .map(|d| d.join("applications"))
        .collect();
    // Direct id lookup (exact, then with .desktop suffix).
    for dir in &app_dirs {
        for candidate in [app_id.to_string(), format!("{app_id}.desktop")] {
            let path = dir.join(&candidate);
            if path.is_file() {
                if let Some((icon, _)) = parse_desktop_file(&path) {
                    if icon.is_some() {
                        return icon;
                    }
                }
            }
        }
    }
    // StartupWMClass scan (X11 classes often differ from desktop ids).
    for dir in &app_dirs {
        let Ok(read) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if path.extension().is_some_and(|e| e == "desktop") {
                if let Some((icon, Some(wm))) = parse_desktop_file(&path) {
                    if wm.eq_ignore_ascii_case(app_id) {
                        if icon.is_some() {
                            return icon;
                        }
                    }
                }
            }
        }
    }
    None
}

fn parse_theme_inherits(content: &str) -> Vec<String> {
    let mut in_icon_theme = false;
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_icon_theme = line == "[Icon Theme]";
            continue;
        }
        if !in_icon_theme {
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && key.trim() == "Inherits"
        {
            return value
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .collect();
        }
    }
    Vec::new()
}

fn theme_inherits(theme: &str, roots: &[PathBuf]) -> Vec<String> {
    for root in roots {
        let path = root.join(theme).join("index.theme");
        if let Ok(content) = std::fs::read_to_string(path) {
            return parse_theme_inherits(&content);
        }
    }
    Vec::new()
}

fn icon_path_for_name(name: &str, preferred: &[String]) -> Option<PathBuf> {
    let name_path = Path::new(name);
    if name_path.is_absolute() {
        return name_path.is_file().then(|| name_path.to_path_buf());
    }
    let home = home_dir();
    let roots = [
        home.join(".local/share/icons"),
        home.join(".icons"),
        PathBuf::from("/usr/share/icons"),
        PathBuf::from("/usr/local/share/icons"),
    ];
    // Resolve preferred themes (then their Inherits chain, e.g. a theme
    // inheriting hicolor) before hicolor itself, across every root so a
    // system-installed preferred theme beats a local hicolor copy. Other
    // unrelated installed themes are only consulted after hicolor: the
    // old alphabetical scan picked e.g. Pixie's SVG over the real
    // hicolor icon named by a .desktop file.
    let mut themes: Vec<String> = Vec::new();
    fn visit_theme(
        theme: &str,
        roots: &[PathBuf],
        themes: &mut Vec<String>,
    ) {
        if theme.is_empty() || themes.iter().any(|seen| seen == theme) {
            return;
        }
        themes.push(theme.to_string());
        for inherited in theme_inherits(theme, roots) {
            visit_theme(&inherited, roots, themes);
        }
    }
    // Depth-first per preferred theme: a theme's own Inherits chain (the
    // active GTK/KDE theme inheriting hicolor) wins before the next
    // fallback theme such as stale KDE config or unrelated installed ones.
    for preferred_theme in preferred {
        visit_theme(preferred_theme, &roots, &mut themes);
    }
    if !themes.iter().any(|theme| theme == "hicolor") {
        themes.push("hicolor".to_string());
    }
    for theme in &themes {
        for root in &roots {
            if let Some(hit) = search_theme_dir(&root.join(theme), name) {
                return Some(hit);
            }
        }
    }
    // Unrelated installed themes are a last resort after hicolor.
    let mut extra: Vec<String> = Vec::new();
    for root in &roots {
        let Ok(read) = std::fs::read_dir(root) else {
            continue;
        };
        let mut entries: Vec<String> = read
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
            .collect();
        entries.sort();
        for entry in entries {
            if entry != "hicolor"
                && !themes.contains(&entry)
                && !extra.contains(&entry)
            {
                extra.push(entry);
            }
        }
    }
    for theme in &extra {
        for root in &roots {
            if let Some(hit) = search_theme_dir(&root.join(theme), name) {
                return Some(hit);
            }
        }
    }
    for root in &roots {
        if let Some(hit) = try_icon_file(root, name) {
            return Some(hit);
        }
    }
    let pixmaps = [
        home.join(".local/share/pixmaps"),
        PathBuf::from("/usr/share/pixmaps"),
        PathBuf::from("/usr/local/share/pixmaps"),
    ];
    for root in &pixmaps {
        if let Some(hit) = try_icon_file(root, name) {
            return Some(hit);
        }
    }
    None
}

/// Loads and downscales an icon file to at most 256px. PNG/JPEG via
/// the `image` crate; SVG via `rsvg-convert` subprocess (cached by
/// callers, so this runs once per app id).
pub fn load_icon_file(path: &Path) -> Option<DecodedIcon> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let image = if ext == "svg" {
        let output = std::process::Command::new("rsvg-convert")
            .arg("-w")
            .arg("256")
            .arg("-h")
            .arg("256")
            .arg(path)
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        image::load_from_memory(&output.stdout).ok()?
    } else if ext == "xpm" {
        // XPM support intentionally omitted: pixmap-era themes are
        // vanishingly rare and PNG/SVG cover the same search paths.
        return None;
    } else {
        image::open(path).ok()?
    };
    let image = if image.width() > 256 || image.height() > 256 {
        image.resize(256, 256, image::imageops::FilterType::Triangle)
    } else {
        image
    };
    let rgba = image.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    Some(DecodedIcon {
        w,
        h,
        rgba: rgba.into_raw(),
    })
}

/// Filters an icon down so its longest edge fits `max_edge`
/// (Lanczos3, aspect preserved, premultiplied alpha). Returns
/// `None` for degenerate or already-small input, leaving the
/// caller the original.
pub fn downscale_for_slot(
    icon: &DecodedIcon,
    max_edge: u32,
) -> Option<std::sync::Arc<DecodedIcon>> {
    if icon.w == 0 || icon.h == 0 || max_edge == 0 {
        return None;
    }
    let scale = f64::from(max_edge) / f64::from(icon.w.max(icon.h));
    if scale >= 1.0 {
        return None;
    }
    let new_w = ((f64::from(icon.w) * scale).round() as u32).max(1);
    let new_h = ((f64::from(icon.h) * scale).round() as u32).max(1);
    // Filter with premultiplied alpha: resizing straight RGBA lets
    // the colour of transparent border pixels bleed into antialiased
    // icon edges (the pale fringe around dark rounded tiles).
    let mut image = image::RgbaImage::from_raw(icon.w, icon.h, icon.rgba.clone())?;
    for pixel in image.pixels_mut() {
        let alpha = u32::from(pixel[3]);
        for c in 0..3 {
            pixel[c] = ((u32::from(pixel[c]) * alpha + 127) / 255) as u8;
        }
    }
    let resized =
        image::imageops::resize(&image, new_w, new_h, image::imageops::FilterType::Lanczos3);
    let mut rgba = resized.into_raw();
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        if alpha == 0 {
            pixel[..3].fill(0);
        } else if alpha < 255 {
            for c in 0..3 {
                pixel[c] = ((u32::from(pixel[c]) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    Some(std::sync::Arc::new(DecodedIcon {
        w: new_w,
        h: new_h,
        rgba,
    }))
}

/// Decodes an icon by name/path through the theme roots.
pub fn resolve_name(name: &str, preferred: &[String]) -> Option<Arc<DecodedIcon>> {
    let mut prefs: Vec<String> = preferred.to_vec();
    if let Some(gtk_theme) = gtk_icon_theme() {
        if !prefs.iter().any(|p| p == &gtk_theme) {
            prefs.push(gtk_theme);
        }
    }
    if let Some(kde_theme) = kde_icon_theme() {
        if !prefs.iter().any(|p| p == &kde_theme) {
            prefs.push(kde_theme);
        }
    }
    let path = icon_path_for_name(name, &prefs)?;
    load_icon_file(&path).map(Arc::new)
}

/// Full resolution: app id -> decoded icon (cached by callers).
pub fn resolve(app_id: &str, preferred: &[String]) -> Option<Arc<DecodedIcon>> {
    let icon_name = desktop_icon_name(app_id)?;
    resolve_name(&icon_name, preferred)
}
