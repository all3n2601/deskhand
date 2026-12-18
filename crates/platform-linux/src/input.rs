//! The pure rules for input on Linux: what kind of session this is, which chords can be sent and under
//! which keysym names, which names may be launched, how a verb maps onto an AT-SPI action. No OS calls, so
//! all of it is tested on every host; `bus.rs` only runs the tools these rules name.
//!
//! What Linux can and cannot do, and why:
//! - **AT-SPI actions** (`Perform`, `TypeText` through `EditableText`) work on any session, X11 or Wayland,
//!   and reach windows in the background.
//! - **Key presses** are synthetic input. On X11 they are sent with the XTEST extension (through `xdotool`),
//!   which has no target: the focused window receives them, so the same foreground and yield-to-the-person
//!   rules as on Windows apply. **On Wayland there is no safe synthetic input**: a client cannot send keys to
//!   another client, and the portals that allow it ask the person each time, so `press_key` says
//!   `unsupported` there rather than reaching for a workaround.
//! - **Activate** is `_NET_ACTIVE_WINDOW`, an X11 convention (`xdotool windowactivate`); a Wayland compositor
//!   decides who is in front, and a client may not ask. **Launch** starts a desktop entry (`gtk-launch`), which
//!   works on both.
use deskhand_core::{is_system_chord, Chord, ErrorCode, Key, Named, Verb};

/// The kind of display session deskhand runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    X11,
    Wayland,
    /// No display at all (a console, a service), or one we cannot tell.
    Unknown,
}

/// The session from the environment (`XDG_SESSION_TYPE`, `WAYLAND_DISPLAY`, `DISPLAY`). Any sign of Wayland
/// wins: under XWayland `DISPLAY` is set too, but X11 input reaches only the XWayland windows there, never
/// the desktop, so it is not a way to type into a Wayland app.
pub fn session_from_env(xdg_session_type: Option<&str>, wayland_display: Option<&str>, display: Option<&str>) -> Session {
    let set = |v: Option<&str>| v.is_some_and(|s| !s.is_empty());
    let kind = xdg_session_type.unwrap_or("").to_ascii_lowercase();
    if kind == "wayland" || set(wayland_display) { return Session::Wayland; }
    if kind == "x11" || set(display) { return Session::X11; }
    Session::Unknown
}

/// What `doctor` says about synthetic input. Informational either way: a session that cannot press keys is a
/// setup fact (and on Wayland a decision), not a failure of deskhand.
pub fn input_note(session: Session, has_xdotool: bool) -> String {
    match (session, has_xdotool) {
        (Session::X11, true) => "X11 session with xdotool: key presses and activate_app are available (to the focused window only, with the person idle)".into(),
        (Session::X11, false) => "X11 session without xdotool: press_key and activate_app are unsupported until it is installed (for example `sudo apt install xdotool`)".into(),
        (Session::Wayland, _) => "Wayland session: press_key and activate_app are unsupported on purpose (Wayland has no safe synthetic input and does not let an app take the front); accessibility actions, type_text and launch_app work".into(),
        (Session::Unknown, _) => "no display session found: press_key and activate_app are unsupported; accessibility actions, type_text and launch_app may work".into(),
    }
}

/// The keysym name `xdotool key` takes for a key (a character with no key on a US keyboard is given as a
/// Unicode keysym, `U00E9`).
fn keysym(key: Key) -> Option<String> {
    Some(match key {
        Key::Named(n) => match n {
            Named::Return => "Return".into(),
            Named::Tab => "Tab".into(),
            Named::Space => "space".into(),
            Named::Escape => "Escape".into(),
            Named::Backspace => "BackSpace".into(),
            Named::Delete => "Delete".into(),
            Named::Left => "Left".into(),
            Named::Right => "Right".into(),
            Named::Up => "Up".into(),
            Named::Down => "Down".into(),
            Named::Home => "Home".into(),
            Named::End => "End".into(),
            Named::PageUp => "Page_Up".into(),
            Named::PageDown => "Page_Down".into(),
            Named::F(n) if (1..=12).contains(&n) => format!("F{n}"),
            Named::F(_) => return None,
        },
        Key::Char(c) => match c {
            'a'..='z' | '0'..='9' => c.to_string(),
            '+' => "plus".into(),
            '-' => "minus".into(),
            '=' => "equal".into(),
            ',' => "comma".into(),
            '.' => "period".into(),
            '/' => "slash".into(),
            ';' => "semicolon".into(),
            '\'' => "apostrophe".into(),
            '[' => "bracketleft".into(),
            ']' => "bracketright".into(),
            '\\' => "backslash".into(),
            '`' => "grave".into(),
            c if !c.is_ascii() && !c.is_control() => format!("U{:04X}", c as u32),
            _ => return None,
        },
    })
}

