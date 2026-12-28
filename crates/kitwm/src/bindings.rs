//! Config-driven keyboard bindings.

use smithay::input::keyboard::{Keysym, ModifiersState, xkb};

use crate::settings::BindingConfig;

#[derive(Clone, Debug)]
pub struct Binding {

    pub modifiers: Modifiers,

    pub key: Keysym,

    pub action: String,

    pub args: Vec<String>,

    pub mode: Option<String>,
}

impl Binding {
    /// Taking a screenshot works everywhere, even in an app that asked for all
    /// shortcuts, such as a game or a virtual machine.
    #[must_use]
    pub fn ignores_inhibitors(&self) -> bool {
        if !matches!(self.action.as_str(), "spawn" | "spawn_shell") {
            return false;
        }
        let command = self.args.join(" ");
        let mut words = command.split_whitespace();
        words.next().and_then(|program| program.rsplit('/').next()) == Some("bwlissctl")
            && words.next() == Some("screenshot")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {

    pub logo: bool,

    pub alt: bool,

    pub ctrl: bool,

    pub shift: bool,
}

impl Modifiers {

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

#[derive(Clone, Debug, Default)]
pub struct Keymap {
    bindings: Vec<Binding>,
    skipped: usize,
}

impl Keymap {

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

    #[must_use]
    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    #[must_use]
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    #[must_use]
    pub fn lookup(&self, modifiers: &ModifiersState, sym: Keysym, mode: &str) -> Option<&Binding> {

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
    fn only_screenshot_binds_ignore_inhibitors() {
        let binding = |action: &str, args: &[&str]| Binding {
            modifiers: Modifiers::default(),
            key: xkb::Keysym::Print,
            action: action.into(),
            args: args.iter().map(ToString::to_string).collect(),
            mode: None,
        };
        assert!(binding("spawn", &["bwlissctl screenshot region"]).ignores_inhibitors());
        assert!(binding("spawn", &["/usr/bin/bwlissctl", "screenshot"]).ignores_inhibitors());
        assert!(!binding("spawn", &["bwlissctl launcher toggle"]).ignores_inhibitors());
        assert!(!binding("spawn", &["foot bwlissctl screenshot"]).ignores_inhibitors());
        assert!(!binding("killclient", &[]).ignores_inhibitors());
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
