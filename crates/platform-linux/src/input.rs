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

/// What a desktop entry says that a policy may use.
///
/// The display name is for a *deny* only (a person sees it, but an entry gives it to itself, so it is never an
/// allow identity). The `Exec=` line is never used to say *which* program runs (reading it cannot prove that:
/// unescaping, shell quoting, wrappers, repeated keys); it is only looked at for shapes that are obviously
/// uncertain, so that a launch under a policy can be refused on any doubt (`doubtful`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryInfo {
    /// `Name=`, the display name.
    pub name: Option<String>,
    /// What a launch would start is not certain: no `Type=Application`, no single `Exec=`, D-Bus activation
    /// (the command is not what runs), or a command line of a doubtful shape (see `exec_doubtful`).
    pub doubtful: bool,
}

/// Programs that run something else they are handed: shells, interpreters, starters, privilege and sandbox
/// wrappers, terminals. Compared by base name, lower case, without a trailing version (`python3.11`).
const WRAPPERS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "fish", "ksh", "csh", "tcsh", "ash", "busybox", "env", "python", "perl", "ruby", "node", "nodejs", "java", "php", "lua",
    "tclsh", "wish", "gtk-launch", "xdg-open", "gio", "flatpak", "snap", "sudo", "pkexec", "doas", "su", "nohup", "setsid", "systemd-run",
    "dbus-launch", "dbus-run-session", "bwrap", "firejail", "wine", "wine64", "appimage", "exec", "command", "time", "nice", "ionice", "timeout",
    "xargs", "script", "screen", "tmux", "xterm", "uxterm", "gnome-terminal", "konsole", "x-terminal-emulator", "kitty", "alacritty",
];

/// Whether an `Exec=` value has a shape we do not trust ourselves to read: a shell, an interpreter or another
/// wrapper as the program, a program that is an assignment or a field code, `-c`/`-S` style options, or any
/// shell syntax (`; & | ` $ \ < >`, a newline). Refuse on any doubt: it is a fail-closed check, not a parser.
pub fn exec_doubtful(exec: &str) -> bool {
    let e = exec.trim();
    if e.is_empty() || e.contains([';', '&', '|', '`', '$', '\\', '<', '>', '\n', '\r', '\0']) { return true; }
    // split into words, double quotes grouping; an unterminated quote is a doubt
    let (mut words, mut cur, mut quoted, mut any) = (vec![], String::new(), false, false);
    for c in e.chars() {
        match c {
            '"' => { quoted = !quoted; any = true; }
            c if c.is_whitespace() && !quoted => { if any || !cur.is_empty() { words.push(std::mem::take(&mut cur)); any = false; } }
            c => cur.push(c),
        }
    }
    if quoted { return true; }
    if any || !cur.is_empty() { words.push(cur); }
    let Some(first) = words.first() else { return true };
    if first.is_empty() || first.starts_with('%') || first.starts_with('-') || (first.contains('=') && !first.starts_with('/')) { return true; }
    let base = first.rsplit('/').next().unwrap_or(first).to_ascii_lowercase();
    let base = base.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    if WRAPPERS.contains(&base) { return true; }
    words.iter().skip(1).any(|w| matches!(w.as_str(), "-c" | "-S" | "-e") || w.starts_with("--split-string") || w.starts_with("--command"))
}

