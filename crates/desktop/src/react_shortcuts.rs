use gpui::{Keystroke, Modifiers};
use serde::Deserialize;

#[cfg(windows)]
#[path = "react_shortcut_windows.rs"]
pub(super) mod windows_keyboard;

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
pub(super) enum ShortcutCommand {
    #[serde(rename = "shortcuts.open")]
    Reference,
    #[serde(rename = "sidebar.left.toggle")]
    Sidebar,
    #[serde(rename = "session.search")]
    Search,
    #[serde(rename = "session.rename")]
    Rename,
    #[serde(rename = "session.fork")]
    Fork,
    #[serde(rename = "session.archive")]
    Archive,
    #[serde(rename = "workspace.openLocal")]
    OpenWorkspace,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Modifier {
    Control,
    Alt,
    Shift,
    Meta,
}

fn modifiers(state: Modifiers) -> impl Iterator<Item = Modifier> {
    [
        (state.control, Modifier::Control),
        (state.alt, Modifier::Alt),
        (state.shift, Modifier::Shift),
        (state.platform, Modifier::Meta),
    ]
    .into_iter()
    .filter_map(|(pressed, id)| pressed.then_some(id))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ShortcutBinding {
    id: ShortcutCommand,
    code: String,
    second_code: Option<String>,
    modifiers: Vec<Modifier>,
    blocked: bool,
}

#[derive(Default)]
pub(super) struct ShortcutInput {
    pub(super) bindings: Option<Vec<ShortcutBinding>>,
    held: Vec<String>,
}

impl ShortcutInput {
    pub(super) fn clear(&mut self) {
        self.held.clear();
    }

    pub(super) fn key_down(&mut self, key: &KeyboardKey) -> Option<(ShortcutCommand, bool)> {
        if !self.held.iter().any(|held| held == &key.code) {
            self.held.push(key.code.clone());
        }
        let Some(bindings) = &self.bindings else {
            let primary = if cfg!(target_os = "macos") {
                Modifier::Meta
            } else {
                Modifier::Control
            };
            let command = if key.code == "Slash" && modifiers(key.modifiers).eq([primary]) {
                ShortcutCommand::Reference
            } else if key.code == "KeyB" && modifiers(key.modifiers).eq([Modifier::Control]) {
                ShortcutCommand::Sidebar
            } else {
                return None;
            };
            return Some((command, false));
        };
        let matching = |binding: &&ShortcutBinding| {
            modifiers(key.modifiers).eq(binding.modifiers.iter().copied())
        };
        let pair = (self.held.len() == 2)
            .then(|| {
                bindings.iter().filter(matching).find(|binding| {
                    binding.second_code.as_ref().is_some_and(|second| {
                        self.held.contains(&binding.code) && self.held.contains(second)
                    })
                })
            })
            .flatten();
        let single = || {
            bindings
                .iter()
                .filter(matching)
                .find(|binding| binding.second_code.is_none() && binding.code == key.code)
        };
        pair.or_else(single)
            .map(|binding| (binding.id, binding.blocked))
    }

    pub(super) fn key_up(&mut self, key: &KeyboardKey) {
        self.held.retain(|code| code != &key.code);
    }
}

pub(super) struct KeyboardKey {
    pub(super) code: String,
    pub(super) modifiers: Modifiers,
    pub(super) alt_graph: bool,
    pub(super) composing: bool,
}

impl KeyboardKey {
    pub(super) fn new(stroke: &Keystroke) -> Self {
        let key = stroke.key.as_str();
        let mut modifiers = stroke.modifiers;
        let code = match key {
            "enter" => "Enter",
            "escape" => "Escape",
            "space" => "Space",
            "tab" => "Tab",
            "backspace" => "Backspace",
            "delete" => "Delete",
            "up" => "ArrowUp",
            "down" => "ArrowDown",
            "left" => "ArrowLeft",
            "right" => "ArrowRight",
            "/" | "?" => "Slash",
            "," | "<" => "Comma",
            "." | ">" => "Period",
            "\\" | "|" => "Backslash",
            "`" | "~" => "Backquote",
            "-" | "_" => "Minus",
            "=" | "+" => "Equal",
            "[" | "{" => "BracketLeft",
            "]" | "}" => "BracketRight",
            ";" | ":" => "Semicolon",
            "'" | "\"" => "Quote",
            _ => "",
        };
        let code = if !code.is_empty() {
            if "?<>|~_+{}:\"".contains(key) && !key.is_empty() {
                modifiers.shift = true;
            }
            code.to_owned()
        } else if key.len() == 1 && key.as_bytes()[0].is_ascii_alphabetic() {
            format!("Key{}", key.to_ascii_uppercase())
        } else if key.len() == 1 && key.as_bytes()[0].is_ascii_digit() {
            format!("Digit{key}")
        } else if let Some(index) = "!@#$%^&*()"
            .chars()
            .position(|shifted| key.starts_with(shifted) && key.len() == 1)
        {
            modifiers.shift = true;
            format!("Digit{}", (index + 1) % 10)
        } else if key
            .strip_prefix('f')
            .and_then(|number| number.parse::<u8>().ok())
            .is_some_and(|number| (1..=24).contains(&number))
        {
            key.to_ascii_uppercase()
        } else {
            "Unidentified".to_owned()
        };
        let normalized = Self {
            code,
            modifiers,
            alt_graph: false,
            composing: false,
        };
        #[cfg(windows)]
        return windows_keyboard::with_physical_key(normalized, stroke.modifiers);
        #[cfg(not(windows))]
        normalized
    }

}
