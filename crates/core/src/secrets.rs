//! Secrets the agent can type without ever receiving the value (R4.5).
//!
//! The name travels on the action, the trace and the audit line. The value is loaded here, in the
//! engine process, from a vault file or (on macOS) the login keychain, handed to the platform for
//! the typing call, and overwritten when that call returns. A dry run checks the binding and does
//! not load anything.
//!
//! These are the only OS calls in the core: opening the vault file, and `security` with a fixed
//! argument list. Tests use memory or a temp file. They never run `security`.

use crate::{shown, ErrorCode, Outcome};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// A secret value. `Debug` and `Display` print `<secret>`. `Drop` overwrites the bytes.
pub struct Secret {
    bytes: Vec<u8>,
}

impl Secret {
    pub fn new(s: &str) -> Self { Self { bytes: s.as_bytes().to_vec() } }

    fn from_string(s: String) -> Self { Self { bytes: s.into_bytes() } }

    pub fn char_count(&self) -> usize { self.as_str().chars().count() }

    /// The value, for the platform that types it. Do not put this in a log, an error or an outcome.
    pub fn as_str(&self) -> &str { std::str::from_utf8(&self.bytes).unwrap_or("") }

    pub(crate) fn duplicate(&self) -> Self { Self { bytes: self.bytes.clone() } }

    pub(crate) fn appears_in(&self, hay: &str) -> bool {
        let s = self.as_str();
        !s.is_empty() && hay.contains(s)
    }

    fn wipe(&mut self) {
        wipe_bytes(&mut self.bytes);
        self.bytes.clear();
    }
}

impl Drop for Secret {
    fn drop(&mut self) { self.wipe(); }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("<secret>") }
}

impl std::fmt::Display for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("<secret>") }
}

