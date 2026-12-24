//! The pure rules for input on Windows: which keys a chord is, which text goes as Unicode events, who
//! counts as the person's input, which names may be launched. No OS calls, so all of it is tested on every
//! host; `bus.rs` only turns a `KeyEvent` into a `SendInput` record.
//!
//! `SendInput` has no target: whatever window is in the foreground receives the events. That is why every
//! use of it is behind `foreground_gate` (the app must be the foreground app, or nothing is sent), and why
//! the pointer, the menu and every other way of reaching a *background* window go through UI Automation
//! patterns instead.
use deskhand_core::{is_system_chord, Chord, ErrorCode, Key, Mods, Named};

/// What one event presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    /// A virtual-key code (`VK_RETURN` is 0x0D). Layout-independent for letters, digits and named keys.
    Vk(u16),
    /// One UTF-16 unit sent as a Unicode event (`KEYEVENTF_UNICODE`): the character itself, whatever the layout.
    Unit(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub code: KeyCode,
    pub up: bool,
    /// `KEYEVENTF_EXTENDEDKEY`: the arrows, Home, End, Page Up/Down and Delete. Without it the numeric
    /// keypad's keys of the same codes are sent instead.
    pub extended: bool,
}

const VK_BACK: u16 = 0x08;
const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12; // Alt
const VK_ESCAPE: u16 = 0x1B;
const VK_SPACE: u16 = 0x20;
const VK_PRIOR: u16 = 0x21; // Page Up
const VK_NEXT: u16 = 0x22; // Page Down
const VK_END: u16 = 0x23;
const VK_HOME: u16 = 0x24;
const VK_LEFT: u16 = 0x25;
const VK_UP: u16 = 0x26;
const VK_RIGHT: u16 = 0x27;
const VK_DOWN: u16 = 0x28;
const VK_DELETE: u16 = 0x2E;
const VK_F1: u16 = 0x70;

fn down(vk: u16, extended: bool) -> KeyEvent { KeyEvent { code: KeyCode::Vk(vk), up: false, extended } }
fn up(vk: u16, extended: bool) -> KeyEvent { KeyEvent { code: KeyCode::Vk(vk), up: true, extended } }

/// The virtual key for a key, and whether it is an extended key. Letters and digits are the ASCII code of
/// the upper-case letter or digit; punctuation uses the US layout's `VK_OEM_*` codes (a position on the
/// keyboard, so a shortcut on another layout may press a different character; plain text does not depend
/// on this because it goes as characters).
pub fn vk_for(key: Key) -> Option<(u16, bool)> {
    Some(match key {
        Key::Named(n) => match n {
            Named::Return => (VK_RETURN, false),
            Named::Tab => (VK_TAB, false),
            Named::Space => (VK_SPACE, false),
            Named::Escape => (VK_ESCAPE, false),
            Named::Backspace => (VK_BACK, false),
            Named::Delete => (VK_DELETE, true),
            Named::Left => (VK_LEFT, true),
            Named::Right => (VK_RIGHT, true),
            Named::Up => (VK_UP, true),
            Named::Down => (VK_DOWN, true),
            Named::Home => (VK_HOME, true),
            Named::End => (VK_END, true),
            Named::PageUp => (VK_PRIOR, true),
            Named::PageDown => (VK_NEXT, true),
            Named::F(n) if (1..=12).contains(&n) => (VK_F1 + u16::from(n) - 1, false),
            Named::F(_) => return None,
        },
        Key::Char(c) => match c {
            'a'..='z' => (c.to_ascii_uppercase() as u16, false),
            '0'..='9' => (c as u16, false),
            ';' => (0xBA, false),
            '=' | '+' => (0xBB, false), // one key; the shift that makes the plus is the chord's own
            ',' => (0xBC, false),
            '-' => (0xBD, false),
            '.' => (0xBE, false),
            '/' => (0xBF, false),
            '`' => (0xC0, false),
            '[' => (0xDB, false),
            '\\' => (0xDC, false),
            ']' => (0xDD, false),
            '\'' => (0xDE, false),
            _ => return None,
        },
    })
}

