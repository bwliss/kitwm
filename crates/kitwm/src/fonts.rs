//! Fonts shipped with the compositor.
//!
//! The built-in Material 3 Expressive surfaces must not depend on whatever
//! fonts happen to be installed. These static instances are generated from the
//! SIL Open Font License variable fonts by `scripts/build-fonts.py` and
//! embedded in the binary. Window titles still fall back to the system font
//! database when a user selects another family.

/// The embedded families and their static weights.
const GOOGLE_SANS_FLEX_REGULAR: &[u8] =
    include_bytes!("../assets/fonts/GoogleSansFlex-Regular.ttf");
const GOOGLE_SANS_FLEX_MEDIUM: &[u8] = include_bytes!("../assets/fonts/GoogleSansFlex-Medium.ttf");
const GOOGLE_SANS_FLEX_BOLD: &[u8] = include_bytes!("../assets/fonts/GoogleSansFlex-Bold.ttf");
const GOOGLE_SANS_FLEX_HEAVY: &[u8] = include_bytes!("../assets/fonts/GoogleSansFlex-Heavy.ttf");

const ROBOTO_FLEX_REGULAR: &[u8] = include_bytes!("../assets/fonts/RobotoFlex-Regular.ttf");
const ROBOTO_FLEX_MEDIUM: &[u8] = include_bytes!("../assets/fonts/RobotoFlex-Medium.ttf");
const ROBOTO_FLEX_BOLD: &[u8] = include_bytes!("../assets/fonts/RobotoFlex-Bold.ttf");

const JAKARTA_REGULAR: &[u8] = include_bytes!("../assets/fonts/PlusJakartaSans-Regular.ttf");
const JAKARTA_MEDIUM: &[u8] = include_bytes!("../assets/fonts/PlusJakartaSans-Medium.ttf");
const JAKARTA_BOLD: &[u8] = include_bytes!("../assets/fonts/PlusJakartaSans-Bold.ttf");
const JAKARTA_EXTRA_BOLD: &[u8] = include_bytes!("../assets/fonts/PlusJakartaSans-ExtraBold.ttf");

const CODE_REGULAR: &[u8] = include_bytes!("../assets/fonts/GoogleSansCode-Regular.ttf");
const CODE_MEDIUM: &[u8] = include_bytes!("../assets/fonts/GoogleSansCode-Medium.ttf");
const CODE_BOLD: &[u8] = include_bytes!("../assets/fonts/GoogleSansCode-Bold.ttf");

const SYMBOLS_OUTLINED: &[u8] =
    include_bytes!("../assets/fonts/MaterialSymbolsRounded-Outlined.ttf");
const SYMBOLS_FILLED: &[u8] = include_bytes!("../assets/fonts/MaterialSymbolsRounded-Filled.ttf");

/// Returns the embedded face for a family and CSS-style weight.
///
/// `None` means the family is not bundled and the caller should use the system
/// font database. Family aliases make the defaults and old configs agree.
#[must_use]
pub fn face(family: &str, weight: u16) -> Option<&'static [u8]> {
    let family = family.trim().to_ascii_lowercase();
    let heavy =
        |light: &'static [u8], medium: &'static [u8], bold: &'static [u8], heavy: &'static [u8]| {
            if weight >= 800 {
                heavy
            } else if weight >= 650 {
                bold
            } else if weight >= 450 {
                medium
            } else {
                light
            }
        };
    match family.as_str() {
        "google sans flex" | "google sans" => Some(heavy(
            GOOGLE_SANS_FLEX_REGULAR,
            GOOGLE_SANS_FLEX_MEDIUM,
            GOOGLE_SANS_FLEX_BOLD,
            GOOGLE_SANS_FLEX_HEAVY,
        )),
        "roboto flex" | "roboto" => Some(if weight >= 650 {
            ROBOTO_FLEX_BOLD
        } else if weight >= 450 {
            ROBOTO_FLEX_MEDIUM
        } else {
            ROBOTO_FLEX_REGULAR
        }),
        "plus jakarta sans" | "jakarta sans" | "euclid circular a" | "euclid circular" => {
            Some(if weight >= 750 {
                JAKARTA_EXTRA_BOLD
            } else if weight >= 650 {
                JAKARTA_BOLD
            } else if weight >= 450 {
                JAKARTA_MEDIUM
            } else {
                JAKARTA_REGULAR
            })
        }
        "material symbols rounded outlined" => Some(SYMBOLS_OUTLINED),
        "material symbols rounded filled" => Some(SYMBOLS_FILLED),
        "material symbols rounded" => Some(SYMBOLS_OUTLINED),
        "google sans code" | "roboto mono" => Some(if weight >= 650 {
            CODE_BOLD
        } else if weight >= 450 {
            CODE_MEDIUM
        } else {
            CODE_REGULAR
        }),
        _ => None,
    }
}

/// The preferred families in fallback order.
#[allow(dead_code)] // Public fallback list; currently only read by font tests.
pub const UI_FAMILIES: &[&str] = &[
    "Google Sans Flex",
    "Plus Jakarta Sans",
    "Roboto Flex",
    "Google Sans Code",
    "Material Symbols Rounded",
];

#[cfg(test)]
mod tests {
    use super::*;
    use fontdue::Font;

    #[test]
    fn every_bundled_family_loads_at_regular_and_bold() {
        for family in UI_FAMILIES {
            for weight in [400, 700] {
                let bytes = face(family, weight).expect("bundled family");
                assert!(
                    Font::from_bytes(bytes, fontdue::FontSettings::default()).is_ok(),
                    "{family} {weight}"
                );
            }
        }
    }

    #[test]
    fn weight_selection_is_ordered() {
        assert_eq!(
            face("Google Sans Flex", 400),
            Some(GOOGLE_SANS_FLEX_REGULAR)
        );
        assert_eq!(face("Google Sans Flex", 500), Some(GOOGLE_SANS_FLEX_MEDIUM));
        assert_eq!(face("Google Sans Flex", 700), Some(GOOGLE_SANS_FLEX_BOLD));
        assert_eq!(face("Google Sans Flex", 850), Some(GOOGLE_SANS_FLEX_HEAVY));
        assert_eq!(face("Plus Jakarta Sans", 800), Some(JAKARTA_EXTRA_BOLD));
        assert!(face("Definitely Not Installed", 400).is_none());
    }

    #[test]
    fn material_symbol_glyphs_exist() {
        for family in [
            "Material Symbols Rounded Outlined",
            "Material Symbols Rounded Filled",
        ] {
            let bytes = face(family, 500).expect("symbol family");
            let font = Font::from_bytes(bytes, fontdue::FontSettings::default()).unwrap();
            for codepoint in [0xe000, 0xe5cd, 0xe15b, 0xe5d0, 0xe88d, 0xe898] {
                assert!(
                    font.lookup_glyph_index(char::from_u32(codepoint).unwrap()) != 0,
                    "{family} missing U+{codepoint:04X}"
                );
            }
        }
    }

    #[test]
    fn material_symbols_are_available_in_both_styles() {
        for family in [
            "Material Symbols Rounded Outlined",
            "Material Symbols Rounded Filled",
        ] {
            let bytes = face(family, 500).expect("symbol family");
            assert!(Font::from_bytes(bytes, fontdue::FontSettings::default()).is_ok());
        }
    }

    #[allow(dead_code)] // Retained assertion helper; it is not a registered test yet.
    fn euclid_alias_uses_jakarta() {
        assert_eq!(face("Euclid Circular A", 400), Some(JAKARTA_REGULAR));
    }
}