/// The argument for `xdotool key`: modifiers then the key, joined by `+` (`ctrl+shift+a`, `Return`). Only
/// names from the table above ever appear in it, so it cannot carry an option or anything a shell reads.
/// `Unsupported` for a system chord (the Super key, window switchers: see `is_system_chord`), for a key
/// with no name, and for a character that has no US key when it is wanted as a shortcut.
pub fn x11_chord(c: &Chord) -> Result<String, ErrorCode> {
    if is_system_chord(c) { return Err(ErrorCode::Unsupported); }
    let name = keysym(c.key).ok_or(ErrorCode::Unsupported)?;
    let unicode = matches!(c.key, Key::Char(ch) if !ch.is_ascii());
    // a Unicode keysym is text, not a key position: no shortcut modifier makes sense with it
    if unicode && (c.mods.ctrl || c.mods.alt) { return Err(ErrorCode::Unsupported); }
    let mut parts: Vec<&str> = vec![];
    if c.mods.ctrl { parts.push("ctrl"); }
    if c.mods.alt { parts.push("alt"); }
    if c.mods.shift && !unicode { parts.push("shift"); }
    parts.push(&name);
    Ok(parts.join("+"))
}

/// What may be launched by name: the id of a desktop entry (`org.gnome.gedit`, `firefox`), never a path or an
/// option. Letters, digits and `_ . + -`, at most 128 characters, not starting with `-` or `.`, no `..`.
pub fn desktop_id(name: &str) -> Option<String> {
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-');
    if name.is_empty() || name.len() > 128 || !name.chars().all(ok) { return None; }
    if name.starts_with(['-', '.']) || name.ends_with('.') || name.contains("..") { return None; }
    Some(name.to_string())
}

/// The other spelling of a launched name that names the same entry: `gedit` and `gedit.desktop`.
pub fn desktop_alias(app: &str) -> Option<String> {
    let cut = app.len().checked_sub(8)?;
    (cut > 0 && app.is_char_boundary(cut) && app[cut..].eq_ignore_ascii_case(".desktop")).then(|| app[..cut].to_string())
}

/// What a desktop entry says about what it is and what it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryInfo {
    /// `Name=`, the display name.
    pub name: Option<String>,
    /// The programs `Exec=` runs: the command (after `env` and its options), by its base name, and for
    /// `flatpak run <id>` / `snap run <name>` the id too. These are what a launch really starts.
    pub programs: Vec<String>,
    /// Whether `programs` is known for certain. It is not when the command hides what it runs: a shell
    /// (`sh -c ...`), an interpreter, `env -S`, `xdg-open`, an option we do not know the shape of, a missing
    /// command. Then a policy cannot judge the launch, so a launch under a policy is refused.
    pub certain: bool,
}