fn mod_keys(m: Mods) -> Vec<u16> {
    let mut v = vec![];
    if m.ctrl { v.push(VK_CONTROL); }
    if m.alt { v.push(VK_MENU); }
    if m.shift { v.push(VK_SHIFT); }
    v
}

/// The events of one chord: modifiers down, the key down and up, modifiers up in reverse. `Unsupported` for
/// a system chord and for a character with no key on a US keyboard that is wanted as a shortcut (as plain
/// text, or with shift only, it goes as a Unicode event instead).
pub fn plan_chord(c: &Chord) -> Result<Vec<KeyEvent>, ErrorCode> {
    if is_system_chord(c) { return Err(ErrorCode::Unsupported); }
    let Some((vk, extended)) = vk_for(c.key) else {
        return match c.key {
            Key::Char(ch) if !c.mods.is_shortcut() && !c.mods.alt => Ok(unit_events(ch)),
            _ => Err(ErrorCode::Unsupported),
        };
    };
    let mods = mod_keys(c.mods);
    let mut v: Vec<KeyEvent> = mods.iter().map(|m| down(*m, false)).collect();
    v.push(down(vk, extended));
    v.push(up(vk, extended));
    v.extend(mods.iter().rev().map(|m| up(*m, false)));
    Ok(v)
}

/// Key-ups for every modifier a chord holds: sent if the chord only half arrived, so no modifier is left
/// pressed under the person's next keystroke.
pub fn modifier_releases(m: Mods) -> Vec<KeyEvent> {
    mod_keys(m).into_iter().rev().map(|k| up(k, false)).collect()
}

fn unit_events(c: char) -> Vec<KeyEvent> {
    let mut buf = [0u16; 2];
    c.encode_utf16(&mut buf).iter().flat_map(|u| [KeyEvent { code: KeyCode::Unit(*u), up: false, extended: false }, KeyEvent { code: KeyCode::Unit(*u), up: true, extended: false }]).collect()
}

/// The most events sent in one `SendInput` call while typing text; the person is looked for between calls.
pub const BATCH_EVENTS: usize = 32;

/// Typing `text` as events, in batches of at most `BATCH_EVENTS` that never cut a character in half and that
/// each end after a Tab or Return (the keys that can move the focus, where the next batch might land in a
/// password field):
/// a newline (or `\r\n`) is the Return key, a tab is Tab, every other character goes as Unicode events.
/// `None` if the text holds a control character that is not one of those (it would press nothing useful).
pub fn type_batches(text: &str) -> Option<Vec<Vec<KeyEvent>>> {
    let mut batches: Vec<Vec<KeyEvent>> = vec![];
    let mut cur: Vec<KeyEvent> = vec![];
    let mut push = |ev: Vec<KeyEvent>, moves_focus: bool| {
        if !cur.is_empty() && cur.len() + ev.len() > BATCH_EVENTS { batches.push(std::mem::take(&mut cur)); }
        cur.extend(ev);
        // Tab and Return can move the focus (to the next field of a form, which may be a password), so what
        // follows them is sent only after the target has been looked at again
        if moves_focus { batches.push(std::mem::take(&mut cur)); }
    };
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => { if chars.peek() == Some(&'\n') { chars.next(); } push(vec![down(VK_RETURN, false), up(VK_RETURN, false)], true) }
            '\n' => push(vec![down(VK_RETURN, false), up(VK_RETURN, false)], true),
            '\t' => push(vec![down(VK_TAB, false), up(VK_TAB, false)], true),
            c if c.is_control() => return None,
            c => push(unit_events(c), false),
        }
    }
    if !cur.is_empty() { batches.push(cur); }
    Some(batches)
}

