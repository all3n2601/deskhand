//! Conformance suite: the same scenarios, written once, run against every backend (R5.1).
//!
//! A scenario is a function over a [`Backend`], which hands out fresh [`Subject`]s: an engine over the
//! backend's version of one fixture app (see `docs/conformance.md`). Scenarios only speak `Api`, so
//! nothing in them knows which operating system is underneath. A backend states what it supports in
//! [`Caps`]; a scenario then asserts the feature **works** when it is claimed and is refused with
//! `unsupported` when it is not. Nothing is skipped, so a gap is a line in the table, not a silence.
//!
//! No real app is touched: the backends here run over in-memory trees (`FakePlatform`, and the Linux and
//! Windows models over their mocks). A real backend adds a rig of its own; see [`rigs`].
use deskhand_core::{Api, ErrorCode, Policy};

pub mod rigs;
pub mod scenarios;

/// The name of the fixture app every rig exposes.
pub const APP: &str = "Fixture";

/// What a backend supports. Every field is asserted both ways by the scenarios.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// The tree shows `"true"`/`"false"` as the value of a check box.
    pub checkbox_state: bool,
    /// Pressing a toggle reads the new state back, so the outcome is `verified`.
    pub press_verified: bool,
    /// Pressing something with no action (a label) is refused (`unsupported`); where false, the backend
    /// accepts any press.
    pub refuses_inert_press: bool,
    /// `append_text` works and is verified by a read-back.
    pub append_text: bool,
    /// `set_value` works and is verified by a read-back.
    pub set_value: bool,
    /// `type_text` (text at the caret).
    pub type_text: bool,
    /// `press_key`.
    pub key: bool,
    /// `perform` (focus, scroll to visible, ...).
    pub perform: bool,
    /// A key chord is refused with `foreground_required` unless the app is in front (every chord on Windows,
    /// where input has no target but the foreground window; on macOS only `cmd` shortcuts). Where false, a
    /// plain key reaches an app in the background.
    pub key_needs_front: bool,
    /// The system's own chords (the Windows key, window switchers) are never sent: `unsupported`.
    pub system_chords_refused: bool,
    /// `launch_app`: start an app, or find it already running, and name it.
    pub launch: bool,
    /// `activate_app`: bring the app to the front and read the front back.
    pub activate: bool,
    /// Password fields are recognised: never read, never written.
    pub secure_fields: bool,
    /// Nodes carry `bounds`.
    pub bounds: bool,
    /// The compact view leaves out what is outside the window or scrolled out of a scroll area.
    pub offscreen_pruning: bool,
    /// An open sheet or popover narrows the compact view to itself.
    pub dialog_scoping: bool,
    // ---- wave3/windows ----
    /// `list_windows` and `manage_window`: an app's windows can be listed and changed, each change read back.
    pub window_management: bool,
    /// `fullscreen` and `exit_fullscreen` work, read back. Where false they are `unsupported` and change nothing (Windows has
    /// no operating-system full-screen state to ask for). Only meaningful with `window_management`.
    pub window_fullscreen: bool,
    /// `raise` puts the window in front of other apps' windows, so it needs its app in front: `foreground_required` with
    /// nothing written when it is not (as a key chord on Windows and X11). Where false, a raise stays inside the app and
    /// works from the background (macOS). Only meaningful with `window_management`.
    pub window_raise_needs_front: bool,
    // ---- end wave3/windows ----
    /// The backend watches the front while an action runs and for a moment after, so an app that comes forward late is
    /// reported (and counted) as a steal, handed back when the person has not touched the input, and left alone when they
    /// have (R5.2). Where false, nothing is watched and a late steal is not seen.
    pub focus_watch: bool,
    /// `ocr`: text read from a window's pixels (R2.6). See [`Ocr`].
    pub ocr: Ocr,
}

/// How far a backend's `ocr` has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ocr {
    /// No recogniser at all: `ocr` is `unsupported`, whatever is installed.
    Unsupported,
    /// A recogniser is in place and says so when it is missing (`unavailable`, with what to install), but the backend cannot
    /// yet take the picture of a window it reads: with the recogniser present `ocr` is `unsupported`, and says what is missing.
    NeedsWindowCapture,
    /// Text is read: each piece with its box in screen points, in reading order, duplicates merged, and `unavailable` with what
    /// to install when the recogniser is missing.
    Reads,
}