/// Split an `Exec=` line into words the way the desktop entry spec does (spaces separate, double quotes group).
fn exec_words(line: &str) -> Vec<String> {
    let mut words = vec![];
    let mut cur = String::new();
    let (mut quoted, mut any) = (false, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => { quoted = !quoted; any = true; }
            '\\' if quoted => { if let Some(n) = chars.next() { cur.push(n); } }
            c if c.is_whitespace() && !quoted => { if any || !cur.is_empty() { words.push(std::mem::take(&mut cur)); any = false; } }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() { words.push(cur); }
    words
}

fn base_name(path: &str) -> &str { path.rsplit('/').next().unwrap_or(path) }

/// Programs that run some other program or code they are handed: starters, shells, interpreters, privilege and
/// sandbox wrappers. They say what a launch goes through, not what it is, so they are never an identity for an
/// allow-list (`own_name`). Compared by base name, lower case, without a trailing version (`python3.11`).
pub fn is_generic_launcher(name: &str) -> bool {
    const GENERIC: &[&str] = &[
        "flatpak", "snap", "sh", "bash", "dash", "zsh", "fish", "ksh", "csh", "tcsh", "env", "python", "java", "perl", "ruby", "node", "nodejs",
        "php", "lua", "gtk-launch", "xdg-open", "gio", "gnome-terminal", "xterm", "konsole", "sudo", "pkexec", "doas", "su", "nohup", "setsid",
        "systemd-run", "dbus-launch", "dbus-run-session", "bwrap", "firejail", "wine", "wine64", "appimage", "exec", "command", "time",
    ];
    let n = base_name(name).to_ascii_lowercase();
    let n = n.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    GENERIC.contains(&n)
}

fn is_assignment(w: &str) -> bool {
    w.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// Step over `env`'s options, starting after the word `env`; returns the index of the first word that is
/// neither an option nor a `NAME=value`, or `None` when the options cannot be read with certainty (`-S`, an
/// option we do not know, or a missing argument). GNU `env`: flags `-i -0 -v` (any cluster), `-u NAME`,
/// `-C DIR`, `-a ARG0` (argument attached or the next word), long forms `--unset`, `--chdir`, `--argv0` with
/// `=` or the next word, signal options with an attached value only, and `--` ending the options.
fn skip_env_options(words: &[String], mut i: usize) -> Option<usize> {
    while let Some(w) = words.get(i) {
        if w == "--" { i += 1; break; }
        if let Some(long) = w.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') { Some((n, _)) => (n, true), None => (long, false) };
            match name {
                "ignore-environment" | "null" | "debug" | "list-signal-handling" | "default-signal" | "ignore-signal" | "block-signal" => i += 1,
                "unset" | "chdir" | "argv0" => i += if attached { 1 } else { 2 },
                _ => return None, // `--split-string` re-splits a string into the command; anything else is unknown
            }
        } else if w.starts_with('-') && w.len() > 1 {
            let mut chars = w[1..].chars();
            let mut takes_next = false;
            while let Some(c) = chars.next() {
                match c {
                    'i' | '0' | 'v' => {}
                    'u' | 'C' | 'a' => { takes_next = chars.as_str().is_empty(); break; } // the rest of the word is the argument
                    _ => return None, // -S, and anything we do not know
                }
            }
            i += if takes_next { 2 } else { 1 };
        } else if is_assignment(w) {
            i += 1;
        } else {
            break;
        }
    }
    (i <= words.len()).then_some(i)
}

/// The programs an `Exec=` line runs and whether that is certain. See `EntryInfo::certain`.
fn resolve_exec(line: &str) -> (Vec<String>, bool) {
    let words = exec_words(line);
    let mut i = 0;
    // `FOO=bar prog` (not valid in the spec, but seen) and `env ... prog`, possibly nested
    let bin = loop {
        let Some(w) = words.get(i) else { return (vec![], false) };
        if is_assignment(w) { i += 1; continue; }
        if base_name(w) == "env" {
            match skip_env_options(&words, i + 1) { Some(next) => { i = next; continue; } None => return (vec![], false) }
        }
        break w;
    };
    if bin.starts_with('%') { return (vec![], false); } // a field code where the program should be
    let name = base_name(bin).to_string();
    if name.is_empty() || name.chars().any(char::is_control) { return (vec![], false); }
    let args = &words[i + 1..];
    match name.as_str() {
        // `flatpak run [options] APP`: the app id is what runs; options we know the shape of are skipped
        "flatpak" | "snap" => {
            const NO_ARG: &[&str] = &["--user", "--system", "-v", "--verbose", "--sandbox", "--file-forwarding", "--no-a11y-bus", "--no-documents-portal",
                "--die-with-parent", "--log-session-bus", "--log-system-bus", "--devel", "--unset-env", "--clear-env", "--share-after", "--no-session-bus"];
            let Some(run) = args.iter().position(|a| a == "run") else { return (vec![name], false) };
            for a in &args[run + 1..] {
                if a == "--" { continue; }
                if a.starts_with('-') {
                    if a.contains('=') || NO_ARG.contains(&a.as_str()) || (name == "snap" && a.starts_with("--")) { continue; }
                    return (vec![name], false); // an option that may take the next word as its value
                }
                let target = base_name(a).to_string();
                return if target.is_empty() || target.starts_with('%') || target.chars().any(char::is_control) { (vec![name], false) } else { (vec![name, target], true) };
            }
            (vec![name], false)
        }
        // anything else generic runs something we cannot see (a shell's command, a script, a URL's handler)
        _ if is_generic_launcher(&name) => (vec![name], false),
        _ => (vec![name], true),
    }
}

/// Read the `[Desktop Entry]` group of a desktop file: its `Name=` and the programs its `Exec=` runs.
/// Translated keys (`Name[de]=`), other groups (actions) and comments are ignored.
pub fn parse_desktop_entry(text: &str) -> EntryInfo {
    let mut info = EntryInfo::default();
    let mut in_main = false;
    let mut exec_seen = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') { in_main = line == "[Desktop Entry]"; continue; }
        if !in_main || line.starts_with('#') { continue; }
        let Some((key, value)) = line.split_once('=') else { continue };
        match key.trim() {
            "Name" if info.name.is_none() => info.name = Some(value.trim().to_string()).filter(|n| !n.is_empty() && !n.chars().any(char::is_control)),
            "Exec" if !exec_seen => {
                exec_seen = true;
                (info.programs, info.certain) = resolve_exec(value.trim());
            }
            _ => {}
        }
    }
    info
}