/// Overwrite `s` so a dropped copy of a secret does not stay readable in the allocator.
pub fn wipe_string(s: &mut String) {
    // SAFETY: writing zero keeps the buffer valid UTF-8.
    unsafe {
        let v = s.as_mut_vec();
        for b in v.iter_mut() {
            std::ptr::write_volatile(b, 0);
        }
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
    s.clear();
}

fn wipe_bytes(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        // SAFETY: the byte is owned; the volatile write stops the compiler dropping the store.
        unsafe { std::ptr::write_volatile(b, 0); }
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

/// `name` matches `[A-Za-z0-9._-]{1,64}`. Anything else is refused before it can reach a command line.
pub fn valid_secret_name(name: &str) -> bool {
    let b = name.as_bytes();
    (1..=64).contains(&b.len()) && b.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// The argv of `security find-generic-password`, without the program name. `None` when `name` is not a
/// secret name: the command is never built for a name that could change the arguments.
pub fn keychain_argv(name: &str) -> Option<Vec<String>> {
    if !valid_secret_name(name) { return None; }
    Some(vec![
        "find-generic-password".into(),
        "-s".into(),
        "deskhand".into(),
        "-a".into(),
        name.into(),
        "-w".into(),
    ])
}

/// Whether a focused control may receive a secret: a SECURE text field only.
/// `subrole` is the accessibility subrole (`AXSecureTextField` marks a password field whose role is
/// a plain text field). A button, a list or a window is not.
pub fn accepts_secret(role: &str, subrole: Option<&str>) -> bool {
    // Only a secure text field: its value is never readable, so the agent cannot read the secret back with
    // `read_tree`, `read_text` or `find` afterwards. An ordinary text field shows what was typed in it.
    subrole == Some("AXSecureTextField") || role == "AXSecureTextField"
}

/// Whether a secret may be written as a secure field's whole value instead of typed at its caret.
///
/// macOS: a secure field ignores a write of its selected text, and key events posted to an app that is not in
/// front do not reach its field (measured on an `NSSecureTextField` in a window behind the front app: the keys
/// went out, the field stayed empty). Writing the field's value does reach it, without a key. That is the same as
/// typing at the caret only when the field is empty, which is judged from what can be read: a secure field's
/// value always reads empty, so the selection decides. `value_len` is the length of the value as it was read, counted
/// before the caller wipes its copy (`wipe_string` leaves a copy empty, so a wiped copy must never be what is judged). The caret must be at the start with nothing selected
/// (a field with text in it has its caret after that text). A field whose value is not settable, or whose value
/// or selection cannot be read, is not judged empty and is not written this way.
pub fn secret_as_value(role: &str, subrole: Option<&str>, value_len: Option<usize>, selection: Option<(usize, usize)>, settable: bool) -> bool {
    accepts_secret(role, subrole) && settable && value_len == Some(0) && selection == Some((0, 0))
}

/// Whether `bound` apps may receive a secret into an app known by `app_names`.
///
/// Exact names only (allowing is strict; only a deny folds). Every name the app goes by is checked, so a
/// binding written with the name a person uses also covers the process name. An empty binding allows
/// nothing. A name that contains a control character allows nothing.
pub fn binding_allows(bound: &[String], app_names: &[&str]) -> bool {
    if bound.is_empty() || app_names.is_empty() { return false; }
    if app_names.iter().copied().chain(bound.iter().map(String::as_str)).any(|n| n.chars().any(char::is_control)) {
        return false;
    }
    // EXACT names: allowing is strict (a spelling that merely folds to the same text, such as another case,
    // is a different app until the person writes it). Every name the app goes by is still checked, so a
    // binding written with the name a person uses also covers the process name.
    bound.iter().any(|b| app_names.iter().any(|n| b == n))
}

/// Mode `0600` and owned by the current user. Extra high bits (the file type) are ignored; any group
/// or other bit, or a different owner, refuses.
pub fn vault_mode_ok(mode: u32, owner: u32, current: u32) -> bool {
    owner == current && (mode & 0o777) == 0o600
}

/// Where values come from. Bindings are separate: a dry run reads them and not the values.
pub struct Secrets {
    bindings: HashMap<String, Vec<String>>,
    memory: HashMap<String, Secret>,
    file: Option<PathBuf>,
    keychain: bool,
    /// How many times a value was loaded. A dry run leaves this at zero.
    loads: AtomicU32,
}

impl Secrets {
    pub fn none() -> Self { Self { bindings: HashMap::new(), memory: HashMap::new(), file: None, keychain: false, loads: AtomicU32::new(0) } }

    /// Test and injected values. No file, no keychain.
    pub fn memory(bindings: Vec<(String, Vec<String>)>, values: Vec<(String, String)>) -> Self {
        let mut s = Self::none();
        for (n, apps) in bindings { s.bindings.insert(n, apps); }
        for (n, v) in values { s.memory.insert(n, Secret::new(&v)); }
        s
    }

    /// What `deskhand mcp` / `daemon` was started with. A file, when set, is the only source (no
    /// keychain fall-through). The keychain is used only when there is no file and `keychain` is set.
    pub fn configured(file: Option<&str>, bindings: Vec<(String, Vec<String>)>, keychain: bool) -> Self {
        let mut s = Self::none();
        for (n, apps) in bindings { s.bindings.insert(n, apps); }
        s.file = file.map(PathBuf::from);
        s.keychain = keychain && s.file.is_none();
        s
    }

    pub fn loads(&self) -> u32 { self.loads.load(Ordering::Relaxed) }

    pub(crate) fn bound_apps(&self, name: &str) -> Option<&[String]> {
        self.bindings.get(name).map(Vec::as_slice)
    }

    pub(crate) fn load(&self, name: &str) -> Result<Secret, ErrorCode> {
        if let Some(s) = self.memory.get(name) {
            self.loads.fetch_add(1, Ordering::Relaxed);
            return Ok(s.duplicate());
        }
        if let Some(path) = &self.file {
            let s = read_vault(path, name)?;
            self.loads.fetch_add(1, Ordering::Relaxed);
            return Ok(s);
        }
        if self.keychain {
            let s = read_keychain(name)?;
            self.loads.fetch_add(1, Ordering::Relaxed);
            return Ok(s);
        }
        Err(ErrorCode::Unsupported)
    }

    /// A line for an error. Never the value, never the file's contents.
    pub(crate) fn failure(&self, name: &str, err: ErrorCode) -> String {
        match err {
            ErrorCode::PermissionDenied => "the secrets file must be mode 0600 and owned by the current user".into(),
            ErrorCode::InvalidInput => "the secrets file must be a JSON object whose values are strings, and the secret must not be empty".into(),
            ErrorCode::NotFound => format!("secret {name} is not in the configured store"),
            ErrorCode::Unavailable => "the secrets file or the keychain could not be read".into(),
            ErrorCode::Unsupported => "no secrets file is configured, and this platform has no keychain reader".into(),
            _ => format!("secret {name} could not be loaded"),
        }
    }
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Secrets")
            .field("bindings", &self.bindings.keys().collect::<Vec<_>>())
            .field("stored", &self.memory.len())
            .field("file", &self.file)
            .field("keychain", &self.keychain)
            .finish()
    }
}

/// Refuse to start when the vault file is missing, a symlink, or not mode 0600 owned by this user.
pub fn check_secrets_file(path: &Path) -> Result<(), String> {
    match inspect_vault(path) {
        Ok(()) => Ok(()),
        Err(ErrorCode::NotFound) => Err(format!("secrets file {} does not exist", path.display())),
        Err(ErrorCode::PermissionDenied) => Err(format!("secrets file {} must be mode 0600 and owned by the current user", path.display())),
        Err(ErrorCode::InvalidInput) => Err(format!("secrets file {} must be a regular file, not a symlink or a directory", path.display())),
        Err(ErrorCode::Unsupported) => Err("a secrets file is refused here: its mode cannot be checked as 0600".into()),
        Err(_) => Err(format!("secrets file {} could not be opened", path.display())),
    }
}

fn inspect_vault(path: &Path) -> Result<(), ErrorCode> {
    let _ = open_vault(path)?;
    Ok(())
}

/// Replace a platform outcome with the only sentence a secret action may return.
/// Platform text, diffs and undo records are wiped: they are where a value would leak.
pub(crate) fn seal_outcome(app: &str, name: &str, n: usize, mut o: Outcome, secret: &Secret) -> Outcome {
    let note = if o.summary == "not read back" { "; not read back" } else { "" };
    o.verified = o.summary == "verified";
    if o.summary != "verified" && o.summary != "not read back" && o.summary != "unverified" {
        wipe_string(&mut o.summary);
    }
    o.summary = format!("typed secret {name} ({n} characters) into {}{note}", shown(app));
    if let Some(s) = o.before.as_mut() { wipe_string(s); }
    if let Some(s) = o.after.as_mut() { wipe_string(s); }
    o.before = None;
    o.after = None;
    if let Some(mut rec) = o.undo.take() {
        wipe_string(&mut rec.before);
        wipe_string(&mut rec.after);
        wipe_string(&mut rec.title);
    }
    if o.delivery.as_ref().is_some_and(|d| secret.appears_in(d) || d.contains('\n')) {
        if let Some(d) = o.delivery.as_mut() { wipe_string(d); }
        o.delivery = Some("event".into());
    }
    // the canonical sentence is the only text kept; a value that happens to be a word of it is the
    // name or the boilerplate, which the caller already knew
    let _ = secret;
    o
}

#[cfg(unix)]
fn o_nofollow() -> i32 {
    #[cfg(target_os = "linux")]
    { 0x20000 }
    #[cfg(target_os = "macos")]
    { 0x0100 }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    { 0 }
}

#[cfg(unix)]
pub(crate) fn current_uid() -> u32 {
    extern "C" { fn getuid() -> u32; }
    // SAFETY: getuid is specified to be async-signal-safe and to take no arguments.
    unsafe { getuid() }
}

#[cfg(unix)]
fn open_vault(path: &Path) -> Result<std::fs::File, ErrorCode> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    if o_nofollow() != 0 { opts.custom_flags(o_nofollow()); }
    let file = match opts.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ErrorCode::NotFound),
        // O_NOFOLLOW fails with ELOOP (a symlink) or, on some versions, EMLINK / "too many levels"
        Err(e) if e.raw_os_error() == Some(62) || e.raw_os_error() == Some(40) => return Err(ErrorCode::InvalidInput),
        Err(_) => return Err(ErrorCode::Unavailable),
    };
    let meta = file.metadata().map_err(|_| ErrorCode::Unavailable)?;
    if !meta.is_file() { return Err(ErrorCode::InvalidInput); }
    if !vault_mode_ok(meta.mode(), meta.uid(), current_uid()) { return Err(ErrorCode::PermissionDenied); }
    Ok(file)
}

