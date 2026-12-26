//! Fonts shipped with the compositor.

use glint::icons::IconVariant;
use glint::typography::{DOCUMENT_FONT, MONOSPACE_FONT};

const SYMBOLS_OUTLINED: &[u8] =
    include_bytes!("../assets/fonts/MaterialSymbolsRounded-Outlined.ttf");
const SYMBOLS_FILLED: &[u8] =
    include_bytes!("../assets/fonts/MaterialSymbolsRounded-Filled.ttf");

#[must_use]
pub fn face(family: &str, weight: u16) -> Option<&'static [u8]> {
    match family.trim().to_ascii_lowercase().as_str() {
        "allo variable" | "google sans flex" | "google sans" => Some(match weight {
            800.. => include_bytes!("../assets/fonts/AlloVariable-850.ttf"),
            650.. => include_bytes!("../assets/fonts/AlloVariable-700.ttf"),
            450.. => include_bytes!("../assets/fonts/AlloVariable-500.ttf"),
            _ => include_bytes!("../assets/fonts/AlloVariable-400.ttf"),
        }),
        "figtree" => Some(DOCUMENT_FONT),
        "google sans code" => Some(MONOSPACE_FONT),
        "material symbols rounded" | "material symbols rounded outlined" => Some(SYMBOLS_OUTLINED),
        "material symbols rounded filled" => Some(SYMBOLS_FILLED),
        "material symbols outlined" => Some(IconVariant::Outlined.font_bytes()),
        "material symbols sharp" => Some(IconVariant::Sharp.font_bytes()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fonts_load_in_kit() {
        use glint::typography::{BRAND_FAMILY, DOCUMENT_FAMILY, MONO_FAMILY};

        for family in [BRAND_FAMILY, DOCUMENT_FAMILY, MONO_FAMILY,
            "Material Symbols Rounded Outlined", "Material Symbols Rounded Filled"] {
            let bytes = face(family, 400).expect("bundled family");
            let font = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).unwrap();
            let glyph = if family.starts_with("Material Symbols") { '\u{e5cd}' } else { 'A' };
            assert_ne!(font.lookup_glyph_index(glyph), 0, "{family}");
        }
    }
}
