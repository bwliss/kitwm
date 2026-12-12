//! Config-driven keyboard bindings.
//!
//! The Python configuration sends modifier names, an XKB keysym name, a
//! dispatcher and its arguments. This module compiles them into a lookup keyed
//! by modifier state and keysym.

use smithay::input::keyboard::{Keysym, ModifiersState, xkb};

use crate::settings::BindingConfig;

/// One parsed key binding.
#[derive(Clone, Debug)]
pub struct Binding {
    /// Modifier state required by the binding.
    pub modifiers: Modifiers,
    /// Key symbol.
    pub key: Keysym,
    /// Dispatcher name.
    pub action: String,
    /// Dispatcher arguments.
    pub args: Vec<String>,
    /// Key mode this binding belongs to (`None`/`common` always match).
    pub mode: Option<String>,
}

/// Modifier booleans matching Smithay's state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// Super/Logo.
    pub logo: bool,
    /// Alt.
    pub alt: bool,
    /// Control.
    pub ctrl: bool,
    /// Shift.
    pub shift: bool,
}

impl Modifiers {
    /// Whether this binding's modifiers are exactly the active set.
    #[must_use]
    pub const fn matches(self, active: &ModifiersState) -> bool {
        self.logo == active.logo
            && self.alt == active.alt
            && self.ctrl == active.ctrl
            && self.shift == active.shift
    }

    fn parse(input: &str) -> Self {
        let mut modifiers = Self::default();
        for part in input.split('+') {
            match part.trim().to_ascii_uppercase().as_str() {
                "SUPER" | "LOGO" | "MOD4" | "WIN" => modifiers.logo = true,
                "ALT" | "MOD1" => modifiers.alt = true,
                "CTRL" | "CONTROL" => modifiers.ctrl = true,
                "SHIFT" => modifiers.shift = true,
                _ => {}
            }
        }
        modifiers
    }
}

/// A compiled binding table.
#[derive(Clone, Debug, Default)]
pub struct Keymap {
    bindings: Vec<Binding>,
    skipped: usize,
}

impl Keymap {
    /// Compiles the Python configuration's binding list.
    #[must_use]
    pub fn from_bindings(bindings: &[BindingConfig]) -> Self {
        let mut keymap = Self::default();
        for bind in bindings {
            let Some(binding) = compile(bind) else {
                keymap.skipped += 1;
                continue;
            };
            keymap.bindings.push(binding);
        }
        keymap
    }

    /// Number of bindings in the table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    /// Whether the table is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    /// Number of lines that could not be compiled.
    #[must_use]
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// Finds the binding for a modifier state and keysym.
    #[must_use]
    pub fn lookup(&self, modifiers: &ModifiersState, sym: Keysym, mode: &str) -> Option<&Binding> {
        // Last match wins (mango semantics): later config binds, and
        // Lucid's appended overrides, replace earlier ones.
        self.bindings.iter().rev().find(|binding| {
            binding.modifiers.matches(modifiers)
                && binding.key.raw() == sym.raw()
                && binding
                    .mode
                    .as_deref()
                    .is_none_or(|m| m == "common" || m == mode)
        })
    }
}

fn compile(bind: &BindingConfig) -> Option<Binding> {
    let modifiers = Modifiers::parse(&bind.mods.join("+"));
    let key = xkb::keysym_from_name(bind.key.trim(), xkb::KEYSYM_CASE_INSENSITIVE);
    if key == xkb::Keysym::NoSymbol {
        return None;
    }
    let args = bind
        .args
        .iter()
        .map(|value| match value {
            serde_json::Value::String(value) => value.clone(),
            other => other.to_string(),
        })
        .collect();
    Some(Binding {
        modifiers,
        key,
        action: bind.action.clone(),
        args,
        mode: bind.mode.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_parse_all_names() {
        let modifiers = Modifiers::parse("SUPER+SHIFT");
        assert!(modifiers.logo);
        assert!(modifiers.shift);
        assert!(!modifiers.alt);
        assert!(!modifiers.ctrl);
    }

    #[test]
    fn modifier_match_is_exact() {
        let binding = Modifiers {
            logo: true,
            ..Modifiers::default()
        };
        let mut active = ModifiersState::default();
        active.logo = true;
        assert!(binding.matches(&active));
        active.shift = true;
        assert!(!binding.matches(&active));
    }

    #[test]
    fn hostile_bindings_are_skipped_without_panicking() {
        let bindings = vec![
            BindingConfig {
                mods: vec!["NOT_A_MODIFIER".into()],
                key: "".into(),
                action: "spawn".into(),
                args: vec![serde_json::json!({"very": ["nested", 1]})],
                mode: None,
            },
            BindingConfig {
                mods: vec!["SUPER".into()],
                key: "Return".into(),
                action: "spawn".into(),
                args: vec![serde_json::json!(42), serde_json::json!("foot")],
                mode: None,
            },
        ];
        let keymap = Keymap::from_bindings(&bindings);
        assert_eq!(keymap.len(), 1);
        assert_eq!(keymap.skipped(), 1);
        let binding = keymap.bindings.first().expect("valid binding survives");
        assert_eq!(binding.args, vec!["42".to_string(), "foot".to_string()]);
    }

    #[test]
    fn keysym_parses_common_names() {
        assert_ne!(
            xkb::keysym_from_name("Return", xkb::KEYSYM_CASE_INSENSITIVE),
            xkb::Keysym::NoSymbol
        );
        assert_ne!(
            xkb::keysym_from_name("space", xkb::KEYSYM_CASE_INSENSITIVE),
            xkb::Keysym::NoSymbol
        );
    }
}