#[cfg(not(unix))]
fn open_vault(_path: &Path) -> Result<std::fs::File, ErrorCode> { Err(ErrorCode::Unsupported) }

fn read_vault(path: &Path, name: &str) -> Result<Secret, ErrorCode> {
    let mut file = open_vault(path)?;
    let mut bytes = Vec::new();
    use std::io::Read;
    if file.read_to_end(&mut bytes).is_err() {
        wipe_bytes(&mut bytes);
        return Err(ErrorCode::Unavailable);
    }
    let parsed = serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes);
    wipe_bytes(&mut bytes);
    let map = parsed.map_err(|_| ErrorCode::InvalidInput)?;
    take_named(map, name)
}

fn take_named(map: serde_json::Map<String, serde_json::Value>, name: &str) -> Result<Secret, ErrorCode> {
    let mut found = None;
    let mut bad = false;
    for (k, v) in map {
        let mut s = match v {
            serde_json::Value::String(s) => s,
            _ => { bad = true; continue; }
        };
        if !bad && k == name {
            if s.is_empty() { bad = true; wipe_string(&mut s); }
            else { found = Some(Secret::from_string(s)); }
        } else {
            wipe_string(&mut s);
        }
    }
    if bad { return Err(ErrorCode::InvalidInput); }
    found.ok_or(ErrorCode::NotFound)
}