/// The files a desktop id may be, in the order they are tried, the way GIO resolves it: in each data directory
/// first the id as it is (`kde4-foo.desktop`), then with dashes turned into folders (`kde4/foo.desktop`),
/// fewest folders first. At most five dashes are tried; an id with more has no folders, so it is only looked
/// for as it is (and a launch of an unresolved entry is refused under a policy anyway).
pub fn entry_paths(stem: &str, dirs: &[String]) -> Vec<String> {
    let dashes: Vec<usize> = stem.match_indices('-').map(|(i, _)| i).take(6).collect();
    let usable = if dashes.len() > 5 { 0 } else { dashes.len() };
    let mut names: Vec<(u32, String)> = vec![];
    for mask in 0u32..(1 << usable) {
        let mut n = stem.to_string();
        for (b, pos) in dashes.iter().take(usable).enumerate() {
            if mask & (1 << b) != 0 { n.replace_range(*pos..=*pos, "/"); }
        }
        // an empty folder name (`a--b`) or a hidden one is no folder
        if n.split('/').any(|seg| seg.is_empty() || seg.starts_with('.')) { continue; }
        names.push((mask.count_ones(), format!("{n}.desktop")));
    }
    names.sort_by_key(|(k, _)| *k);
    dirs.iter().flat_map(|d| names.iter().map(move |(_, n)| format!("{d}/applications/{n}"))).collect()
}

/// Every name an entry goes by, for a deny: its id with and without `.desktop`, the id without its
/// reverse-DNS prefix (`org.gnome.gedit` is `gedit`), `Name=`, and the programs it runs. The id as given is left
/// out (the caller has it).
pub fn entry_names(given: &str, info: &EntryInfo) -> Vec<String> {
    let stem = desktop_alias(given).unwrap_or_else(|| given.to_string());
    let mut v = vec![stem.clone()];
    if let Some(last) = stem.rsplit('.').next().filter(|l| stem.contains('.') && !l.is_empty()) { v.push(last.to_string()); }
    v.extend(info.name.clone());
    v.extend(info.programs.iter().cloned());
    let mut out: Vec<String> = vec![];
    for n in v { if n != given && !out.contains(&n) { out.push(n); } }
    out
}

/// The folders desktop entries are looked for in, in order (the basic directory specification): the user's
/// `XDG_DATA_HOME` (default `~/.local/share`), then `XDG_DATA_DIRS` (default `/usr/local/share:/usr/share`).
pub fn data_dirs(home: Option<&str>, xdg_data_home: Option<&str>, xdg_data_dirs: Option<&str>) -> Vec<String> {
    fn set(v: Option<&str>) -> Option<&str> { v.filter(|s| !s.is_empty()) }
    let mut dirs = vec![];
    match (set(xdg_data_home), set(home)) {
        (Some(d), _) => dirs.push(d.to_string()),
        (None, Some(h)) => dirs.push(format!("{}/.local/share", h.trim_end_matches('/'))),
        _ => {}
    }
    for d in set(xdg_data_dirs).unwrap_or("/usr/local/share:/usr/share").split(':').filter(|d| d.starts_with('/')) { dirs.push(d.trim_end_matches('/').to_string()); }
    dirs
}

/// `xprintidle` prints the milliseconds since the last input on one line.
pub fn parse_xprintidle(out: &str) -> Option<f64> {
    let ms: u64 = out.trim().parse().ok()?;
    Some(ms as f64 / 1000.0)
}

/// `old` with `ins` inserted at character offset `at` (AT-SPI counts Unicode characters, not UTF-16 units).
pub fn splice_chars(old: &str, at: usize, ins: &str) -> Option<String> {
    let split = if at == old.chars().count() { old.len() } else { old.char_indices().nth(at)?.0 };
    Some(format!("{}{ins}{}", &old[..split], &old[split..]))
}

