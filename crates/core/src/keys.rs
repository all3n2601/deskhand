//! Key chords such as `cmd+shift+4`, `Return`, `ctrl+alt+Left`: one spelling for every platform, parsed
//! here so each backend only has to map a `Key` to its own key codes.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Mods {
    /// Command or control: with one of these, a letter is a shortcut, not text.
    pub fn is_shortcut(&self) -> bool { self.cmd || self.ctrl }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named {
    Return, Tab, Space, Escape, Backspace, Delete, Left, Right, Up, Down, Home, End, PageUp, PageDown,
    /// F1 to F12
    F(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Named(Named),
    /// A single character, lower case for letters (shift is a modifier, not a different key).
    Char(char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub mods: Mods,
    pub key: Key,
}

impl Chord {
    /// True when this chord puts a character in a text field (a plain character, shift at most), the
    /// kind of key that must never go into a password field.
    pub fn types_text(&self) -> bool {
        matches!(self.key, Key::Char(_) | Key::Named(Named::Space)) && !self.mods.is_shortcut()
    }
}

/// Parse `+`-joined modifiers and one key. Modifiers: cmd/command/meta/super, ctrl/control, alt/option/opt,
/// shift. Keys: a single character, or Return/Enter, Tab, Space, Escape/Esc, Backspace, Delete (forward),
/// Left/Right/Up/Down (or ArrowLeft... as a page names them), Home, End, PageUp, PageDown, F1-F12. Case does not matter for names. `+` itself
/// is written `plus`. Empty, repeated or unknown parts are refused.
pub fn parse_chord(spec: &str) -> Option<Chord> {
    let parts: Vec<&str> = spec.split('+').collect();
    let (key_part, mod_parts) = parts.split_last()?;
    let mut mods = Mods::default();
    for m in mod_parts {
        let flag = match m.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" => &mut mods.cmd,
            "ctrl" | "control" => &mut mods.ctrl,
            "alt" | "option" | "opt" => &mut mods.alt,
            "shift" => &mut mods.shift,
            _ => return None,
        };
        if *flag { return None; }
        *flag = true;
    }
    let lower = key_part.to_ascii_lowercase();
    let key = match lower.as_str() {
        "return" | "enter" => Key::Named(Named::Return),
        "tab" => Key::Named(Named::Tab),
        "space" => Key::Named(Named::Space),
        "escape" | "esc" => Key::Named(Named::Escape),
        "backspace" => Key::Named(Named::Backspace),
        "delete" | "del" => Key::Named(Named::Delete),
        "left" | "arrowleft" => Key::Named(Named::Left),
        "right" | "arrowright" => Key::Named(Named::Right),
        "up" | "arrowup" => Key::Named(Named::Up),
        "down" | "arrowdown" => Key::Named(Named::Down),
        "home" => Key::Named(Named::Home),
        "end" => Key::Named(Named::End),
        "pageup" => Key::Named(Named::PageUp),
        "pagedown" => Key::Named(Named::PageDown),
        "plus" => Key::Char('+'),
        f if f.len() >= 2 && f.starts_with('f') && f[1..].chars().all(|c| c.is_ascii_digit()) => {
            let n: u8 = f[1..].parse().ok()?;
            if !(1..=12).contains(&n) { return None; }
            Key::Named(Named::F(n))
        }
        _ => {
            let mut cs = key_part.chars();
            let c = cs.next()?;
            if cs.next().is_some() || c.is_control() { return None; }
            Key::Char(c.to_lowercase().next().unwrap_or(c))
        }
    };
    Some(Chord { mods, key })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(cmd: bool, ctrl: bool, alt: bool, shift: bool) -> Mods { Mods { cmd, ctrl, alt, shift } }

    #[test]
    fn parses_modifiers_and_keys() {
        assert_eq!(parse_chord("a"), Some(Chord { mods: Mods::default(), key: Key::Char('a') }));
        assert_eq!(parse_chord("Cmd+Shift+4"), Some(Chord { mods: m(true, false, false, true), key: Key::Char('4') }));
        assert_eq!(parse_chord("control+option+Left"), Some(Chord { mods: m(false, true, true, false), key: Key::Named(Named::Left) }));
        assert_eq!(parse_chord("enter").unwrap().key, Key::Named(Named::Return));
        assert_eq!(parse_chord("F12").unwrap().key, Key::Named(Named::F(12)));
        assert_eq!(parse_chord("ArrowLeft").unwrap().key, Key::Named(Named::Left), "the DOM's names for the arrows too");
        assert_eq!(parse_chord("shift+arrowdown"), Some(Chord { mods: m(false, false, false, true), key: Key::Named(Named::Down) }));
        assert_eq!(parse_chord("cmd+plus").unwrap().key, Key::Char('+'));
        assert_eq!(parse_chord("A").unwrap().key, Key::Char('a'), "letters are lower case; shift is a modifier");
        assert_eq!(parse_chord("é").unwrap().key, Key::Char('é'));
    }

    #[test]
    fn refuses_what_is_not_a_chord() {
        for s in ["", "+", "cmd+", "cmd++a", "cmd+cmd+a", "hyper+a", "ab", "F13", "F0", "cmd+shift", "\n", "a+b"] {
            assert_eq!(parse_chord(s), None, "{s:?}");
        }
    }

    #[test]
    fn only_plain_characters_type_text() {
        assert!(parse_chord("a").unwrap().types_text());
        assert!(parse_chord("shift+a").unwrap().types_text());
        assert!(parse_chord("space").unwrap().types_text());
        assert!(!parse_chord("cmd+a").unwrap().types_text());
        assert!(!parse_chord("ctrl+c").unwrap().types_text());
        assert!(!parse_chord("Return").unwrap().types_text());
        assert!(!parse_chord("Left").unwrap().types_text());
    }
}
