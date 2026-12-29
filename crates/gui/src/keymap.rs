//! Key names in the settings (`"S"`, `"Delete"`, `"F5"`) to the engine's keys.

use crate::settings::Binding;
use sturdy::prelude::Key;

pub fn key_named(name: &str) -> Option<Key> {
    let n = name.trim().to_ascii_lowercase();
    if n.len() == 1 {
        let ch = n.chars().next().unwrap();
        return match ch {
            'a'..='z' => Some(LETTERS[(ch as u8 - b'a') as usize]),
            '0'..='9' => Some(DIGITS[(ch as u8 - b'0') as usize]),
            ',' => Some(Key::Comma),
            '.' => Some(Key::Period),
            '/' => Some(Key::Slash),
            ';' => Some(Key::Semicolon),
            '-' => Some(Key::Minus),
            '=' => Some(Key::Equal),
            '[' => Some(Key::LeftBracket),
            ']' => Some(Key::RightBracket),
            '\\' => Some(Key::Backslash),
            '`' => Some(Key::GraveAccent),
            '\'' => Some(Key::Apostrophe),
            _ => None,
        };
    }
    Some(match n.as_str() {
        "escape" | "esc" => Key::Escape,
        "delete" | "del" => Key::Delete,
        "backspace" => Key::Backspace,
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "space" => Key::Space,
        "insert" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "left" => Key::Left,
        "right" => Key::Right,
        "up" => Key::Up,
        "down" => Key::Down,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        _ => return None,
    })
}

const LETTERS: [Key; 26] = [Key::A, Key::B, Key::C, Key::D, Key::E, Key::F, Key::G, Key::H, Key::I, Key::J, Key::K, Key::L, Key::M, Key::N, Key::O, Key::P, Key::Q, Key::R, Key::S, Key::T, Key::U, Key::V, Key::W, Key::X, Key::Y, Key::Z];
const DIGITS: [Key; 10] = [Key::Digit0, Key::Digit1, Key::Digit2, Key::Digit3, Key::Digit4, Key::Digit5, Key::Digit6, Key::Digit7, Key::Digit8, Key::Digit9];

/// Whether `b` was pressed this frame, with exactly its modifiers held.
pub fn pressed(input: &sturdy::Input<'_>, b: &Binding) -> bool {
    let Some(key) = key_named(&b.key) else { return false };
    let m = input.modifiers();
    input.key_just_pressed(key) && m.control == b.ctrl && m.shift == b.shift && m.alt == b.alt
}

/// The bindings whose key name this build does not know, for reporting.
pub fn unknown_keys(keys: &crate::settings::Keys) -> Vec<String> {
    let all = [&keys.select, &keys.split, &keys.leds, &keys.fit, &keys.snap, &keys.rotate, &keys.rotate_back, &keys.merge, &keys.delete, &keys.cancel, &keys.save, &keys.live, &keys.add_device];
    all.iter().filter(|b| key_named(&b.key).is_none()).map(|b| b.label()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_map_to_keys_whatever_their_case() {
        assert_eq!(key_named("S"), Some(Key::S));
        assert_eq!(key_named("s"), Some(Key::S));
        assert_eq!(key_named("7"), Some(Key::Digit7));
        assert_eq!(key_named("Delete"), Some(Key::Delete));
        assert_eq!(key_named("ESC"), Some(Key::Escape));
        assert_eq!(key_named("F11"), Some(Key::F11));
        assert_eq!(key_named("Hyper"), None);
    }

    #[test]
    fn every_default_binding_names_a_known_key() {
        assert!(unknown_keys(&crate::settings::Keys::default()).is_empty());
    }
}