/// How long ago the *person* last used the keyboard or mouse, from `GetLastInputInfo`, in milliseconds.
/// Windows counts our own `SendInput` events as input too, so the tick that our last injection left behind
/// (`own_tick`, read right after sending) is not the person: while the last input is that very tick, nobody
/// has touched anything since and the answer is `None` (nothing to wait for). Ticks are 32-bit and wrap.
pub fn human_idle_ms(now_tick: u32, last_input_tick: u32, own_tick: Option<u32>) -> Option<u64> {
    if own_tick == Some(last_input_tick) { return None; }
    Some(u64::from(now_tick.wrapping_sub(last_input_tick)))
}

/// What may be launched by name: a program a person would type into a Run box, never a path, an option,
/// a URL or a document. Letters, digits, `_ . + -` and single inner spaces, at most 64 characters; either
/// no extension or exactly `.exe`; no leading `-` or `.`, no trailing dot or space (Windows drops them
/// silently), and not a reserved device name (`con`, `nul`, `com1`, ...). Returns the program as given and
/// the app name afterwards (the image name without `.exe`, which is what `list_apps` shows).
pub fn launch_name(name: &str) -> Option<(String, String)> {
    let ok_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-' | ' ');
    if name.is_empty() || name.len() > 64 || !name.chars().all(ok_char) { return None; }
    if name.starts_with(['-', '.', ' ']) || name.ends_with(['.', ' ']) || name.contains("  ") || name.contains("..") { return None; }
    let stem = match name.rsplit_once('.') {
        None => name,
        Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") => stem,
        Some(_) => return None, // a document or script: opening it would run whatever is associated with it
    };
    if stem.is_empty() || stem.contains('.') || stem.ends_with(' ') { return None; }
    let reserved = ["con", "prn", "aux", "nul", "conin$", "conout$"];
    let lower = stem.to_ascii_lowercase();
    let numbered = |p: &str| lower.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.chars().all(|c| c.is_ascii_digit() && c != '0'));
    if reserved.contains(&lower.as_str()) || numbered("com") || numbered("lpt") { return None; }
    Some((name.to_string(), stem.to_string()))
}

/// The other spelling of an app name that names the same program: `notepad.exe` and `notepad`.
pub fn exe_alias(app: &str) -> Option<String> {
    let cut = app.len().checked_sub(4)?;
    (cut > 0 && app.is_char_boundary(cut) && app[cut..].eq_ignore_ascii_case(".exe")).then(|| app[..cut].to_string())
}

/// `len` characters from character offset `start` as UTF-16 units: `(unit offset, unit length, the text)`.
/// UI Automation text ranges count in UTF-16 units, so an emoji is two. `None` if the range runs past the end.
pub fn utf16_range(text: &str, start: usize, len: usize) -> Option<(usize, usize, String)> {
    let end = start.checked_add(len)?;
    let chars: Vec<char> = text.chars().collect();
    if end > chars.len() { return None; }
    let units = |cs: &[char]| cs.iter().map(|c| c.len_utf16()).sum::<usize>();
    let picked: String = chars[start..end].iter().collect();
    Some((units(&chars[..start]), units(&chars[start..end]), picked))
}

/// `old` with `len` UTF-16 units from `at` replaced by `ins`: what a text control holds after an insert at
/// its caret. `None` if the range is outside the text or cuts a character in half.
pub fn splice_utf16(old: &str, at: usize, len: usize, ins: &str) -> Option<String> {
    let u: Vec<u16> = old.encode_utf16().collect();
    let end = at.checked_add(len)?;
    if end > u.len() { return None; }
    let head = String::from_utf16(&u[..at]).ok()?;
    let tail = String::from_utf16(&u[end..]).ok()?;
    Some(format!("{head}{ins}{tail}"))
}