#[cfg(target_os = "macos")]
fn read_keychain(name: &str) -> Result<Secret, ErrorCode> {
    let argv = keychain_argv(name).ok_or(ErrorCode::InvalidInput)?;
    let out = std::process::Command::new("security")
        .args(&argv)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(|_| ErrorCode::Unavailable)?;
    let mut stdout = out.stdout;
    // stderr is discarded above: it is not a place a password should be, and it is not returned
    if !out.status.success() {
        wipe_bytes(&mut stdout);
        return Err(ErrorCode::NotFound);
    }
    if stdout.last() == Some(&b'\n') { stdout.pop(); }
    if stdout.last() == Some(&b'\r') { stdout.pop(); }
    if stdout.is_empty() || std::str::from_utf8(&stdout).is_err() {
        wipe_bytes(&mut stdout);
        return Err(ErrorCode::InvalidInput);
    }
    Ok(Secret { bytes: stdout })
}

#[cfg(not(target_os = "macos"))]
fn read_keychain(_name: &str) -> Result<Secret, ErrorCode> { Err(ErrorCode::Unsupported) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, ErrorCode, FakePlatform, Hub, ManualClock, MemoryLog, PlanVerdict, Platform, Policy};

    fn names<'a>(v: &'a [&'a str]) -> Vec<&'a str> { v.to_vec() }

    #[test]
    fn secret_names_are_a_short_safe_token() {
        let long = "a".repeat(64);
        let too = "a".repeat(65);
        let cases = [
            ("a", true), ("Z", true), ("github.token", true), ("A_1-b", true), ("-", true), (".hidden", true),
            ("a.b_c-d", true), (long.as_str(), true),
            ("", false), (too.as_str(), false), ("has space", false), ("semi;", false), ("../x", false),
            ("café", false), ("a/b", false), ("a=b", false), ("$(x)", false), ("a\nb", false), ("a\0b", false),
            ("quote'", false), ("star*", false),
        ];
        for (n, ok) in cases {
            assert_eq!(valid_secret_name(n), ok, "{n:?}");
            assert_eq!(keychain_argv(n).is_some(), ok, "{n:?}");
        }
    }

    #[test]
    fn keychain_argv_is_fixed_and_the_name_is_one_argument() {
        let v = keychain_argv("github.token").unwrap();
        assert_eq!(v, ["find-generic-password", "-s", "deskhand", "-a", "github.token", "-w"]);
        assert!(keychain_argv("a;rm").is_none());
        assert!(keychain_argv("-w").is_some(), "a name that looks like a flag is still one argv element, after -a");
        let flagged = keychain_argv("-w").unwrap();
        assert_eq!(flagged[4], "-w");
        assert_eq!(flagged.len(), 6);
    }

    #[test]
    fn a_secure_field_takes_the_secret_as_its_value_only_when_it_is_empty_with_the_caret_at_its_start() {
        // (role, subrole, length of the value as read, selection, value settable) -> may the secret be written as the value
        type Case<'a> = (&'a str, Option<&'a str>, Option<usize>, Option<(usize, usize)>, bool, bool);
        let cases: &[Case] = &[
            ("AXTextField", Some("AXSecureTextField"), Some(0), Some((0, 0)), true, true),
            ("AXSecureTextField", None, Some(0), Some((0, 0)), true, true),
            // caret after something typed: the field holds text that a write of the value would replace
            ("AXTextField", Some("AXSecureTextField"), Some(0), Some((3, 0)), true, false),
            // a selection, even from the start, would be replaced in part only by typing
            ("AXTextField", Some("AXSecureTextField"), Some(0), Some((0, 2)), true, false),
            // a value that reads as something (bullets, or a field that shows it): not empty
            ("AXTextField", Some("AXSecureTextField"), Some(2), Some((0, 0)), true, false),
            // nothing read, no selection read, or the value not settable: not judged empty, so not written
            ("AXTextField", Some("AXSecureTextField"), None, Some((0, 0)), true, false),
            ("AXTextField", Some("AXSecureTextField"), Some(0), None, true, false),
            ("AXTextField", Some("AXSecureTextField"), Some(0), Some((0, 0)), false, false),
            // never an ordinary text field: its value is readable
            ("AXTextField", None, Some(0), Some((0, 0)), true, false),
            ("AXTextArea", None, Some(0), Some((0, 0)), true, false),
        ];
        for (role, sub, len, sel, settable, ok) in cases {
            assert_eq!(secret_as_value(role, *sub, *len, *sel, *settable), *ok, "{role} {sub:?} {len:?} {sel:?} settable {settable}");
        }
    }

    #[test]
    fn the_empty_judgement_is_made_on_the_value_as_read_not_on_a_wiped_copy() {
        // the caller wipes its copy of the field's value as soon as it has used it; what the judgement takes is the length
        // counted when the value was read, so a field that read as two bullets is never judged empty afterwards
        let mut read = String::from("\u{2022}\u{2022}");
        let len = Some(read.chars().count());
        wipe_string(&mut read);
        assert!(!secret_as_value("AXTextField", Some("AXSecureTextField"), len, Some((0, 0)), true));
        // a wipe leaves the copy empty: judged on the copy, a field that read as bullets would pass as empty
        assert_eq!(read, "", "the wiped copy reads empty");
    }

    #[test]
    fn a_binding_is_exact_unlike_a_deny_and_fails_closed() {
        let cases: &[(&[&str], &[&str], bool)] = &[
            (&["TextEdit"], &["TextEdit"], true),
            (&["TextEdit"], &["textedit"], false),
            (&["TextEdit"], &["TEXTEDIT"], false),
            (&["TextEdit"], &["TextEdit.app"], false),
            (&["TextEdit"], &[" TextEdit "], false),
            (&["Mail.app"], &["mail"], false),
            (&["TextEdit"], &["TextEdit2"], false),
            (&["TextEdit"], &["Edit"], false),
            (&["Mail"], &["textedit", "TextEdit"], false),
            (&["Microsoft Teams"], &["MSTeams", "Microsoft Teams"], true),
            (&["Café"], &["cafe"], false),
            (&["textedit"], &["TextEdit"], false),
            (&["TextEdit"], &["TextEdit.app"], false),
            (&[], &["TextEdit"], false),
            (&["TextEdit"], &[], false),
            (&["TextEdit"], &["Text\u{0000}Edit"], false),
            (&["Notes"], &["Notes", "notes.app"], true),
        ];
        for (bound, apps, ok) in cases {
            let b: Vec<String> = bound.iter().map(|s| (*s).to_string()).collect();
            assert_eq!(binding_allows(&b, &names(apps)), *ok, "bound {bound:?} apps {apps:?}");
        }
    }

    #[test]
    fn vault_mode_is_exactly_0600_owned_by_the_current_user() {
        let cases = [
            (0o600, 501, 501, true),
            (0o100600, 501, 501, true),
            (0o600, 501, 502, false),
            (0o644, 501, 501, false),
            (0o640, 501, 501, false),
            (0o700, 501, 501, false),
            (0o400, 501, 501, false),
            (0o606, 501, 501, false),
            (0o6000, 501, 501, false),
            (0o000, 0, 0, false),
        ];
        for (mode, owner, current, ok) in cases {
            assert_eq!(vault_mode_ok(mode, owner, current), ok, "mode {mode:o} owner {owner} current {current}");
        }
    }

    #[test]
    fn the_wrapper_prints_a_placeholder_and_drop_overwrites() {
        let mut s = Secret::new("vault-fixture-value-1");
        assert_eq!(format!("{s:?}"), "<secret>");
        assert_eq!(format!("{s}"), "<secret>");
        assert!(!format!("{s:?} {s}").contains("fixture-value"));
        assert_eq!(s.char_count(), "vault-fixture-value-1".chars().count());
        s.wipe();
        assert!(s.bytes.iter().all(|b| *b == 0));
        assert!(!s.as_str().contains("fixture-value"));
        let held = Secret::new("vault-fixture-value-1");
        drop(held);
    }

    #[test]
    fn only_a_secure_field_accepts_a_secret_because_any_other_shows_what_was_typed() {
        let cases = [
            ("AXTextField", None, false),
            ("AXTextArea", None, false),
            ("AXComboBox", None, false),
            ("AXSearchField", None, false),
            ("AXSecureTextField", None, true),
            ("AXTextField", Some("AXSecureTextField"), true),
            ("AXButton", None, false),
            ("AXStaticText", None, false),
            ("AXWindow", None, false),
            ("AXList", None, false),
            ("", None, false),
            ("AXCheckBox", None, false),
        ];
        for (role, sub, ok) in cases {
            assert_eq!(accepts_secret(role, sub), ok, "{role} {sub:?}");
        }
    }

    #[test]
    fn a_platform_outcome_cannot_carry_the_value_out() {
        let secret = Secret::new("vault-fixture-value-1");
        let leaked = Outcome::new("the field now holds vault-fixture-value-1", true)
            .with_diff("before vault-fixture-value-1", "after vault-fixture-value-1")
            .with_undo(crate::UndoRecord::new("0.1", "AXTextField", "Password", "old", "vault-fixture-value-1"))
            .with_delivery("ax vault-fixture-value-1");
        let o = seal_outcome("TextEdit", "vault", secret.char_count(), leaked, &secret);
        let blob = format!("{} {:?} {:?} {:?}", o.summary, o.before, o.after, o.delivery);
        assert!(!blob.contains("fixture-value"), "{blob}");
        assert!(o.undo.is_none());
        assert!(o.summary.starts_with("typed secret vault ("));
        assert!(o.summary.contains("into TextEdit"));
        assert!(!o.verified, "a summary that is not the token `verified` is not trusted");
        let clean = Outcome::new("verified", false).with_delivery("ax");
        let o = seal_outcome("Safari", "github", 4, clean, &secret);
        assert!(o.verified && o.summary.contains("into Safari") && !o.summary.contains("fixture-value"));
        let hidden = Outcome::new("not read back", true);
        let o = seal_outcome("Safari", "github", 4, hidden, &secret);
        assert!(!o.verified && o.summary.contains("not read back"));
    }

    fn engine_with(secret: &str) -> Engine<FakePlatform> {
        let secrets = Secrets::memory(
            vec![("vault".into(), vec!["TextEdit".into()]), ("other".into(), vec!["Notes".into()])],
            vec![("vault".into(), secret.into()), ("other".into(), "other-fixture-value-2".into())],
        );
        let p = FakePlatform::new("TextEdit").with_alias("TextEdit.app");
        p.set_focus("AXSecureTextField", true); // only a secure field takes a secret
        Engine::new(p, Policy::deny(vec![])).with_secrets(secrets)
    }

    fn blob_of(parts: &[String]) -> String { parts.join("\n") }

    #[test]
    fn the_value_never_appears_in_the_outcome_the_error_the_audit_the_plan_or_the_metrics() {
        let secret = "vault-fixture-value-1";
        let mut e = engine_with(secret);
        let action = crate::Action::TypeSecret { name: "vault".into() };
        let plan = e.plan("TextEdit", &action).unwrap();
        assert_eq!(plan.verdict, PlanVerdict::Would);
        assert!(plan.render().contains("would type secret vault into TextEdit"));
        assert!(plan.render().contains("binding allows"));
        assert_eq!(e.secret_loads(), 0, "a dry run must not load the secret");
        let o = e.act("TextEdit", &action).unwrap();
        assert!(o.summary.starts_with("typed secret vault ("));
        assert!(o.summary.contains("into TextEdit"));
        assert!(!o.verified && o.summary.contains("not read back"), "a secure field exposes no value to check");
        assert!(o.before.is_none() && o.after.is_none() && o.undo.is_none());
        let err_bad = e.act("TextEdit", &crate::Action::TypeSecret { name: "nope".into() }).unwrap_err();
        let detail = e.take_detail().unwrap_or_default();
        let err_app = e.act("Mail", &action).unwrap_err();
        let detail_app = e.take_detail().unwrap_or_default();
        let metrics = serde_json::to_string(&e.metrics_now()).unwrap();
        // the secure field exposes no value, so the document's text is untouched and the tree holds no copy
        let tree_text = format!("{:?}", e.platform.tree("TextEdit").unwrap());
        assert!(!tree_text.contains(secret));
        let parts = vec![
            o.summary.clone(), format!("{o:?}"), plan.render(), format!("{plan:?}"),
            err_bad.to_string(), detail, err_app.to_string(), detail_app, metrics,
        ];
        let blob = blob_of(&parts);
        assert!(!blob.contains(secret), "secret leaked ({} bytes of output)", blob.len());
        assert!(!blob.contains("other-fixture-value-2"), "a different secret leaked");
    }

    #[test]
    fn an_unbound_secret_is_refused_before_it_is_loaded_and_a_different_spelling_is_not_allowed() {
        let mut e = engine_with("vault-fixture-value-1");
        let action = crate::Action::TypeSecret { name: "vault".into() };
        let p = e.plan("textedit", &action).unwrap();
        assert_eq!(p.verdict, PlanVerdict::Refused, "allowing is strict: textedit is not TextEdit");
        let p = e.plan("TextEdit", &action).unwrap();
        assert_eq!(p.verdict, PlanVerdict::Would);
        let p = e.plan("Notes", &action).unwrap();
        assert_eq!(p.verdict, PlanVerdict::Refused);
        assert_eq!(p.code.as_deref(), Some("policy_blocked"));
        assert!(p.render().contains("not bound"));
        assert_eq!(e.act("Notes", &action).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.secret_loads(), 0);
        let p = e.plan("TextEdit", &crate::Action::TypeSecret { name: "no-such".into() }).unwrap();
        assert_eq!(p.code.as_deref(), Some("policy_blocked"));
        assert!(p.render().contains("no binding"));
        let bad = crate::Action::TypeSecret { name: "has space".into() };
        assert_eq!(e.plan("TextEdit", &bad).unwrap().code.as_deref(), Some("invalid_input"));
        assert_eq!(e.act("TextEdit", &bad).unwrap_err(), ErrorCode::InvalidInput);
    }

    #[test]
    fn a_button_is_refused_and_a_secure_field_is_not_read_back() {
        let secret = "vault-fixture-value-1";
        let mut e = engine_with(secret);
        e.platform.set_focus("AXButton", false);
        let err = e.act("TextEdit", &crate::Action::TypeSecret { name: "vault".into() }).unwrap_err();
        assert_eq!(err, ErrorCode::Unsupported);
        let detail = e.take_detail().unwrap_or_default();
        assert!(!detail.contains(secret) && !format!("{err}").contains(secret));
        e.platform.set_focus("AXSecureTextField", true);
        let o = e.act("TextEdit", &crate::Action::TypeSecret { name: "vault".into() }).unwrap();
        assert!(o.summary.contains("not read back"), "{}", o.summary);
        assert!(!o.verified);
        assert!(!o.summary.contains(secret));
        let area = e.platform.tree("TextEdit").unwrap().find_first_role("AXTextArea").and_then(|n| n.value.clone()).unwrap_or_default();
        assert!(!area.contains(secret), "a secure field must not write the value into the readable tree");
    }

    #[test]
    fn the_audit_log_and_a_traced_act_hold_the_name_and_not_the_value() {
        let secret = "vault-fixture-value-1";
        let secrets = Secrets::memory(vec![("vault".into(), vec!["TextEdit".into()])], vec![("vault".into(), secret.into())]);
        let fp = FakePlatform::new("TextEdit");
        fp.set_focus("AXSecureTextField", true);
        let engine = Engine::new(fp, Policy::deny(vec![])).with_secrets(secrets);
        let log = MemoryLog::new();
        let mut hub = Hub::new(engine, Box::new(ManualClock::new(0)), Box::new(log.clone()));
        let sid = hub.open_session("agent", Policy::deny(vec![])).unwrap();
        hub.lease(&sid, "TextEdit", None).unwrap();
        let action = crate::Action::TypeSecret { name: "vault".into() };
        let plan = hub.plan(&sid, "TextEdit", &action).unwrap();
        let o = hub.act(&sid, "TextEdit", &action).unwrap();
        let records = log.records();
        let audit = format!("{records:?}");
        assert!(audit.contains("type_secret vault"), "{audit}");
        assert!(!audit.contains(secret), "audit leaked ({} bytes)", audit.len());
        assert!(!plan.render().contains(secret));
        assert!(!format!("{o:?}").contains(secret));
    }

    #[test]
    fn a_tainted_session_cannot_type_a_secret_into_another_app() {
        use crate::{FakeDesktop, TaintConfig, TaintMode};
        let secure = |n: &str| { let p = FakePlatform::new(n); p.set_focus("AXSecureTextField", true); p };
        let desk = FakeDesktop::new().with("Mail", secure("Mail")).with("Terminal", secure("Terminal"));
        let secrets = Secrets::memory(
            vec![("vault".into(), vec!["Terminal".into(), "Mail".into()])],
            vec![("vault".into(), "vault-fixture-value-1".into())],
        );
        let mut e = Engine::new(desk, Policy::deny(vec![]))
            .with_taint(TaintConfig { mode: TaintMode::Enforce, ..TaintConfig::default() })
            .with_secrets(secrets);
        e.tree("Mail").unwrap();
        assert_eq!(e.act("Terminal", &crate::Action::TypeSecret { name: "vault".into() }).unwrap_err(), ErrorCode::Tainted);
        assert_eq!(e.secret_loads(), 0, "a tainted refusal does not load the secret");
        let o = e.act("Mail", &crate::Action::TypeSecret { name: "vault".into() }).unwrap();
        assert!(!format!("{o:?}").contains("vault-fixture-value-1"));
        let plan = e.plan("Terminal", &crate::Action::TypeSecret { name: "vault".into() }).unwrap();
        assert_eq!(plan.code.as_deref(), Some("tainted"));
        assert!(!plan.render().contains("vault-fixture-value-1"));
    }

    #[test]
    fn a_helper_whose_alias_is_the_bound_outer_app_does_not_receive_its_secret() {
        // `Zen Helper` runs inside `Zen.app`: Zen is an alias of the helper but not its own name
        let secrets = Secrets::memory(vec![("vault".into(), vec!["Zen".into()])], vec![("vault".into(), "vault-fixture-value-1".into())]);
        let p = FakePlatform::new("Zen Helper").with_alias("Zen").with_own_name("Zen Helper");
        p.set_focus("AXSecureTextField", true);
        let mut e = Engine::new(p, Policy::deny(vec![])).with_secrets(secrets);
        assert_eq!(e.act("Zen Helper", &crate::Action::TypeSecret { name: "vault".into() }).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.secret_loads(), 0);
    }

    #[test]
    fn a_world_readable_vault_is_refused_and_a_private_one_types_without_echoing() {
        let dir = std::env::temp_dir().join(format!("dh-secrets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vault.json");
        std::fs::write(&path, r#"{"vault":"vault-fixture-value-1","other":"other-fixture-value-2"}"#).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(check_secrets_file(&path).is_err());
            let secrets = Secrets::configured(Some(path.to_str().unwrap()), vec![("vault".into(), vec!["TextEdit".into()])], false);
            let fp = FakePlatform::new("TextEdit");
            fp.set_focus("AXSecureTextField", true);
            let mut e = Engine::new(fp, Policy::deny(vec![])).with_secrets(secrets);
            assert_eq!(e.act("TextEdit", &crate::Action::TypeSecret { name: "vault".into() }).unwrap_err(), ErrorCode::PermissionDenied);
            assert_eq!(e.secret_loads(), 0, "a refused file is not a successful load");
            let detail = e.take_detail().unwrap_or_default();
            assert!(!detail.contains("fixture-value") && !detail.contains("other-secret"));
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(check_secrets_file(&path).is_ok());
            let o = e.act("TextEdit", &crate::Action::TypeSecret { name: "vault".into() }).unwrap();
            assert!(!o.summary.contains("fixture-value") && !format!("{o:?}").contains("other-secret"));
            let link = dir.join("link.json");
            let _ = std::os::unix::fs::symlink(&path, &link);
            assert!(check_secrets_file(&link).is_err(), "a symlink is refused even when its target is 0600");
        }
        #[cfg(not(unix))]
        {
            assert!(check_secrets_file(&path).is_err());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