/// The AT-SPI action that does what a verb asks, among an element's action names. Names are compared
/// without case, spaces, dashes and underscores (toolkits spell them `show-menu`, `Show Menu`, `popup`).
/// `None` when the element offers nothing of the kind.
pub fn action_for(verb: &Verb, names: &[String]) -> Option<usize> {
    let wanted: &[&str] = match verb {
        Verb::ShowMenu => &["showmenu", "popup", "popupmenu", "contextmenu", "menu"],
        Verb::Increment => &["increment", "increase", "stepup"],
        Verb::Decrement => &["decrement", "decrease", "stepdown"],
        _ => return None,
    };
    let norm = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    wanted.iter().find_map(|w| names.iter().position(|n| norm(n) == *w))
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::parse_chord;

    fn spec(s: &str) -> Result<String, ErrorCode> { x11_chord(&parse_chord(s).unwrap()) }

    #[test]
    fn the_session_is_wayland_if_there_is_any_sign_of_it() {
        assert_eq!(session_from_env(Some("wayland"), None, Some(":0")), Session::Wayland, "XWayland sets DISPLAY too");
        assert_eq!(session_from_env(None, Some("wayland-0"), Some(":0")), Session::Wayland);
        assert_eq!(session_from_env(Some("Wayland"), None, None), Session::Wayland);
        assert_eq!(session_from_env(Some("x11"), None, Some(":0")), Session::X11);
        assert_eq!(session_from_env(None, None, Some(":99")), Session::X11, "a bare Xvfb as in CI");
        assert_eq!(session_from_env(Some("tty"), None, None), Session::Unknown);
        assert_eq!(session_from_env(None, None, None), Session::Unknown);
        assert_eq!(session_from_env(None, Some(""), Some("")), Session::Unknown, "empty is unset");
    }

    #[test]
    fn doctor_says_why_input_is_or_is_not_available() {
        assert!(input_note(Session::X11, true).contains("available"));
        assert!(input_note(Session::X11, false).contains("xdotool"));
        assert!(input_note(Session::Wayland, true).contains("no safe synthetic input"));
        assert!(input_note(Session::Wayland, false).contains("unsupported on purpose"));
        assert!(input_note(Session::Unknown, false).contains("no display"));
    }

    #[test]
    fn chords_become_xdotool_key_specs() {
        for (chord, want) in [
            ("Return", "Return"), ("ctrl+a", "ctrl+a"), ("ctrl+shift+z", "ctrl+shift+z"), ("alt+F4", "alt+F4"), ("shift+Tab", "shift+Tab"),
            ("PageUp", "Page_Up"), ("PageDown", "Page_Down"), ("Backspace", "BackSpace"), ("space", "space"), ("Escape", "Escape"),
            ("ctrl+plus", "ctrl+plus"), ("ctrl+-", "ctrl+minus"), ("ctrl+=", "ctrl+equal"), ("5", "5"), ("F12", "F12"),
            ("ctrl+alt+shift+Delete", "ctrl+alt+shift+Delete"), ("alt+Left", "alt+Left"), ("ctrl+/", "ctrl+slash"), ("ctrl+[", "ctrl+bracketleft"),
        ] {
            assert_eq!(spec(chord).as_deref(), Ok(want), "{chord}");
        }
    }

    #[test]
    fn the_super_key_and_window_switchers_are_never_sent() {
        for c in ["cmd+a", "super+l", "meta+Return", "alt+Tab", "alt+Escape", "ctrl+Escape"] {
            assert_eq!(spec(c), Err(ErrorCode::Unsupported), "{c}");
        }
    }

    #[test]
    fn a_character_with_no_us_key_is_text_not_a_shortcut() {
        assert_eq!(spec("é").as_deref(), Ok("U00E9"));
        assert_eq!(spec("shift+é").as_deref(), Ok("U00E9"), "the character already says its case");
        assert_eq!(spec("ctrl+é"), Err(ErrorCode::Unsupported));
        assert_eq!(spec("alt+é"), Err(ErrorCode::Unsupported));
        assert_eq!(spec("\u{1F600}").as_deref(), Ok("U1F600"));
    }

    #[test]
    fn a_key_spec_carries_nothing_but_key_names() {
        // whatever the chord, the argument is made of letters, digits, `_` and `+`: never an option, a space or a quote
        for c in ["a", "ctrl+plus", "é", "alt+F4", "ctrl+\\", "ctrl+`", "ctrl+;", "ctrl+'", "ctrl+,", "ctrl+."] {
            let s = spec(c).unwrap();
            assert!(s.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '+')), "{c} -> {s}");
            assert!(!s.starts_with('-'), "{c} -> {s}");
        }
        assert_eq!(spec("ctrl+$"), Err(ErrorCode::Unsupported), "an unnamed punctuation mark is refused, not passed through");
    }

    #[test]
    fn only_desktop_entry_ids_can_be_launched() {
        assert_eq!(desktop_id("gedit").as_deref(), Some("gedit"));
        assert_eq!(desktop_id("org.gnome.gedit").as_deref(), Some("org.gnome.gedit"));
        assert_eq!(desktop_id("firefox.desktop").as_deref(), Some("firefox.desktop"));
        assert_eq!(desktop_id("code-oss_2").as_deref(), Some("code-oss_2"));
        for bad in ["", "-x", "--help", "/usr/bin/gedit", "../x", "a/b", "a b", "a;b", "a|b", "$(id)", "`id`", "a&b", "a\nb", "é", ".hidden", "a..b", "name.", &"x".repeat(129)] {
            assert_eq!(desktop_id(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_desktop_suffix_is_an_alias_of_the_plain_name() {
        assert_eq!(desktop_alias("gedit.desktop").as_deref(), Some("gedit"));
        assert_eq!(desktop_alias("Gedit.DESKTOP").as_deref(), Some("Gedit"));
        assert_eq!(desktop_alias("gedit"), None);
        assert_eq!(desktop_alias(".desktop"), None);
    }

    fn exec(line: &str) -> (Vec<String>, bool) {
        let i = parse_desktop_entry(&format!("[Desktop Entry]\nExec={line}"));
        (i.programs, i.certain)
    }
    fn known(progs: &[&str]) -> (Vec<String>, bool) { (progs.iter().map(|p| p.to_string()).collect(), true) }
    fn unknown(progs: &[&str]) -> (Vec<String>, bool) { (progs.iter().map(|p| p.to_string()).collect(), false) }

    #[test]
    fn a_desktop_entry_says_what_it_is_and_what_it_runs() {
        let info = parse_desktop_entry("[Desktop Entry]\nName=Text Editor\nName[de]=Texteditor\nExec=gedit --new-window %U\nIcon=x\n[Desktop Action new]\nName=New\nExec=other\n");
        assert_eq!(info, EntryInfo { name: Some("Text Editor".into()), programs: vec!["gedit".into()], certain: true }, "the main group only, the untranslated name");
        assert_eq!(parse_desktop_entry("# no group\nName=x\nExec=y"), EntryInfo::default());
        assert_eq!(parse_desktop_entry("[Desktop Entry]\nName=\nExec="), EntryInfo::default());
        assert_eq!(parse_desktop_entry("[Desktop Entry]\nName=a\nName=b\nExec=one\nExec=two"), EntryInfo { name: Some("a".into()), programs: vec!["one".into()], certain: true }, "the first wins");
        assert_eq!(parse_desktop_entry(""), EntryInfo::default());
        assert!(!parse_desktop_entry("[Desktop Entry]\nName=No command").certain, "no Exec: not certain");
    }

    #[test]
    fn exec_lines_resolve_to_the_program_they_run_or_are_not_certain() {
        for (line, want) in [
            // plain programs, field codes, paths, quoting
            ("firefox %u", known(&["firefox"])),
            ("gedit --new-window %U", known(&["gedit"])),
            ("/usr/bin/firefox %u", known(&["firefox"])),
            ("\"/opt/My App/bin/myapp\" --x \"a b\" %F", known(&["myapp"])),
            ("bin/relative-name %f", known(&["relative-name"])),
            ("./local-prog", known(&["local-prog"])),
            ("prog \"quoted \\\" arg\" %i %c %k", known(&["prog"])),
            // env, with and without options
            ("env GDK_BACKEND=x11 FOO=1 /usr/bin/gimp-2.10 %U", known(&["gimp-2.10"])),
            ("env -u VAR prog", known(&["prog"])),
            ("env -uVAR prog", known(&["prog"])),
            ("env --unset VAR prog", known(&["prog"])),
            ("env --unset=VAR prog", known(&["prog"])),
            ("env -C /some/dir prog %U", known(&["prog"])),
            ("env -C/some/dir prog", known(&["prog"])),
            ("env --chdir /some/dir prog", known(&["prog"])),
            ("env -a name prog", known(&["prog"])),
            ("env -i -0 -v FOO=1 prog", known(&["prog"])),
            ("env -iu VAR prog", known(&["prog"])),
            ("env -- prog", known(&["prog"])),
            ("env -u A -u B -- -weird-name", known(&["-weird-name"])),
            ("env -- FOO=1 prog", known(&["prog"])),
            ("env FOO=1 env BAR=2 prog", known(&["prog"])),
            ("/usr/bin/env -u X firefox", known(&["firefox"])),
            ("FOO=bar prog", known(&["prog"])),
            // env that cannot be read with certainty
            ("env -S 'firefox --new-window'", unknown(&[])),
            ("env -S\"firefox\"", unknown(&[])),
            ("env --split-string=firefox", unknown(&[])),
            ("env -x prog", unknown(&[])),
            ("env --bogus prog", unknown(&[])),
            ("env -u", unknown(&[])),
            ("env", unknown(&[])),
            ("env FOO=1", unknown(&[])),
            // shells, interpreters and other launchers hide what runs
            ("sh -c \"firefox\"", unknown(&["sh"])),
            ("/bin/bash -c 'exec firefox %u'", unknown(&["bash"])),
            ("env FOO=1 sh -c firefox", unknown(&["sh"])),
            ("python3 /opt/app/main.py", unknown(&["python3"])),
            ("python3.11 app.py", unknown(&["python3.11"])),
            ("java -jar app.jar", unknown(&["java"])),
            ("xdg-open https://example.org", unknown(&["xdg-open"])),
            ("gtk-launch other", unknown(&["gtk-launch"])),
            ("sudo prog", unknown(&["sudo"])),
            // flatpak and snap name what they run
            ("flatpak run --branch=stable --arch=x86_64 --command=firefox org.mozilla.firefox @@u %u @@", known(&["flatpak", "org.mozilla.firefox"])),
            ("/usr/bin/flatpak run org.gnome.gedit", known(&["flatpak", "org.gnome.gedit"])),
            ("flatpak run --user --file-forwarding org.x.App @@ %F @@", known(&["flatpak", "org.x.App"])),
            ("flatpak run --branch stable org.mozilla.firefox", unknown(&["flatpak"])),
            ("flatpak run", unknown(&["flatpak"])),
            ("flatpak list", unknown(&["flatpak"])),
            ("snap run firefox", known(&["snap", "firefox"])),
            ("snap run --shell firefox", known(&["snap", "firefox"])),
            ("snap run firefox.private-window", known(&["snap", "firefox.private-window"])),
            // nothing to run
            ("", unknown(&[])),
            ("%u", unknown(&[])),
            ("\"\"", unknown(&[])),
        ] {
            assert_eq!(exec(line), want, "Exec={line}");
        }
    }

    #[test]
    fn an_exec_that_runs_a_different_program_than_the_entry_is_called_is_caught_by_its_program() {
        let info = parse_desktop_entry("[Desktop Entry]\nName=Calculator\nExec=/usr/bin/firefox --kiosk\n");
        assert_eq!(info.name.as_deref(), Some("Calculator"));
        assert_eq!(info.programs, ["firefox"]);
        assert!(entry_names("calc", &info).contains(&"firefox".to_string()));
    }

    #[test]
    fn generic_launchers_are_never_an_identity() {
        for g in [
            "flatpak", "snap", "sh", "bash", "dash", "zsh", "fish", "env", "python", "python3", "python3.11", "Python", "java", "perl", "ruby", "node", "gtk-launch", "xdg-open",
            "/usr/bin/env", "/bin/sh", "sudo", "pkexec", "bwrap", "firejail", "wine", "systemd-run", "dbus-launch", "xterm", "gnome-terminal", "nohup", "setsid", "gio",
        ] {
            assert!(is_generic_launcher(g), "{g}");
        }
        for ok in ["firefox", "gedit", "code", "gimp-2.10", "org.gnome.gedit", "shotwell", "javaws-viewer", "shellcheck", "nodes", "snapshot", "envision"] {
            assert!(!is_generic_launcher(ok), "{ok}");
        }
    }

    #[test]
    fn desktop_ids_are_resolved_as_gio_does_including_folders() {
        let dirs = vec!["/home/a/.local/share".to_string(), "/usr/share".to_string()];
        assert_eq!(entry_paths("gedit", &dirs), ["/home/a/.local/share/applications/gedit.desktop", "/usr/share/applications/gedit.desktop"]);
        assert_eq!(entry_paths("kde4-foo", &["/usr/share".to_string()]), ["/usr/share/applications/kde4-foo.desktop", "/usr/share/applications/kde4/foo.desktop"]);
        let p = entry_paths("a-b-c", &["/d".to_string()]);
        assert_eq!(p.len(), 4);
        assert_eq!(p[0], "/d/applications/a-b-c.desktop", "as it is first");
        assert!(p.contains(&"/d/applications/a/b-c.desktop".to_string()) && p.contains(&"/d/applications/a-b/c.desktop".to_string()) && p.contains(&"/d/applications/a/b/c.desktop".to_string()));
        assert_eq!(p[3], "/d/applications/a/b/c.desktop", "fewest folders first");
        // no folder with an empty or hidden name, and never a way out of the folder
        let p = entry_paths("a--b", &["/d".to_string()]);
        assert_eq!(p, ["/d/applications/a--b.desktop", "/d/applications/a/-b.desktop", "/d/applications/a-/b.desktop"], "never a//b");
        assert_eq!(entry_paths("a-.b", &["/d".to_string()]), ["/d/applications/a-.b.desktop"]);
        for id in ["a-b-c-d", "kde4-foo", "x"] { assert!(entry_paths(id, &["/d".to_string()]).iter().all(|p| !p.contains("..") && p.starts_with("/d/applications/") && p.ends_with(".desktop")), "{id}"); }
        // too many dashes: only the id as it is
        assert_eq!(entry_paths("a-b-c-d-e-f-g", &["/d".to_string()]), ["/d/applications/a-b-c-d-e-f-g.desktop"]);
        assert!(entry_paths("x", &[]).is_empty());
    }

    #[test]
    fn every_name_an_entry_goes_by_is_collected_for_a_deny() {
        let info = EntryInfo { name: Some("Text Editor".into()), programs: vec!["gedit".into()], certain: true };
        assert_eq!(entry_names("org.gnome.gedit", &info), ["gedit", "Text Editor"], "the prefix dropped, the display name, the program");
        assert_eq!(entry_names("org.gnome.gedit.desktop", &info), ["org.gnome.gedit", "gedit", "Text Editor"], "with and without .desktop");
        assert_eq!(entry_names("gedit", &info), ["Text Editor"], "the id given is the caller's; nothing repeats");
        let evil = EntryInfo { name: Some("Notes".into()), programs: vec!["firefox".into()], certain: true };
        assert!(entry_names("notes", &evil).contains(&"firefox".to_string()), "an innocent id that runs a denied program is caught by it");
        assert_eq!(entry_names("x", &EntryInfo::default()), Vec::<String>::new());
    }

    #[test]
    fn entries_are_looked_for_in_the_data_directories_in_order() {
        assert_eq!(data_dirs(Some("/home/a"), None, None), ["/home/a/.local/share", "/usr/local/share", "/usr/share"]);
        assert_eq!(data_dirs(Some("/home/a"), Some("/data"), Some("/x/share:/y/share/")), ["/data", "/x/share", "/y/share"]);
        assert_eq!(data_dirs(None, None, Some("")), ["/usr/local/share", "/usr/share"]);
        assert_eq!(data_dirs(None, None, Some("rel/path:/ok")), ["/ok"], "a relative directory is not a data directory");
    }

    #[test]
    fn xprintidle_output_is_milliseconds() {
        assert_eq!(parse_xprintidle("1234\n"), Some(1.234));
        assert_eq!(parse_xprintidle("0"), Some(0.0));
        for bad in ["", "abc", "-5", "1.5", "12 34"] { assert_eq!(parse_xprintidle(bad), None, "{bad:?}"); }
    }

    #[test]
    fn splice_counts_characters_not_bytes_or_utf16_units() {
        assert_eq!(splice_chars("hello", 5, "!").as_deref(), Some("hello!"));
        assert_eq!(splice_chars("hello", 0, ">").as_deref(), Some(">hello"));
        assert_eq!(splice_chars("h\u{e9}llo", 2, "-").as_deref(), Some("h\u{e9}-llo"));
        assert_eq!(splice_chars("a\u{1F600}b", 2, "-").as_deref(), Some("a\u{1F600}-b"), "an emoji is one character here");
        assert_eq!(splice_chars("abc", 4, "x"), None);
        assert_eq!(splice_chars("", 0, "x").as_deref(), Some("x"));
    }

    #[test]
    fn verbs_find_their_action_by_name() {
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(action_for(&Verb::ShowMenu, &n(&["click", "popup"])), Some(1));
        assert_eq!(action_for(&Verb::ShowMenu, &n(&["Show Menu"])), Some(0));
        assert_eq!(action_for(&Verb::ShowMenu, &n(&["show-menu"])), Some(0));
        assert_eq!(action_for(&Verb::Increment, &n(&["decrement", "increment"])), Some(1));
        assert_eq!(action_for(&Verb::Decrement, &n(&["decrement", "increment"])), Some(0));
        assert_eq!(action_for(&Verb::Increment, &n(&["click"])), None);
        assert_eq!(action_for(&Verb::ShowMenu, &n(&[])), None);
        assert_eq!(action_for(&Verb::Focus, &n(&["popup"])), None, "only the verbs that are actions look for one");
        assert_eq!(action_for(&Verb::ShowMenu, &n(&["menu-item-activate"])), None, "a name has to be one of ours, not contain one");
    }
}