/// Whether a window class is a classic Win32 edit control that takes text messages: the system `Edit` and WinForms' name for it
/// (`WindowsForms10.EDIT.app.0.<hash>`). **Not a rich edit** (`RichEdit20W`, `RICHEDIT50W`, ...): its `WM_SETTEXT` and
/// `EM_REPLACESEL` read RTF, so text that starts `{\rtf` could carry an embedded object or a hyperlink field; it goes through the
/// pattern. Anything else (a WPF or XAML control, a browser field, a custom class) is written through its UI Automation pattern.
pub fn quiet_edit_class(class: &str) -> bool {
    let c = class.to_ascii_lowercase();
    c == "edit" || c.strip_prefix("windowsforms10.").is_some_and(|rest| rest.starts_with("edit."))
}

/// Edit control style bits and the disabled window style, as `GetWindowLongPtrW(hwnd, GWL_STYLE)` reports them.
pub const ES_PASSWORD: u32 = 0x20;
pub const ES_READONLY: u32 = 0x800;
pub const WS_DISABLED: u32 = 0x0800_0000;

/// Whether a window message may replace text in an edit control with this style: never a password, never a read-only one (a message
/// writes where the pattern refuses), never a disabled one, and never one whose window or any ancestor window up to the top-level
/// window is disabled (`enabled_chain`: the owner of an open modal dialog, a disabled panel), nor text with a NUL (it would cut the
/// string short at the control).
pub fn quiet_edit_allowed(style: u32, text: &str, enabled_chain: bool) -> bool {
    enabled_chain && style & (ES_PASSWORD | ES_READONLY | WS_DISABLED) == 0 && !text.contains('\0')
}

/// Whether replacing `len` UTF-16 units from `start` (`None`: to the end) of an edit holding `current` units with `new` units stays
/// within the control's text limit (`EM_GETLIMITTEXT`). `WM_SETTEXT` ignores the limit; `EM_REPLACESEL` obeys it and may cut the
/// text, and with the old text selected that would lose it, so a write that does not fit goes through the pattern instead.
pub fn fits_edit_limit(current: usize, start: usize, len: Option<usize>, new: usize, limit: usize) -> bool {
    let replaced = len.unwrap_or_else(|| current.saturating_sub(start));
    let Some(end) = start.checked_add(replaced) else { return false };
    if end > current { return false; }
    current - replaced + new <= limit
}

/// Whether a click message may be posted to a button with this style: not a disabled one, nor one in a disabled window or panel.
pub fn quiet_click_allowed(style: u32, enabled_chain: bool) -> bool {
    enabled_chain && style & WS_DISABLED == 0
}

