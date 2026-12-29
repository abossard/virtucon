//! Naming keys and deciding what a key press means. The content of plain
//! typing is never derived here.

use pointback_core::config::{Chord, Config};
use pointback_core::platform::Command;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl Mods {
    /// Exactly the modifiers of `chord` are held.
    pub fn are(self, chord: &Chord) -> bool {
        self == Mods { ctrl: chord.ctrl, alt: chord.alt, shift: chord.shift, meta: chord.meta }
    }
}

#[derive(Debug, PartialEq)]
pub enum Key {
    Command(Command),
    Shortcut(String),
    Typed,
}

pub fn hotkeys(config: &Config) -> Vec<(Chord, Command)> {
    let h = &config.hotkeys;
    [
        (&h.toggle, Command::ToggleSession),
        (&h.stop_without_sending, Command::StopWithoutSending),
        (&h.undo, Command::Undo),
        (&h.note, Command::Note),
        (&h.thumbs_up, Command::ThumbsUp),
        (&h.thumbs_down, Command::ThumbsDown),
        (&h.snapshot, Command::Snapshot),
    ]
    .into_iter()
    .filter_map(|(text, command)| Chord::parse(text).ok().map(|chord| (chord, command)))
    .collect()
}

pub fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

fn name(vk: u32) -> Option<String> {
    let fixed = match vk {
        0x08 => "backspace",
        0x09 => "tab",
        0x0D => "enter",
        0x1B => "escape",
        0x20 => "space",
        0x21 => "pageup",
        0x22 => "pagedown",
        0x23 => "end",
        0x24 => "home",
        0x25 => "left",
        0x26 => "up",
        0x27 => "right",
        0x28 => "down",
        0x2D => "insert",
        0x2E => "delete",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        0x30..=0x39 | 0x41..=0x5A => return Some((vk as u8 as char).to_ascii_lowercase().to_string()),
        0x70..=0x87 => return Some(format!("f{}", vk - 0x6F)),
        _ => return None,
    };
    Some(fixed.to_string())
}

/// `altgr` is the right Alt key: on many layouts it types characters, so such
/// a press must count as typing, or the typed text would leak as "shortcuts".
pub fn classify(vk: u32, mods: Mods, altgr: bool, hotkeys: &[(Chord, Command)]) -> Key {
    let Some(name) = name(vk) else { return Key::Typed };
    if let Some((_, command)) = hotkeys.iter().find(|(c, _)| c.key == name && mods.are(c)) {
        return Key::Command(*command);
    }
    if altgr || !(mods.ctrl || mods.alt || mods.meta) {
        return Key::Typed;
    }
    let mut combo = String::new();
    for (held, label) in [(mods.ctrl, "ctrl+"), (mods.alt, "alt+"), (mods.shift, "shift+"), (mods.meta, "meta+")] {
        if held {
            combo.push_str(label);
        }
    }
    combo.push_str(&name);
    Key::Shortcut(combo)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Mods = Mods { ctrl: true, alt: false, shift: false, meta: false };

    #[test]
    fn hotkeys_need_exact_modifiers() {
        let keys = hotkeys(&Config::default());
        let all = Mods { ctrl: true, alt: true, shift: true, meta: false };
        assert_eq!(classify(0x46, all, false, &keys), Key::Command(Command::ToggleSession));
        assert_eq!(classify(0x26, all, false, &keys), Key::Command(Command::ThumbsUp));
        assert_eq!(classify(0x46, CTRL, false, &keys), Key::Shortcut("ctrl+f".into()));
    }

    #[test]
    fn typing_carries_no_content() {
        let shift = Mods { shift: true, ..Mods::default() };
        assert_eq!(classify(0x41, shift, false, &[]), Key::Typed);
        // AltGr+Q types "@" on a German keyboard.
        let altgr = Mods { ctrl: true, alt: true, ..Mods::default() };
        assert_eq!(classify(0x51, altgr, true, &[]), Key::Typed);
        // Alt codes and injected unicode (dictation).
        assert_eq!(classify(0x61, Mods { alt: true, ..Mods::default() }, false, &[]), Key::Typed);
        assert_eq!(classify(0xE7, CTRL, false, &[]), Key::Typed);
    }
}