/// Read the `[Desktop Entry]` group of a desktop file: its `Name=`, and whether what it would start is doubtful.
/// Translated keys (`Name[de]=`), other groups (actions) and comments are ignored; the first `Name=` wins.
pub fn parse_desktop_entry(text: &str) -> EntryInfo {
    let mut info = EntryInfo::default();
    let mut in_main = false;
    let (mut execs, mut app_type, mut dbus) = (vec![], false, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') { in_main = line == "[Desktop Entry]"; continue; }
        if !in_main || line.starts_with('#') { continue; }
        let Some((key, value)) = line.split_once('=') else { continue };
        match key.trim() {
            "Name" if info.name.is_none() => info.name = Some(value.trim().to_string()).filter(|n| !n.is_empty() && !n.chars().any(char::is_control)),
            "Exec" => execs.push(value.trim().to_string()),
            "Type" => app_type = value.trim() == "Application",
            "DBusActivatable" => dbus = dbus || value.trim().eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    info.doubtful = !app_type || dbus || execs.len() != 1 || exec_doubtful(&execs[0]);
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

/// Every name a person sees for an entry, for a **deny** (an allow-list never accepts any of these but the id): its id with and without `.desktop`, the id without its
/// reverse-DNS prefix (`org.gnome.gedit` is `gedit`) and `Name=`. The id as given is left out (the caller has it).
pub fn entry_names(given: &str, info: &EntryInfo) -> Vec<String> {
    let stem = desktop_alias(given).unwrap_or_else(|| given.to_string());
    let mut v = vec![stem.clone()];
    if let Some(last) = stem.rsplit('.').next().filter(|l| stem.contains('.') && !l.is_empty()) { v.push(last.to_string()); }
    v.extend(info.name.clone());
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

    #[test]
    fn a_desktop_entry_gives_its_display_name_and_whether_its_command_is_doubtful() {
        let ok = "[Desktop Entry]\nType=Application\nName=Text Editor\nName[de]=Texteditor\nExec=gedit --new-window %U\nIcon=x\n[Desktop Action new]\nName=New\nExec=sh -c evil\n";
        assert_eq!(parse_desktop_entry(ok), EntryInfo { name: Some("Text Editor".into()), doubtful: false }, "the main group only, the untranslated name");
        let first = "[Desktop Entry]\nType=Application\nName=a\nName=b\nExec=prog";
        assert_eq!(parse_desktop_entry(first), EntryInfo { name: Some("a".into()), doubtful: false }, "the first Name wins");
        assert_eq!(parse_desktop_entry("[Desktop Entry]\nType=Application\nName = Spaced \nExec=p").name.as_deref(), Some("Spaced"));
        assert_eq!(parse_desktop_entry("[Desktop Entry]\nType=Application\nName=Bad\u{7}\nExec=p").name, None, "a control character is no name");
        // everything else about the entry that makes what starts uncertain
        for (why, text) in [
            ("nothing at all", ""),
            ("no group", "Type=Application\nName=x\nExec=prog"),
            ("no Exec", "[Desktop Entry]\nType=Application\nName=x"),
            ("no Type", "[Desktop Entry]\nName=x\nExec=prog"),
            ("a link", "[Desktop Entry]\nType=Link\nName=x\nExec=prog"),
            ("two Exec lines: which one wins is not ours to say", "[Desktop Entry]\nType=Application\nExec=one\nExec=two"),
            ("D-Bus activation does not run Exec", "[Desktop Entry]\nType=Application\nDBusActivatable=true\nExec=prog"),
            ("a shell", "[Desktop Entry]\nType=Application\nExec=sh -c firefox"),
        ] {
            assert!(parse_desktop_entry(text).doubtful, "{why}");
        }
        assert!(!parse_desktop_entry("[Desktop Entry]\nType=Application\nDBusActivatable=false\nExec=prog").doubtful);
        // an Exec in another group does not count
        assert!(parse_desktop_entry("[Desktop Entry]\nType=Application\n[Desktop Action a]\nExec=prog").doubtful);
    }

    #[test]
    fn command_lines_of_an_uncertain_shape_are_doubtful_and_ordinary_ones_are_not() {
        for line in [
            "firefox %u", "gedit --new-window %U", "/usr/bin/firefox %u", "\"/opt/My App/bin/myapp\" --x \"a b\" %F", "bin/relative-name %f", "./local-prog",
            "prog --class foo -new-instance", "gimp-2.10 %U", "code --unity-launch %F", "libreoffice --writer %U", "/opt/app/bin/app --profile=default %u",
            "Thunar --daemon", "shotwell %U", "nodes-editor", "javaws-viewer", "envision", "snapshot-tool %u",
        ] {
            assert!(!exec_doubtful(line), "ordinary: {line}");
        }
        for line in [
            // shells and interpreters
            "sh -c \"firefox\"", "/bin/bash -c 'exec firefox %u'", "sh script.sh", "/bin/sh", "bash script.sh", "zsh", "dash -c x", "python3 /opt/app/main.py", "python3.11 app.py", "perl x.pl",
            "node app.js", "java -jar app.jar", "php -r x",
            // env and wrappers
            "env FOO=1 prog", "env -u VAR prog", "env -S 'firefox --x'", "env -S\"firefox\"", "env --split-string=firefox", "/usr/bin/env prog", "env", "sudo prog", "pkexec prog",
            "nohup prog", "setsid prog", "systemd-run --user prog", "bwrap --ro-bind / / prog", "firejail prog", "flatpak run org.x.App", "snap run firefox", "gtk-launch other", "xdg-open https://x.org",
            "xterm -e prog", "gnome-terminal -- prog", "timeout 5 prog", "xargs prog", "wine app.exe",
            // option shapes
            "prog -c cmd", "prog -S x", "prog --split-string=x", "prog -e cmd", "prog --command=x",
            // shell syntax
            "prog; other", "prog && other", "prog || other", "prog | other", "prog & ", "prog `id`", "prog $(id)", "prog $HOME", "prog > out", "prog < in", "prog\\ arg", "prog\nother",
            // other shapes
            "", "   ", "%u", "FOO=bar prog", "\"unterminated prog", "\"\"", "-weird", "prog\0x",
        ] {
            assert!(exec_doubtful(line), "doubtful: {line:?}");
        }
    }

    #[test]
    fn every_name_an_entry_goes_by_is_collected_for_a_deny() {
        let named = |n: &str| EntryInfo { name: Some(n.into()), doubtful: false };
        let v = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        // (id as given, Name=, names a deny covers)
        for (given, name, deny) in [
            ("org.gnome.gedit", Some("Text Editor"), v(&["gedit", "Text Editor"])),
            ("org.gnome.gedit.desktop", Some("Text Editor"), v(&["org.gnome.gedit", "gedit", "Text Editor"])),
            ("gedit", Some("Text Editor"), v(&["Text Editor"])),
            ("gedit", Some("gedit"), v(&[])),
            ("gedit.desktop", None, v(&["gedit"])),
            ("notes", Some("Notes"), v(&["Notes"])),
            ("a.b", None, v(&["b"])),
            ("x", None, v(&[])),
        ] {
            let info = name.map_or(EntryInfo::default(), named);
            assert_eq!(entry_names(given, &info), deny, "deny names of {given}");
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
