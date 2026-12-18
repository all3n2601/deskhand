//! A key chord as the page's DOM would name it (`KeyboardEvent.key`, `.code`, `.keyCode`), so the
//! extension only has to build the event. Parsing and validation happen here, once, with the rest of
//! the engine (`parse_chord`); the extension never sees a chord string.
use deskhand_core::{Chord, Key, Named};
use serde_json::{json, Value};

/// The page-facing description of a key press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomKey {
    pub key: String,
    pub code: String,
    pub key_code: u32,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

pub fn dom_key(c: &Chord) -> DomKey {
    let (key, code, key_code) = match c.key {
        Key::Named(n) => match n {
            Named::Return => ("Enter".to_string(), "Enter".to_string(), 13),
            Named::Tab => ("Tab".into(), "Tab".into(), 9),
            Named::Space => (" ".into(), "Space".into(), 32),
            Named::Escape => ("Escape".into(), "Escape".into(), 27),
            Named::Backspace => ("Backspace".into(), "Backspace".into(), 8),
            Named::Delete => ("Delete".into(), "Delete".into(), 46),
            Named::Left => ("ArrowLeft".into(), "ArrowLeft".into(), 37),
            Named::Up => ("ArrowUp".into(), "ArrowUp".into(), 38),
            Named::Right => ("ArrowRight".into(), "ArrowRight".into(), 39),
            Named::Down => ("ArrowDown".into(), "ArrowDown".into(), 40),
            Named::Home => ("Home".into(), "Home".into(), 36),
            Named::End => ("End".into(), "End".into(), 35),
            Named::PageUp => ("PageUp".into(), "PageUp".into(), 33),
            Named::PageDown => ("PageDown".into(), "PageDown".into(), 34),
            Named::F(n) => (format!("F{n}"), format!("F{n}"), 111 + u32::from(n)),
        },
        Key::Char(ch) => {
            // Shift capitalises a letter. Other shifted symbols depend on the keyboard layout, which a page
            // cannot be told about, so they are sent as the unshifted character with `shiftKey` set.
            let shown = if c.mods.shift && ch.is_alphabetic() { ch.to_uppercase().collect() } else { ch.to_string() };
            let (code, kc) = if ch.is_ascii_lowercase() {
                (format!("Key{}", ch.to_ascii_uppercase()), u32::from(ch.to_ascii_uppercase()))
            } else if ch.is_ascii_digit() {
                (format!("Digit{ch}"), u32::from(ch))
            } else {
                (String::new(), 0)
            };
            (shown, code, kc)
        }
    };
    DomKey { key, code, key_code, ctrl: c.mods.ctrl, alt: c.mods.alt, shift: c.mods.shift, meta: c.mods.cmd }
}

impl DomKey {
    pub fn to_json(&self) -> Value {
        json!({"key": self.key, "code": self.code, "key_code": self.key_code,
               "ctrl": self.ctrl, "alt": self.alt, "shift": self.shift, "meta": self.meta})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::parse_chord;

    fn k(s: &str) -> DomKey { dom_key(&parse_chord(s).unwrap()) }

    #[test]
    fn named_keys_use_the_dom_names() {
        assert_eq!((k("Return").key.as_str(), k("Return").code.as_str(), k("Return").key_code), ("Enter", "Enter", 13));
        assert_eq!(k("Left").key, "ArrowLeft");
        assert_eq!(k("esc").key, "Escape");
        assert_eq!((k("space").key.as_str(), k("space").code.as_str()), (" ", "Space"));
        assert_eq!((k("F5").key.as_str(), k("F5").key_code), ("F5", 116));
        assert_eq!(k("pagedown").key_code, 34);
    }

    #[test]
    fn characters_carry_their_physical_key_and_modifiers() {
        let a = k("a");
        assert_eq!((a.key.as_str(), a.code.as_str(), a.key_code), ("a", "KeyA", 65));
        let big = k("shift+a");
        assert_eq!((big.key.as_str(), big.shift), ("A", true));
        let d = k("7");
        assert_eq!((d.key.as_str(), d.code.as_str(), d.key_code), ("7", "Digit7", 55));
        let sh = k("cmd+shift+z");
        assert_eq!((sh.meta, sh.shift, sh.ctrl, sh.alt, sh.key.as_str()), (true, true, false, false, "Z"));
        let c = k("ctrl+alt+Left");
        assert!(c.ctrl && c.alt && !c.meta);
        assert_eq!(k("é").code, "", "no physical key is claimed for a character we cannot place");
        assert_eq!(k("shift+1").key, "1", "shifted symbols depend on the layout, so shift is only a flag");
    }
}