impl Caps {
    /// The capabilities as `(name, supported)` rows, for the table.
    pub fn rows(&self) -> [(&'static str, bool); 21] {
        [
            ("checkbox_state", self.checkbox_state),
            ("press_verified", self.press_verified),
            ("refuses_inert_press", self.refuses_inert_press),
            ("append_text", self.append_text),
            ("set_value", self.set_value),
            ("type_text", self.type_text),
            ("key", self.key),
            ("perform", self.perform),
            ("key_needs_front", self.key_needs_front),
            ("system_chords_refused", self.system_chords_refused),
            ("launch", self.launch),
            ("activate", self.activate),
            ("secure_fields", self.secure_fields),
            ("bounds", self.bounds),
            ("offscreen_pruning", self.offscreen_pruning),
            ("dialog_scoping", self.dialog_scoping),
            ("window_management", self.window_management), // wave3/windows
            ("window_fullscreen", self.window_fullscreen),
            ("window_raise_needs_front", self.window_raise_needs_front),
            ("focus_watch", self.focus_watch),
            ("ocr", self.ocr == Ocr::Reads),
        ]
    }
}

/// How a scenario wants its subject set up.
#[derive(Debug, Clone)]
pub struct Opts {
    pub policy: Policy,
    pub self_heal: bool,
    /// Make every write silently do nothing, so a read-back cannot match.
    pub lossy_writes: bool,
    /// Hand the front back after a steal (`--restore-focus`).
    pub restore_focus: bool,
    /// The recogniser `ocr` needs is not there (no `tesseract` on Linux, no OCR language on Windows).
    pub ocr_engine_missing: bool,
}

impl Default for Opts {
    fn default() -> Self { Self { policy: Policy::deny(vec![]), self_heal: false, lossy_writes: false, restore_focus: false, ocr_engine_missing: false } }
}

/// An engine over a backend's fixture, plus the two things a scenario needs to do to the app itself.
pub trait Subject: Api {
    /// The app inserts a static text "Banner" as the first child of the main window, so every id after it
    /// moves down by one.
    fn shift_ui(&mut self);
    /// The app opens a dialog "Confirm" (with an "OK" button) over the main window, in the backend's own
    /// terms: a sheet where the backend has the notion, otherwise just another window.
    fn open_dialog(&mut self);
    /// Another app comes to the front (the person switched), so the fixture app is in the background.
    fn put_in_background(&mut self);
    /// `after_ms` from now the fixture app comes to the front by itself (and, with `by_person`, the person touches the
    /// keyboard at that moment, so the change is theirs). `false` when the rig cannot stage that, which is the case where a
    /// backend has no focus watch to test.
    fn app_takes_the_front_later(&mut self, _after_ms: u64, _by_person: bool) -> bool { false }
    /// The app in front now, as the backend names it.
    fn front(&self) -> Option<String> { None }
    /// Put these texts in the fixture's window as the recogniser will see them: `(text, confidence, x, y, w, h)`, the box in points
    /// from the window's top left corner. `false` when the rig has no recogniser to feed.
    fn show_on_screen(&mut self, _words: &[(&str, f32, i32, i32, i32, i32)]) -> bool { false }
    /// What the last refusal said beyond its code (taken).
    fn detail(&mut self) -> Option<String> { None }
}

/// A backend under test.
pub trait Backend {
    fn name(&self) -> &'static str;
    fn caps(&self) -> Caps;
    /// A fresh subject: the fixture in its starting state.
    fn subject(&self, opts: Opts) -> Box<dyn Subject>;
}

/// `Ok` when a scenario holds, otherwise what was wrong.
pub type Check = Result<(), String>;

pub struct Scenario {
    pub name: &'static str,
    /// What the scenario asserts, for the report.
    pub claim: &'static str,
    pub run: fn(&dyn Backend) -> Check,
}

/// Turn an engine error into a scenario failure that says what was being done.
pub trait Must<T> {
    fn must(self, what: &str) -> Result<T, String>;
    /// The call must fail with exactly this code.
    fn must_fail(self, code: ErrorCode, what: &str) -> Check;
}

impl<T: std::fmt::Debug> Must<T> for Result<T, ErrorCode> {
    fn must(self, what: &str) -> Result<T, String> { self.map_err(|e| format!("{what}: failed with {e}")) }
    fn must_fail(self, code: ErrorCode, what: &str) -> Check {
        match self {
            Err(e) if e == code => Ok(()),
            Err(e) => Err(format!("{what}: expected {code}, got {e}")),
            Ok(v) => Err(format!("{what}: expected {code}, but it succeeded with {v:?}")),
        }
    }
}

/// Fail the scenario unless `cond`.
#[macro_export]
macro_rules! ensure {
    ($cond:expr, $($arg:tt)+) => { if !$cond { return Err(format!($($arg)+)); } };
}

/// Fail the scenario unless the two are equal.
#[macro_export]
macro_rules! ensure_eq {
    ($left:expr, $right:expr, $($arg:tt)+) => {{
        let (l, r) = (&$left, &$right);
        if l != r { return Err(format!("{}: expected {:?}, got {:?}", format!($($arg)+), r, l)); }
    }};
}

/// Run every scenario against `b`: `(scenario, result)` in order.
pub fn run_all(b: &dyn Backend) -> Vec<(&'static Scenario, Check)> {
    scenarios::ALL.iter().map(|s| (s, (s.run)(b))).collect()
}

/// A markdown results table: one row per scenario, one column per backend, then the capability table.
pub fn report(backends: &[&dyn Backend]) -> String {
    let results: Vec<_> = backends.iter().map(|b| run_all(*b)).collect();
    let mut out = String::from("| scenario |");
    for b in backends { out.push_str(&format!(" {} |", b.name())); }
    out.push_str("\n|---|");
    for _ in backends { out.push_str("---|"); }
    out.push('\n');
    for (i, s) in scenarios::ALL.iter().enumerate() {
        out.push_str(&format!("| {} |", s.name));
        for r in &results { out.push_str(if r[i].1.is_ok() { " pass |" } else { " FAIL |" }); }
        out.push('\n');
    }
    out.push_str("\n| capability |");
    for b in backends { out.push_str(&format!(" {} |", b.name())); }
    out.push_str("\n|---|");
    for _ in backends { out.push_str("---|"); }
    out.push('\n');
    for (i, (cap, _)) in backends[0].caps().rows().iter().enumerate() {
        out.push_str(&format!("| {cap} |"));
        for b in backends { out.push_str(if b.caps().rows()[i].1 { " yes |" } else { " unsupported |" }); }
        out.push('\n');
    }
    out
}