/// Whether a window class is a classic Win32 button that takes `BM_CLICK`: `Button` and WinForms' `WindowsForms10.BUTTON.app...`.
pub fn quiet_button_class(class: &str) -> bool {
    let c = class.to_ascii_lowercase();
    c == "button" || c.strip_prefix("windowsforms10.").is_some_and(|rest| rest.starts_with("button."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::parse_chord;

    fn chord(s: &str) -> Chord { parse_chord(s).unwrap() }
    fn vk(e: &KeyEvent) -> Option<u16> { if let KeyCode::Vk(v) = e.code { Some(v) } else { None } }

    #[test]
    fn a_chord_presses_modifiers_then_the_key_and_lets_go_in_reverse() {
        let ev = plan_chord(&chord("ctrl+shift+a")).unwrap();
        let shape: Vec<(Option<u16>, bool)> = ev.iter().map(|e| (vk(e), e.up)).collect();
        assert_eq!(shape, [(Some(0x11), false), (Some(0x10), false), (Some(0x41), false), (Some(0x41), true), (Some(0x10), true), (Some(0x11), true)]);
        let alt = plan_chord(&chord("alt+F4")).unwrap();
        assert_eq!(alt.iter().map(vk).collect::<Vec<_>>(), [Some(0x12), Some(0x73), Some(0x73), Some(0x12)]);
        assert_eq!(plan_chord(&chord("Return")).unwrap().len(), 2, "a lone key is a press and a release");
    }

    #[test]
    fn navigation_keys_are_extended_and_the_others_are_not() {
        for k in ["Left", "Right", "Up", "Down", "Home", "End", "PageUp", "PageDown", "Delete"] {
            assert!(plan_chord(&chord(k)).unwrap().iter().all(|e| e.extended), "{k}");
        }
        for k in ["Return", "Tab", "Escape", "Backspace", "Space", "F5", "a", "5"] {
            assert!(plan_chord(&chord(k)).unwrap().iter().all(|e| !e.extended), "{k}");
        }
    }

    #[test]
    fn key_codes_follow_windows_and_the_us_layout() {
        let k = |s: &str| vk_for(chord(s).key).unwrap().0;
        assert_eq!((k("a"), k("z"), k("0"), k("9")), (0x41, 0x5A, 0x30, 0x39));
        assert_eq!((k("Return"), k("Tab"), k("Space"), k("Escape"), k("Backspace")), (0x0D, 0x09, 0x20, 0x1B, 0x08));
        assert_eq!((k("Left"), k("Up"), k("Right"), k("Down")), (0x25, 0x26, 0x27, 0x28));
        assert_eq!((k("PageUp"), k("PageDown"), k("Home"), k("End"), k("Delete")), (0x21, 0x22, 0x24, 0x23, 0x2E));
        assert_eq!((k("F1"), k("F5"), k("F12")), (0x70, 0x74, 0x7B));
        assert_eq!((k("-"), k("="), k("plus"), k("["), k("\\"), k("/")), (0xBD, 0xBB, 0xBB, 0xDB, 0xDC, 0xBF));
        assert_eq!(vk_for(Key::Char('é')), None);
        assert_eq!(vk_for(Key::Named(Named::F(13))), None);
        // every letter and digit has a distinct code
        let mut seen = std::collections::HashSet::new();
        for c in ('a'..='z').chain('0'..='9') { assert!(seen.insert(vk_for(Key::Char(c)).unwrap().0), "{c}"); }
    }

    #[test]
    fn the_windows_key_and_window_switchers_are_never_sent() {
        for s in ["cmd+a", "meta+r", "super+l", "cmd+shift+s", "alt+Tab", "alt+shift+Tab", "alt+Escape", "ctrl+Escape", "ctrl+shift+Escape", "cmd+Return"] {
            assert_eq!(plan_chord(&chord(s)), Err(ErrorCode::Unsupported), "{s}");
            assert!(is_system_chord(&chord(s)), "{s}");
        }
        for s in ["ctrl+a", "alt+F4", "alt+Left", "Escape", "Tab", "shift+Tab", "ctrl+Tab", "alt+space", "F5"] {
            assert!(plan_chord(&chord(s)).is_ok(), "{s}");
            assert!(!is_system_chord(&chord(s)), "{s}");
        }
    }

    #[test]
    fn a_character_with_no_key_goes_as_text_but_never_as_a_shortcut() {
        let ev = plan_chord(&chord("é")).unwrap();
        assert_eq!(ev, [KeyEvent { code: KeyCode::Unit(0xE9), up: false, extended: false }, KeyEvent { code: KeyCode::Unit(0xE9), up: true, extended: false }]);
        assert!(plan_chord(&chord("shift+é")).is_ok(), "shift only changes the case of a typed character");
        assert_eq!(plan_chord(&chord("ctrl+é")), Err(ErrorCode::Unsupported));
        assert_eq!(plan_chord(&chord("alt+é")), Err(ErrorCode::Unsupported));
    }

    #[test]
    fn a_half_sent_chord_can_be_released() {
        let r = modifier_releases(chord("ctrl+alt+shift+a").mods);
        assert_eq!(r.iter().map(vk).collect::<Vec<_>>(), [Some(0x10), Some(0x12), Some(0x11)]);
        assert!(r.iter().all(|e| e.up));
        assert!(modifier_releases(Mods::default()).is_empty());
    }

    fn flat(b: &[Vec<KeyEvent>]) -> Vec<KeyEvent> { b.iter().flatten().copied().collect() }

    #[test]
    fn text_is_typed_as_unicode_units_with_newline_as_return_and_tab_as_tab() {
        let b = type_batches("a\né\tb").unwrap();
        let codes: Vec<(KeyCode, bool)> = flat(&b).iter().map(|e| (e.code, e.up)).collect();
        assert_eq!(codes, [
            (KeyCode::Unit(0x61), false), (KeyCode::Unit(0x61), true),
            (KeyCode::Vk(0x0D), false), (KeyCode::Vk(0x0D), true),
            (KeyCode::Unit(0xE9), false), (KeyCode::Unit(0xE9), true),
            (KeyCode::Vk(0x09), false), (KeyCode::Vk(0x09), true),
            (KeyCode::Unit(0x62), false), (KeyCode::Unit(0x62), true),
        ]);
        assert_eq!(flat(&type_batches("a\r\nb").unwrap()).iter().filter(|e| e.code == KeyCode::Vk(0x0D) && !e.up).count(), 1, "\\r\\n is one Return");
        assert_eq!(flat(&type_batches("a\rb").unwrap()).iter().filter(|e| e.code == KeyCode::Vk(0x0D) && !e.up).count(), 1, "a lone \\r is one Return");
        assert_eq!(type_batches("").unwrap().len(), 0);
    }

    #[test]
    fn a_batch_ends_after_every_key_that_can_move_the_focus() {
        let b = type_batches("ab\tcd\nef\r\ngh").unwrap();
        let focus_keys = |e: &KeyEvent| matches!(e.code, KeyCode::Vk(0x09 | 0x0D));
        assert_eq!(b.len(), 4, "text, tab, return, return end four batches' worth: {b:?}");
        for batch in &b[..3] {
            assert!(focus_keys(&batch[batch.len() - 1]), "a batch before the last ends with its focus-moving key's release: {batch:?}");
            assert_eq!(batch.iter().filter(|e| focus_keys(e) && !e.up).count(), 1, "and holds only that one");
        }
        assert!(!b[3].iter().any(focus_keys));
    }

    #[test]
    fn an_emoji_is_a_surrogate_pair_sent_unit_by_unit() {
        let ev = flat(&type_batches("\u{1F600}").unwrap());
        let units: Vec<u16> = ev.iter().filter(|e| !e.up).map(|e| if let KeyCode::Unit(u) = e.code { u } else { 0 }).collect();
        assert_eq!(units, [0xD83D, 0xDE00]);
    }

    #[test]
    fn other_control_characters_are_refused_before_anything_is_sent() {
        for t in ["a\u{1b}b", "\u{7}", "x\0y", "\u{7f}"] { assert_eq!(type_batches(t), None, "{t:?}"); }
    }

    #[test]
    fn batches_are_bounded_and_never_cut_a_character_in_half() {
        let text: String = "a\u{1F600}".repeat(40);
        let batches = type_batches(&text).unwrap();
        assert!(batches.len() > 1);
        for b in &batches {
            assert!(b.len() <= BATCH_EVENTS, "{}", b.len());
            assert_eq!(b.iter().filter(|e| !e.up).count(), b.iter().filter(|e| e.up).count(), "every press is released within its batch");
            assert!(b.len() % 2 == 0);
        }
        // no unit of a pair is separated from its partner: each batch holds whole emoji (two units) or whole letters
        let first_units: Vec<u16> = batches.iter().filter_map(|b| b.first()).map(|e| if let KeyCode::Unit(u) = e.code { u } else { 0 }).collect();
        assert!(first_units.iter().all(|u| !(0xDC00..0xE000).contains(u)), "a batch never starts with a low surrogate: {first_units:x?}");
        assert_eq!(flat(&batches).iter().filter(|e| !e.up).count(), 40 * 3);
    }

    #[test]
    fn our_own_events_are_not_the_person() {
        assert_eq!(human_idle_ms(10_000, 9_000, None), Some(1_000));
        assert_eq!(human_idle_ms(10_000, 9_999, Some(5_000)), Some(1), "input after our last injection is the person's");
        assert_eq!(human_idle_ms(10_000, 9_990, Some(9_990)), None, "the last input is the one we sent: nobody has used the machine since");
        assert_eq!(human_idle_ms(5, u32::MAX - 4, None), Some(10), "the tick counter wraps");
        assert_eq!(human_idle_ms(100, 100, None), Some(0));
    }

    #[test]
    fn only_program_names_can_be_launched() {
        assert_eq!(launch_name("notepad"), Some(("notepad".into(), "notepad".into())));
        assert_eq!(launch_name("Notepad.EXE"), Some(("Notepad.EXE".into(), "Notepad".into())));
        assert_eq!(launch_name("mspaint.exe").map(|n| n.1), Some("mspaint".into()));
        assert_eq!(launch_name("Notepad++").map(|n| n.1), Some("Notepad++".into()));
        assert_eq!(launch_name("Some App").map(|n| n.1), Some("Some App".into()));
        assert_eq!(launch_name("my-app_2").map(|n| n.1), Some("my-app_2".into()));
        for bad in [
            "", "-a", "--help", "/c calc", "calc /c", r"C:\Windows\notepad.exe", r"..\x", "a/b", r"a\b", "http://x", "mailto:a", "a:b",
            "readme.txt", "x.bat", "x.cmd", "x.lnk", "x.com", "x.exe.txt", "a.b.exe", ".exe", ".hidden", "name.", "name ", " name", "a  b", "a..b",
            "a&b", "a|b", "a;b", "a>b", "a^b", "a%b", "a\"b", "a'b", "a`b", "a$b", "a(b", "a\nb", "a\tb", "a\0b", "é", "a\u{202e}b",
            "con", "NUL", "aux.exe", "com1", "LPT9.exe", "prn", "conin$", &"x".repeat(65),
        ] {
            assert_eq!(launch_name(bad), None, "{bad:?}");
        }
        assert!(launch_name("com0").is_some() && launch_name("com10").is_some(), "only COM1-9 and LPT1-9 are devices");
    }

    #[test]
    fn the_exe_spelling_of_a_name_is_an_alias_of_the_plain_one() {
        assert_eq!(exe_alias("notepad.exe").as_deref(), Some("notepad"));
        assert_eq!(exe_alias("Notepad.EXE").as_deref(), Some("Notepad"));
        assert_eq!(exe_alias("notepad"), None);
        assert_eq!(exe_alias(".exe"), None);
        assert_eq!(exe_alias("é.exe").as_deref(), Some("é"));
    }

    #[test]
    fn character_ranges_become_utf16_ranges() {
        assert_eq!(utf16_range("hello", 1, 3), Some((1, 3, "ell".into())));
        assert_eq!(utf16_range("a\u{1F600}bc", 2, 2), Some((3, 2, "bc".into())), "an emoji is two units but one character");
        assert_eq!(utf16_range("a\u{1F600}bc", 1, 1), Some((1, 2, "\u{1F600}".into())));
        assert_eq!(utf16_range("abc", 3, 0), Some((3, 0, String::new())));
        assert_eq!(utf16_range("abc", 2, 2), None);
        assert_eq!(utf16_range("abc", usize::MAX, 2), None);
    }

    #[test]
    fn splice_replaces_the_selection_in_utf16_units() {
        assert_eq!(splice_utf16("hello", 5, 0, "!").as_deref(), Some("hello!"));
        assert_eq!(splice_utf16("hello", 1, 3, "ipp").as_deref(), Some("hippo"));
        assert_eq!(splice_utf16("a\u{1F600}b", 3, 0, "-").as_deref(), Some("a\u{1F600}-b"));
        assert_eq!(splice_utf16("a\u{1F600}b", 2, 0, "-"), None, "inside the emoji");
        assert_eq!(splice_utf16("abc", 2, 5, "x"), None, "past the end");
        assert_eq!(splice_utf16("", 0, 0, "hi").as_deref(), Some("hi"));
    }
    #[test]
    fn the_classes_that_take_a_text_message_are_the_classic_edits_and_nothing_else() {
        for c in ["Edit", "EDIT", "WindowsForms10.EDIT.app.0.34f5582_r6_ad1"] {
            assert!(quiet_edit_class(c), "{c}");
        }
        for c in ["", "Button", "ComboBox", "Static", "Chrome_RenderWidgetHostHWND", "Windows.UI.Core.CoreWindow", "WindowsForms10.BUTTON.app.0.1", "WindowsForms10.Window.8.app.0.1", "Editor", "WindowsForms10.EDITOR.app.0.1", "SysTreeView32"] {
            assert!(!quiet_edit_class(c), "{c}");
        }
    }

    #[test]
    fn the_classes_that_take_a_click_message_are_the_classic_buttons_and_nothing_else() {
        for c in ["Button", "BUTTON", "WindowsForms10.BUTTON.app.0.34f5582_r6_ad1"] {
            assert!(quiet_button_class(c), "{c}");
        }
        for c in ["", "Edit", "ButtonBar", "WindowsForms10.EDIT.app.0.1", "WindowsForms10.Window.8.app.0.1", "Windows.UI.Core.CoreWindow", "Chrome_WidgetWin_1"] {
            assert!(!quiet_button_class(c), "{c}");
        }
    }
    #[test]
    fn a_message_never_goes_to_a_password_a_read_only_or_a_disabled_edit_or_into_a_disabled_window() {
        assert!(quiet_edit_allowed(0, "text", true));
        assert!(quiet_edit_allowed(0x4 | 0x100, "text", true), "other style bits do not matter");
        assert!(!quiet_edit_allowed(ES_PASSWORD, "text", true), "a password");
        assert!(!quiet_edit_allowed(ES_READONLY, "text", true), "read-only");
        assert!(!quiet_edit_allowed(WS_DISABLED, "text", true), "the control itself is disabled");
        assert!(!quiet_edit_allowed(0, "text", false), "a window or panel above it is disabled (an open modal dialog's owner)");
        assert!(!quiet_edit_allowed(0, "a\0b", true), "a NUL would cut the text short");
        assert!(quiet_edit_allowed(0, "", true), "an empty text is fine");
        assert!(quiet_click_allowed(0, true));
        assert!(!quiet_click_allowed(WS_DISABLED, true), "a disabled button");
        assert!(!quiet_click_allowed(0, false), "a button under a disabled window or panel");
    }

    #[test]
    fn a_rich_edit_never_takes_the_message_because_its_text_message_reads_rtf() {
        for c in ["RichEdit20W", "RichEdit20A", "RICHEDIT50W", "RichEditD2DPT", "WindowsForms10.RichEdit20W.app.0.34f5582_r6_ad1", "WindowsForms10.RICHEDIT50W.app.0.1"] {
            assert!(!quiet_edit_class(c), "{c}");
        }
    }
    #[test]
    fn a_write_that_would_pass_the_edit_limit_is_not_made_by_message() {
        // whole text replaced: only the new text counts
        assert!(fits_edit_limit(4, 0, None, 10, 10));
        assert!(!fits_edit_limit(4, 0, None, 11, 10));
        // an append (nothing replaced at the end): old plus new
        assert!(fits_edit_limit(4, 4, Some(0), 6, 10));
        assert!(!fits_edit_limit(4, 4, Some(0), 7, 10));
        // a selection replaced in the middle: the selection goes
        assert!(fits_edit_limit(8, 2, Some(3), 5, 10));
        assert!(!fits_edit_limit(8, 2, Some(3), 6, 10));
        // a range past the end is not trusted
        assert!(!fits_edit_limit(4, 9, Some(0), 1, 100));
        assert!(!fits_edit_limit(4, 2, Some(5), 1, 100));
    }
}
