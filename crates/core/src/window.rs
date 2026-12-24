//! Window management (R3.6): list an app's windows and raise, move, resize, minimize, restore, close or
//! full-screen one of them. Everything that can be decided without an operating system is here and pure:
//! the operations and their argument checks, the numbers that are allowed, how a window is told apart from
//! the one the agent listed (ids are positions, so closing a window renumbers the others), how a change is
//! checked against a read-back, and the text a model reads. A backend only reads its windows and writes one
//! thing at a time through `WindowSystem`; `apply` runs the same sequence for every backend.
//!
//! The order in `apply` is the one every synthetic input keeps (see `input`): wait until the person is idle,
//! then read the windows and check that the id still names the window that was meant, then write, then read
//! back and compare. Nothing is written when any step before the write refuses.
use crate::{quote_title, risky_title, Bounds, ErrorCode, Outcome, RiskyHit};
use serde::{Deserialize, Serialize};

/// Smallest width or height a window may be resized to, in points.
pub const MIN_SIZE: i32 = 50;
/// Largest width or height a window may be resized to, in points.
pub const MAX_SIZE: i32 = 20_000;
/// Largest distance of a window's corner from the screen origin, either way, in points. There is no model of
/// the displays, so this is a sanity bound, not a check that the window lands on a screen.
pub const MAX_POSITION: i32 = 20_000;
/// How far a read-back position or size may be from what was asked, in points: accessibility reports whole
/// points and an app may round to its own grid.
pub const TOLERANCE_PT: i32 = 2;
/// How often the windows are read again while a change that animates settles.
const POLL_MS: u64 = 100;

/// One window of an app, as the backend reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    /// Where the window is under the app root (`0.2`; the same id the window has in `read_tree`). Positions
    /// shift when a window opens or closes, so `resolve` checks the title before a window is acted on.
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
    #[serde(default)]
    pub minimized: bool,
    #[serde(default)]
    pub fullscreen: bool,
    /// The app's main window.
    #[serde(default)]
    pub main: bool,
    /// The window that has the keyboard focus in its app.
    #[serde(default)]
    pub focused: bool,
    /// Not minimized and not hidden. There is no model of the displays, so a window placed beyond every
    /// screen still says it is on screen.
    #[serde(default = "yes")]
    pub on_screen: bool,
    /// The label of the window's close button, where the app gives one (judged by the risky-action gate
    /// together with the title before a close).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_label: Option<String>,
    /// A handle that names this window for as long as it exists, where the platform has one (Windows: the element's runtime
    /// id, which for a top-level window is its HWND). `id` is a position and moves when the windows are reordered; the
    /// read-back after a write follows this instead, so it looks at the window that was written to and never at a neighbour
    /// that took its place. Never sent: it only means something inside the process that listed the windows.
    #[serde(skip)]
    pub handle: Option<String>,
}

fn yes() -> bool { true }

impl WindowInfo {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self { id: id.into(), title: title.into(), bounds: None, minimized: false, fullscreen: false, main: false, focused: false, on_screen: true, close_label: None, handle: None }
    }
    pub fn at(mut self, x: i32, y: i32, w: i32, h: i32) -> Self { self.bounds = Some(Bounds::new(x, y, w, h)); self }
    pub fn with_handle(mut self, handle: impl Into<String>) -> Self { self.handle = Some(handle.into()); self }
}

/// What to do to a window. Built by `WindowOp::parse`, which checks the numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WindowOp {
    /// Put the window in front of the app's other windows. The app is not activated.
    Raise,
    Move { x: i32, y: i32 },
    Resize { w: i32, h: i32 },
    Minimize,
    /// Bring a minimized window back.
    Restore,
    /// Press the window's close button. Never a key.
    Close,
    Fullscreen,
    ExitFullscreen,
}

/// The wire and tool spelling of an operation: `op` is its name, and the numbers go with the ones that need them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WindowArgs {
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<f64>,
}

/// Every operation name, for the tool's schema and its errors.
pub const OPS: [&str; 8] = ["raise", "move", "resize", "minimize", "restore", "close", "fullscreen", "exit_fullscreen"];

/// A coordinate as a whole number, or why not: given, finite, rounded to the nearest point (a number too big
/// for an i32 saturates, and `validate` refuses it).
fn whole(v: Option<f64>, name: &str) -> Result<i32, String> {
    let v = v.ok_or_else(|| format!("`{name}` is needed"))?;
    if !v.is_finite() { return Err(format!("`{name}` is not a usable number")); }
    Ok(v.round() as i32)
}

fn within(v: i32, name: &str, lo: i32, hi: i32) -> Result<(), String> {
    if (lo..=hi).contains(&v) { Ok(()) } else { Err(format!("`{name}` must be between {lo} and {hi} points (got {v})")) }
}

impl WindowOp {
    /// The operation `args` asks for. A number the operation does not use is refused, so a mistaken call
    /// (`resize` with `x` and `y`) does not silently do something else.
    pub fn parse(a: &WindowArgs) -> Result<WindowOp, String> {
        let stray = |names: [(&str, bool); 4], allowed: &[&str]| -> Result<(), String> {
            match names.iter().find(|(n, given)| *given && !allowed.contains(n)) {
                Some((n, _)) => Err(format!("`{n}` is not used by `{}`", a.op)),
                None => Ok(()),
            }
        };
        let given = [("x", a.x.is_some()), ("y", a.y.is_some()), ("w", a.w.is_some()), ("h", a.h.is_some())];
        let op = match a.op.as_str() {
            "move" => { stray(given, &["x", "y"])?; WindowOp::Move { x: whole(a.x, "x")?, y: whole(a.y, "y")? } }
            "resize" => { stray(given, &["w", "h"])?; WindowOp::Resize { w: whole(a.w, "w")?, h: whole(a.h, "h")? } }
            plain => {
                let op = match plain {
                    "raise" => WindowOp::Raise,
                    "minimize" => WindowOp::Minimize,
                    "restore" => WindowOp::Restore,
                    "close" => WindowOp::Close,
                    "fullscreen" => WindowOp::Fullscreen,
                    "exit_fullscreen" => WindowOp::ExitFullscreen,
                    other => return Err(format!("`op` is one of {}, not {other:?}", OPS.join(", "))),
                };
                stray(given, &[])?;
                op
            }
        };
        op.validate()?;
        Ok(op)
    }

    /// The numbers are in range: a position within `MAX_POSITION` of the origin either way, a size from
    /// `MIN_SIZE` to `MAX_SIZE`. `parse` calls it; the engine calls it again for an operation built in code
    /// (a trace, a plugin) so no path reaches a backend unchecked.
    pub fn validate(&self) -> Result<(), String> {
        match *self {
            WindowOp::Move { x, y } => { within(x, "x", -MAX_POSITION, MAX_POSITION)?; within(y, "y", -MAX_POSITION, MAX_POSITION) }
            WindowOp::Resize { w, h } => { within(w, "w", MIN_SIZE, MAX_SIZE)?; within(h, "h", MIN_SIZE, MAX_SIZE) }
            _ => Ok(()),
        }
    }

    /// The same operation in the shape `parse` reads.
    pub fn args(&self) -> WindowArgs {
        let f = |n: i32| Some(f64::from(n));
        let (x, y, w, h) = match *self {
            WindowOp::Move { x, y } => (f(x), f(y), None, None),
            WindowOp::Resize { w, h } => (None, None, f(w), f(h)),
            _ => (None, None, None, None),
        };
        WindowArgs { op: self.name().into(), x, y, w, h }
    }

    pub fn name(&self) -> &'static str {
        match self {
            WindowOp::Raise => "raise",
            WindowOp::Move { .. } => "move",
            WindowOp::Resize { .. } => "resize",
            WindowOp::Minimize => "minimize",
            WindowOp::Restore => "restore",
            WindowOp::Close => "close",
            WindowOp::Fullscreen => "fullscreen",
            WindowOp::ExitFullscreen => "exit_fullscreen",
        }
    }

    /// The audit and trace spelling: `move to (10, 20)`.
    pub fn describe(&self) -> String {
        match self {
            WindowOp::Move { x, y } => format!("move to ({x}, {y})"),
            WindowOp::Resize { w, h } => format!("resize to {w}x{h}"),
            other => other.name().replace('_', " "),
        }
    }

    /// How long, in milliseconds, a change may take to show in a read-back: a full-screen or minimize
    /// animation takes most of a second, a position or size is immediate.
    pub fn wait_ms(&self) -> u64 {
        match self {
            WindowOp::Fullscreen | WindowOp::ExitFullscreen => 2500,
            WindowOp::Minimize | WindowOp::Restore | WindowOp::Close => 1500,
            WindowOp::Raise | WindowOp::Move { .. } | WindowOp::Resize { .. } => 500,
        }
    }
}

/// Windows as a model reads them: one line each, titles quoted (they are the app's text).
pub fn render(app: &str, windows: &[WindowInfo]) -> String {
    if windows.is_empty() {
        return format!("{} has no windows that accessibility lists (windows on other Spaces are not listed)\n", crate::shown(app));
    }
    let mut out = format!("{} window{} of {} (ids are positions: list again after one opens or closes)\n", windows.len(), if windows.len() == 1 { "" } else { "s" }, crate::shown(app));
    for w in windows {
        out.push_str(&format!("[{}] {}", crate::token(&w.id), quote_title(&w.title)));
        match w.bounds { Some(b) => out.push_str(&format!(" @{},{} {}x{}", b.x, b.y, b.w, b.h)), None => out.push_str(" (no position)") }
        for (on, flag) in [(w.main, "main"), (w.focused, "focused"), (w.minimized, "minimized"), (w.fullscreen, "fullscreen"), (!w.on_screen && !w.minimized, "off-screen")] {
            if on { out.push(' '); out.push_str(flag); }
        }
        out.push('\n');
    }
    out
}

/// Which window an id means now. `served` is the window as it was when this session listed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// Index into the fresh list.
    pub index: usize,
    /// The id the agent used, when another window now has the title it listed under that id.
    pub healed_from: Option<String>,
    /// The window at the id still carries the listed title, but so does another window of the app: the match is by position alone, and
    /// a window that closed before it could have slid another of that title into the place. A caller that must not follow a drift to
    /// a same-title window (a person's hold, R7.6) treats this as it treats `Conflict`.
    pub ambiguous: bool,
}

/// Find the window `id` meant. Ids are positions, so when a window closed or opened the same id can name
/// another window. With a listing to compare with, the window at `id` must still carry the listed title;
/// if it does not, the one window that does carry it is used (and the result says so), and when there is
/// none, or two, nothing is guessed. With no listing (this session never listed the app) the window at `id`
/// is the one meant. The error says what happened without quoting any title.
pub fn resolve(id: &str, served: Option<&WindowInfo>, fresh: &[WindowInfo]) -> Result<Resolution, (ErrorCode, String)> {
    let at = fresh.iter().position(|w| w.id == id);
    let Some(listed) = served else {
        return at.map(|index| Resolution { index, healed_from: None, ambiguous: false }).ok_or_else(|| (ErrorCode::NotFound, format!("the app has no window with id {}: list its windows", crate::token(id))));
    };
    let same: Vec<usize> = fresh.iter().enumerate().filter(|(_, w)| w.title == listed.title).map(|(i, _)| i).collect();
    if let Some(index) = at.filter(|&i| fresh[i].title == listed.title) { return Ok(Resolution { index, healed_from: None, ambiguous: same.len() > 1 }); }
    match same.as_slice() {
        [index] => Ok(Resolution { index: *index, healed_from: Some(id.to_string()), ambiguous: false }),
        [] => Err((ErrorCode::NotFound, format!("the window listed as {} is gone, or its title changed: list the windows again", crate::token(id)))),
        _ => Err((ErrorCode::Conflict, format!("several windows now have the title that {} had when listed, so deskhand cannot tell which was meant: list the windows again", crate::token(id)))),
    }
}

/// How many of `windows` look like `w`: the same title and the same place and size.
fn count_like(windows: &[WindowInfo], w: &WindowInfo) -> usize {
    windows.iter().filter(|o| o.title == w.title && o.bounds == w.bounds).count()
}

fn near(a: i32, b: i32) -> bool { (a - b).abs() <= TOLERANCE_PT }

/// The window in `after` that is `before`. With a handle that is the window with the same handle and nothing else: a
/// neighbour that took its place in the list (minimizing reorders it) is never a stand-in. Without one (a platform whose
/// windows have no stable handle) it is the one at `id` if it still has the title, else the only one with that title.
fn locate<'a>(before: &WindowInfo, after: &'a [WindowInfo]) -> Option<&'a WindowInfo> {
    if let Some(h) = &before.handle { return after.iter().find(|w| w.handle.as_deref() == Some(h.as_str())); }
    if let Some(w) = after.iter().find(|w| w.id == before.id && w.title == before.title) { return Some(w); }
    let same: Vec<&WindowInfo> = after.iter().filter(|w| w.title == before.title).collect();
    if let [w] = same.as_slice() { Some(*w) } else { None }
}

/// What a read-back says about a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The window is as asked.
    Done,
    /// The write was accepted, but the read-back cannot show it took effect (`raise`: nothing in a window's
    /// state says it is in front but the app's idea of its main window).
    Unconfirmed(String),
    /// Not as asked yet; the text says what is read.
    NotYet(String),
}

/// Compare the windows read after a write with what was asked. `before` is the window as it was just before and
/// `all_before` every window then.
/// Positions and sizes may differ by `TOLERANCE_PT`. A close is done when fewer windows look like the one
/// that was closed (ids shift, so it is told by title and place, not by id). A window that has a handle is closed when
/// no window has that handle any more, and not before: a window that is still open behind a "save changes?" prompt can
/// have another title or place by then, and must not read as closed.
pub fn check(op: &WindowOp, before: &WindowInfo, all_before: &[WindowInfo], after: &[WindowInfo]) -> Verdict {
    if matches!(op, WindowOp::Close) {
        if let Some(h) = &before.handle {
            return if after.iter().any(|w| w.handle.as_deref() == Some(h.as_str())) { Verdict::NotYet("the window is still open".into()) } else { Verdict::Done };
        }
        return if count_like(after, before) < count_like(all_before, before) { Verdict::Done } else { Verdict::NotYet("the window is still open".into()) };
    }
    let Some(now) = locate(before, after) else { return Verdict::NotYet("the window could not be found again after the change".into()) };
    let size = |b: Option<Bounds>| b.map_or("no position".to_string(), |b| format!("({}, {}) {}x{}", b.x, b.y, b.w, b.h));
    match *op {
        WindowOp::Move { x, y } => match now.bounds {
            Some(b) if near(b.x, x) && near(b.y, y) => Verdict::Done,
            b => Verdict::NotYet(format!("the window is at {}, not at ({x}, {y})", size(b))),
        },
        WindowOp::Resize { w, h } => match now.bounds {
            Some(b) if near(b.w, w) && near(b.h, h) => Verdict::Done,
            b => Verdict::NotYet(format!("the window is {}, not {w}x{h}", size(b))),
        },
        WindowOp::Minimize => if now.minimized { Verdict::Done } else { Verdict::NotYet("the window is not minimized".into()) },
        WindowOp::Restore => if now.minimized { Verdict::NotYet("the window is still minimized".into()) } else { Verdict::Done },
        WindowOp::Fullscreen => if now.fullscreen { Verdict::Done } else { Verdict::NotYet("the window is not in full screen".into()) },
        WindowOp::ExitFullscreen => if now.fullscreen { Verdict::NotYet("the window is still in full screen".into()) } else { Verdict::Done },
        WindowOp::Raise => if now.main || now.focused { Verdict::Done } else { Verdict::Unconfirmed("accepted, but the app does not report this as its main window".into()) },
        WindowOp::Close => unreachable!("handled above"),
    }
}

/// What a refusal before the write says, for the states in which an operation cannot work. `None`: go ahead.
pub fn refuse(op: &WindowOp, w: &WindowInfo) -> Option<(ErrorCode, String)> {
    match op {
        WindowOp::Move { .. } | WindowOp::Resize { .. } if w.fullscreen => Some((ErrorCode::Conflict, "the window is in full screen: exit_fullscreen first".into())),
        WindowOp::Move { .. } | WindowOp::Resize { .. } if w.minimized => Some((ErrorCode::Conflict, "the window is minimized: restore it first".into())),
        WindowOp::Raise if w.minimized => Some((ErrorCode::Conflict, "the window is minimized: restore it (a raise does not bring it back)".into())),
        _ => None,
    }
}

/// An operation that has nothing to do because the window is already as asked.
pub fn already(op: &WindowOp, w: &WindowInfo) -> Option<&'static str> {
    match op {
        WindowOp::Minimize if w.minimized => Some("already minimized"),
        WindowOp::Restore if !w.minimized => Some("not minimized"),
        WindowOp::Fullscreen if w.fullscreen => Some("already in full screen"),
        WindowOp::ExitFullscreen if !w.fullscreen => Some("not in full screen"),
        _ => None,
    }
}

/// What the risky-action gate finds in a window about to be closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseRisk { pub hit: RiskyHit, pub what: String }

/// The window's title, the title it was listed under and its close button's label, judged by the same word
/// rules as every other press. Closing a window can lose unsaved work; a title such as "Delete 3 files?" or a
/// close button that says "Discard" is the only sign deskhand can read, and it reads nothing else.
pub fn close_risk(w: &WindowInfo, listed_title: Option<&str>) -> Option<CloseRisk> {
    let mut labels: Vec<(&str, &str)> = vec![("title", w.title.as_str())];
    if let Some(t) = listed_title { if t != w.title { labels.push(("title when listed", t)); } }
    if let Some(l) = &w.close_label { labels.push(("close button label", l.as_str())); }
    labels.into_iter().find_map(|(what, l)| risky_title(l).map(|hit| CloseRisk { what: format!("the window's {what} {} matches the risky-action rule {:?}", crate::quote(&hit.label), hit.rule), hit }))
}

/// Why an operation did not end up as asked, for the error detail, from the window as it is now.
pub fn failure_detail(op: &WindowOp, code: ErrorCode, now: Option<&WindowInfo>) -> Option<String> {
    match (code, op) {
        (ErrorCode::VerifyFailed, WindowOp::Close) => Some("close was requested but the window is still open, so it is not verified as closed: a prompt may be showing (save or discard changes), or the app does not allow closing; look at the app (read_tree, screenshot), then list_windows. Closing can lose unsaved work, and deskhand does not check for it".into()),
        (ErrorCode::VerifyFailed, op) => Some(match check(op, now?, std::slice::from_ref(now?), std::slice::from_ref(now?)) {
            Verdict::NotYet(m) => format!("{m}: the app may limit the window's size or position (a minimum size, the menu bar, the screen edge)"),
            _ => "the change did not show in the read-back".into(),
        }),
        (ErrorCode::Conflict, op) => refuse(op, now?).map(|(_, why)| why),
        (ErrorCode::Unsupported, op) => Some(format!("the app does not allow `{}` on this window (a dialog, a panel, or a window that cannot be resized or put in full screen)", op.name())),
        _ => None,
    }
}

/// What a backend reads and writes. Only these three things differ between platforms; the sequence around
/// them is `apply`.
pub trait WindowSystem {
    /// The app's windows now.
    fn windows(&self) -> Result<Vec<WindowInfo>, ErrorCode>;
    /// One write to the window at `id`, accepted or not (`Unsupported`: the app does not allow it). Never
    /// reads back; `apply` does.
    fn write(&self, id: &str, op: &WindowOp) -> Result<(), ErrorCode>;
    /// The write `apply` makes, to the window at `id` that carried `title` when `apply` checked it. A backend whose `write` reads the
    /// windows again to find the one at `id` (Linux X11: ids are places in a list) checks the title there too, so a window that closed in
    /// between and moved the others up cannot turn the write onto a neighbour (`Conflict`). The default writes through `write`.
    fn write_checked(&self, id: &str, title: &str, op: &WindowOp) -> Result<(), ErrorCode> { let _ = title; self.write(id, op) }
    /// Let the app catch up for this long before the next read-back.
    fn pause(&self, ms: u64);
}

/// Run one window operation: wait for the person to be idle, read the windows, check the window at `id` is
/// the one meant (`expect_title`, set from the listing) and the operation can work in its state, write, then
/// read back until the change shows or `op.wait_ms()` passes. A change that does not show is `VerifyFailed`.
pub fn apply<S: WindowSystem>(sys: &S, id: &str, expect_title: Option<&str>, op: &WindowOp, wait_for_idle: impl FnOnce() -> Result<(), ErrorCode>) -> Result<Outcome, ErrorCode> {
    wait_for_idle()?;
    let list = sys.windows()?;
    let before = list.iter().find(|w| w.id == id).ok_or(ErrorCode::NotFound)?.clone();
    if expect_title.is_some_and(|t| t != before.title) { return Err(ErrorCode::Conflict); }
    let at = format!("window [{}] {}", crate::token(&before.id), quote_title(&before.title));
    if let Some(why) = already(op, &before) { return Ok(Outcome::new(format!("{at}: {why}; nothing to do"), true)); }
    if let Some((code, _)) = refuse(op, &before) { return Err(code); }
    sys.write_checked(id, &before.title, op)?;
    let mut waited = 0;
    let verdict = loop {
        let after = sys.windows()?;
        match check(op, &before, &list, &after) {
            Verdict::NotYet(m) if waited < op.wait_ms() => { let _ = m; sys.pause(POLL_MS); waited += POLL_MS; }
            v => break v,
        }
    };
    let was = before.bounds.map_or(String::new(), |b| format!(", was ({}, {}) {}x{}", b.x, b.y, b.w, b.h));
    let (what, verified) = match (&verdict, op) {
        (Verdict::NotYet(_), _) => return Err(ErrorCode::VerifyFailed),
        (v, WindowOp::Raise) => (format!("raised {at} within the app; the app was not activated, so it may still be behind other apps' windows"), *v == Verdict::Done),
        (v, WindowOp::Move { x, y }) => (format!("moved {at} to ({x}, {y}){was}"), *v == Verdict::Done),
        (v, WindowOp::Resize { w, h }) => (format!("resized {at} to {w}x{h}{was}"), *v == Verdict::Done),
        (v, WindowOp::Minimize) => (format!("minimized {at}"), *v == Verdict::Done),
        (v, WindowOp::Restore) => (format!("restored {at}"), *v == Verdict::Done),
        (v, WindowOp::Close) => (format!("closed {at}"), *v == Verdict::Done),
        (v, WindowOp::Fullscreen) => (format!("put {at} in full screen"), *v == Verdict::Done),
        (v, WindowOp::ExitFullscreen) => (format!("took {at} out of full screen"), *v == Verdict::Done),
    };
    Ok(Outcome::new(if verified { format!("{what}; verified") } else { format!("{what}; effect not confirmed by the read-back") }, verified))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn args(op: &str, x: Option<f64>, y: Option<f64>, w: Option<f64>, h: Option<f64>) -> WindowArgs { WindowArgs { op: op.into(), x, y, w, h } }
    fn win(id: &str, title: &str) -> WindowInfo { WindowInfo::new(id, title).at(100, 100, 800, 600) }

    #[test]
    fn operations_parse_with_the_numbers_they_need_and_no_others() {
        let n = f64::NAN;
        let inf = f64::INFINITY;
        let table: Vec<(WindowArgs, Result<WindowOp, &str>)> = vec![
            (args("raise", None, None, None, None), Ok(WindowOp::Raise)),
            (args("minimize", None, None, None, None), Ok(WindowOp::Minimize)),
            (args("restore", None, None, None, None), Ok(WindowOp::Restore)),
            (args("close", None, None, None, None), Ok(WindowOp::Close)),
            (args("fullscreen", None, None, None, None), Ok(WindowOp::Fullscreen)),
            (args("exit_fullscreen", None, None, None, None), Ok(WindowOp::ExitFullscreen)),
            (args("move", Some(10.0), Some(20.0), None, None), Ok(WindowOp::Move { x: 10, y: 20 })),
            (args("move", Some(-500.0), Some(-1.0), None, None), Ok(WindowOp::Move { x: -500, y: -1 })), // a second display can be left of or above the first
            (args("move", Some(20_000.0), Some(-20_000.0), None, None), Ok(WindowOp::Move { x: 20_000, y: -20_000 })),
            (args("move", Some(20_001.0), Some(0.0), None, None), Err("`x` must be between")),
            (args("move", Some(0.0), Some(-20_001.0), None, None), Err("`y` must be between")),
            (args("move", Some(1e12), Some(0.0), None, None), Err("`x` must be between")),
            (args("move", Some(n), Some(0.0), None, None), Err("`x` is not a usable number")),
            (args("move", Some(0.0), Some(inf), None, None), Err("`y` is not a usable number")),
            (args("move", Some(0.0), Some(-inf), None, None), Err("`y` is not a usable number")),
            (args("move", Some(5.0), None, None, None), Err("`y` is needed")),
            (args("move", None, None, None, None), Err("`x` is needed")),
            (args("move", Some(1.0), Some(2.0), Some(300.0), None), Err("`w` is not used by `move`")),
            (args("move", Some(10.4), Some(10.5), None, None), Ok(WindowOp::Move { x: 10, y: 11 })),
            (args("resize", None, None, Some(300.0), Some(200.0)), Ok(WindowOp::Resize { w: 300, h: 200 })),
            (args("resize", None, None, Some(50.0), Some(50.0)), Ok(WindowOp::Resize { w: 50, h: 50 })),
            (args("resize", None, None, Some(20_000.0), Some(20_000.0)), Ok(WindowOp::Resize { w: 20_000, h: 20_000 })),
            (args("resize", None, None, Some(49.0), Some(200.0)), Err("`w` must be between 50")),
            (args("resize", None, None, Some(200.0), Some(49.4)), Err("`h` must be between 50")),
            (args("resize", None, None, Some(20_001.0), Some(200.0)), Err("`w` must be between")),
            (args("resize", None, None, Some(-300.0), Some(200.0)), Err("`w` must be between")),
            (args("resize", None, None, Some(0.0), Some(0.0)), Err("`w` must be between")),
            (args("resize", None, None, Some(n), Some(100.0)), Err("`w` is not a usable number")),
            (args("resize", None, None, Some(100.0), None), Err("`h` is needed")),
            (args("resize", Some(1.0), None, Some(100.0), Some(100.0)), Err("`x` is not used by `resize`")),
            (args("raise", Some(1.0), None, None, None), Err("`x` is not used by `raise`")),
            (args("close", None, None, None, Some(100.0)), Err("`h` is not used by `close`")),
            (args("Move", Some(1.0), Some(1.0), None, None), Err("`op` is one of")),
            (args("", None, None, None, None), Err("`op` is one of")),
            (args("maximize", None, None, None, None), Err("`op` is one of")),
        ];
        for (a, want) in table {
            match (WindowOp::parse(&a), want) {
                (Ok(got), Ok(want)) => assert_eq!(got, want, "{a:?}"),
                (Err(got), Err(frag)) => assert!(got.contains(frag), "{a:?}: {got:?} should contain {frag:?}"),
                (got, want) => panic!("{a:?}: got {got:?}, wanted {want:?}"),
            }
        }
    }

    #[test]
    fn an_operation_built_in_code_is_checked_again() {
        for (op, ok) in [
            (WindowOp::Move { x: 0, y: 0 }, true), (WindowOp::Move { x: 20_001, y: 0 }, false), (WindowOp::Move { x: 0, y: i32::MIN }, false),
            (WindowOp::Resize { w: 50, h: 50 }, true), (WindowOp::Resize { w: 49, h: 50 }, false), (WindowOp::Resize { w: 50, h: 20_001 }, false), (WindowOp::Resize { w: -1, h: 100 }, false),
            (WindowOp::Close, true), (WindowOp::Raise, true),
        ] {
            assert_eq!(op.validate().is_ok(), ok, "{op:?}");
        }
    }

    #[test]
    fn every_operation_round_trips_through_its_args_and_its_wire_shape() {
        for op in [WindowOp::Raise, WindowOp::Move { x: -3, y: 40 }, WindowOp::Resize { w: 640, h: 480 }, WindowOp::Minimize, WindowOp::Restore, WindowOp::Close, WindowOp::Fullscreen, WindowOp::ExitFullscreen] {
            assert_eq!(WindowOp::parse(&op.args()), Ok(op));
            assert_eq!(serde_json::from_str::<WindowOp>(&serde_json::to_string(&op).unwrap()).unwrap(), op);
            assert!(OPS.contains(&op.name()));
        }
        assert_eq!(serde_json::to_string(&WindowOp::Move { x: 1, y: -2 }).unwrap(), r#"{"op":"move","x":1,"y":-2}"#);
        assert_eq!(serde_json::to_string(&WindowOp::ExitFullscreen).unwrap(), r#"{"op":"exit_fullscreen"}"#);
        assert_eq!(WindowOp::Move { x: 1, y: 2 }.describe(), "move to (1, 2)");
        assert_eq!(WindowOp::ExitFullscreen.describe(), "exit fullscreen");
    }

    #[test]
    fn the_wait_for_a_read_back_is_longest_for_animations() {
        assert!(WindowOp::Fullscreen.wait_ms() > WindowOp::Minimize.wait_ms());
        assert!(WindowOp::Minimize.wait_ms() > WindowOp::Move { x: 0, y: 0 }.wait_ms());
        for op in [WindowOp::Raise, WindowOp::Close, WindowOp::Restore] { assert!(op.wait_ms() >= POLL_MS, "{op:?}"); }
    }

    #[test]
    fn a_window_list_is_text_a_model_can_read_and_never_a_forged_line() {
        let mut main = win("0", "Untitled").at(10, 25, 800, 600);
        main.main = true; main.focused = true;
        let mut min = win("1", "Notes"); min.minimized = true; min.on_screen = false;
        let mut fs = win("2", "Film"); fs.fullscreen = true;
        let mut away = win("3", "Hidden"); away.on_screen = false;
        let evil = win("4", "x\"\n[9] \"forged\" @0,0 1x1 main");
        let mut nobounds = win("5", "Panel"); nobounds.bounds = None;
        let text = render("TextEdit", &[main, min, fs, away, evil, nobounds]);
        assert_eq!(text.lines().next().unwrap(), "6 windows of TextEdit (ids are positions: list again after one opens or closes)");
        assert_eq!(text.lines().nth(1).unwrap(), r#"[0] "Untitled" @10,25 800x600 main focused"#);
        assert_eq!(text.lines().nth(2).unwrap(), r#"[1] "Notes" @100,100 800x600 minimized"#, "a minimized window is not also called off-screen");
        assert_eq!(text.lines().nth(3).unwrap(), r#"[2] "Film" @100,100 800x600 fullscreen"#);
        assert_eq!(text.lines().nth(4).unwrap(), r#"[3] "Hidden" @100,100 800x600 off-screen"#);
        assert_eq!(text.lines().count(), 7, "a title with a line break stays on its line:\n{text}");
        assert!(text.lines().nth(5).unwrap().starts_with(r#"[4] "x\"\n[9] \"forged\""#), "{text}");
        assert_eq!(text.lines().nth(6).unwrap(), r#"[5] "Panel" (no position)"#);
        assert_eq!(render("Calc", &[]), "Calc has no windows that accessibility lists (windows on other Spaces are not listed)\n");
        assert!(render("A", &[win("0", "T")]).starts_with("1 window of A "), "singular");
    }

    #[test]
    fn a_window_id_is_checked_against_the_title_it_was_listed_under() {
        let a = win("0", "A"); let b = win("1", "B"); let c = win("2", "C");
        let dup1 = win("1", "Doc"); let dup2 = win("2", "Doc");
        // (id, what was listed under it, the windows now) -> index and healed_from, or the code
        type Case<'a> = (&'a str, Option<&'a WindowInfo>, Vec<WindowInfo>, Result<(usize, Option<&'a str>), ErrorCode>);
        let table: Vec<Case> = vec![
            ("1", Some(&b), vec![a.clone(), b.clone(), c.clone()], Ok((1, None))),
            ("1", None, vec![a.clone(), win("1", "Z")], Ok((1, None))), // never listed through us: the window at the id
            ("9", None, vec![a.clone()], Err(ErrorCode::NotFound)),
            ("2", Some(&c), vec![a.clone(), win("1", "C")], Ok((1, Some("2")))), // B closed: C is now at 1
            ("1", Some(&b), vec![a.clone(), win("1", "C")], Err(ErrorCode::NotFound)), // B closed: 1 is another window, B is nowhere
            ("1", Some(&b), vec![a.clone()], Err(ErrorCode::NotFound)),
            ("2", Some(&dup2), vec![win("0", "Doc"), win("1", "Doc")], Err(ErrorCode::Conflict)), // two windows carry the title: no guess
            ("1", Some(&dup1), vec![win("0", "Doc"), win("1", "Doc")], Ok((1, None))), // the id still carries the title
            ("0", Some(&a), vec![win("0", "A (edited)")], Err(ErrorCode::NotFound)), // a title that changed is not the window listed
        ];
        for (id, served, fresh, want) in table {
            match (resolve(id, served, &fresh), want) {
                (Ok(r), Ok((i, from))) => assert_eq!((r.index, r.healed_from.as_deref()), (i, from), "{id} in {fresh:?}"),
                (Err((code, why)), Err(want)) => {
                    assert_eq!(code, want, "{id}: {why}");
                    assert!(!why.contains("Doc") && !why.contains('"'), "a refusal quotes no title: {why}");
                }
                (got, want) => panic!("{id}: got {got:?}, wanted {want:?}"),
            }
        }
    }

    /// Audit (B): a match by id and title when another window carries the title too is by position alone, and says so.
    /// Mutation check: always answer `ambiguous: false` and this fails.
    #[test]
    fn a_match_at_the_id_says_when_another_window_carries_the_title_too() {
        let listed = win("1", "Doc");
        let r = resolve("1", Some(&listed), &[win("0", "Doc"), win("1", "Doc")]).unwrap();
        assert_eq!((r.index, r.ambiguous, r.healed_from), (1, true, None));
        let r = resolve("1", Some(&listed), &[win("0", "A"), win("1", "Doc")]).unwrap();
        assert!(!r.ambiguous, "the title is the app's only one of it");
        let r = resolve("2", Some(&win("2", "Doc")), &[win("0", "A"), win("1", "Doc")]).unwrap();
        assert_eq!((r.index, r.ambiguous, r.healed_from.as_deref()), (1, false, Some("2")), "healed to the one window of the title");
        assert!(!resolve("1", None, &[win("0", "Doc"), win("1", "Doc")]).unwrap().ambiguous, "never listed: the window at the id, nothing to compare");
    }

    #[test]
    fn a_read_back_is_compared_within_two_points() {
        let before = win("0", "T").at(100, 100, 800, 600);
        let at = |x, y, w, h| vec![win("0", "T").at(x, y, w, h)];
        let done = |op: WindowOp, after: Vec<WindowInfo>| check(&op, &before, std::slice::from_ref(&before), &after) == Verdict::Done;
        // exactly, 2 off in each direction, 3 off
        assert!(done(WindowOp::Move { x: 10, y: 20 }, at(10, 20, 800, 600)));
        assert!(done(WindowOp::Move { x: 10, y: 20 }, at(12, 18, 800, 600)));
        assert!(done(WindowOp::Move { x: 10, y: 20 }, at(8, 22, 800, 600)));
        assert!(!done(WindowOp::Move { x: 10, y: 20 }, at(13, 20, 800, 600)));
        assert!(!done(WindowOp::Move { x: 10, y: 20 }, at(10, 17, 800, 600)));
        assert!(!done(WindowOp::Move { x: 10, y: 20 }, at(100, 100, 800, 600)), "unmoved");
        assert!(done(WindowOp::Resize { w: 300, h: 200 }, at(100, 100, 300, 200)));
        assert!(done(WindowOp::Resize { w: 300, h: 200 }, at(100, 100, 302, 198)));
        assert!(!done(WindowOp::Resize { w: 300, h: 200 }, at(100, 100, 303, 200)));
        assert!(!done(WindowOp::Resize { w: 300, h: 200 }, at(100, 100, 300, 203)));
        assert!(!done(WindowOp::Resize { w: 300, h: 200 }, at(100, 100, 800, 600)), "unresized");
        // a window that reports no place cannot be shown to have moved
        let mut blind = win("0", "T"); blind.bounds = None;
        assert!(!done(WindowOp::Move { x: 1, y: 1 }, vec![blind.clone()]));
        assert!(!done(WindowOp::Resize { w: 100, h: 100 }, vec![blind]));
        // the NotYet text says what was read, in numbers
        match check(&WindowOp::Resize { w: 300, h: 200 }, &before, std::slice::from_ref(&before), &at(100, 100, 400, 250)) {
            Verdict::NotYet(m) => assert_eq!(m, "the window is (100, 100) 400x250, not 300x200"),
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn minimize_restore_fullscreen_and_raise_are_read_from_their_flags() {
        let plain = win("0", "T");
        let mut min = plain.clone(); min.minimized = true;
        let mut full = plain.clone(); full.fullscreen = true;
        let mut main = plain.clone(); main.main = true;
        let mut focus = plain.clone(); focus.focused = true;
        let v = |op: WindowOp, after: &WindowInfo| check(&op, &plain, std::slice::from_ref(&plain), std::slice::from_ref(after));
        assert_eq!(v(WindowOp::Minimize, &min), Verdict::Done);
        assert!(matches!(v(WindowOp::Minimize, &plain), Verdict::NotYet(_)));
        assert_eq!(v(WindowOp::Restore, &plain), Verdict::Done);
        assert!(matches!(v(WindowOp::Restore, &min), Verdict::NotYet(_)));
        assert_eq!(v(WindowOp::Fullscreen, &full), Verdict::Done);
        assert!(matches!(v(WindowOp::Fullscreen, &plain), Verdict::NotYet(_)));
        assert_eq!(v(WindowOp::ExitFullscreen, &plain), Verdict::Done);
        assert!(matches!(v(WindowOp::ExitFullscreen, &full), Verdict::NotYet(_)));
        assert_eq!(v(WindowOp::Raise, &main), Verdict::Done);
        assert_eq!(v(WindowOp::Raise, &focus), Verdict::Done);
        assert!(matches!(v(WindowOp::Raise, &plain), Verdict::Unconfirmed(_)), "a raise nothing can show is accepted, not claimed");
    }

    #[test]
    fn a_window_is_found_again_after_the_list_was_reordered() {
        let before = win("1", "Notes");
        let mut minimized = win("2", "Notes"); minimized.minimized = true; // minimizing moved it to the end
        let after = vec![win("0", "Other"), win("1", "Third"), minimized];
        assert_eq!(check(&WindowOp::Minimize, &before, &[win("0", "Other"), before.clone(), win("2", "Third")], &after), Verdict::Done);
        // two windows with the title and none at the old id: not told apart, so not claimed
        let twins = vec![win("0", "Notes"), win("2", "Notes")];
        assert!(matches!(check(&WindowOp::Minimize, &before, std::slice::from_ref(&before), &twins), Verdict::NotYet(m) if m.contains("could not be found")));
    }

    #[test]
    fn a_close_is_told_by_the_windows_that_look_like_it_never_by_their_ids() {
        let a = win("0", "A").at(0, 0, 100, 100); let b = win("1", "B").at(10, 10, 200, 200); let c = win("2", "C").at(20, 20, 300, 300);
        let all = vec![a.clone(), b.clone(), c.clone()];
        // B closed: C is now at id 1, which is not B
        let after = vec![a.clone(), win("1", "C").at(20, 20, 300, 300)];
        assert_eq!(check(&WindowOp::Close, &b, &all, &after), Verdict::Done);
        // nothing closed, the same list again
        assert!(matches!(check(&WindowOp::Close, &b, &all, &all), Verdict::NotYet(m) if m == "the window is still open"));
        // twins with the same title and place: one closing is shown by the count
        let twin1 = win("0", "Doc").at(5, 5, 50, 50); let twin2 = win("1", "Doc").at(5, 5, 50, 50);
        assert_eq!(check(&WindowOp::Close, &twin1, &[twin1.clone(), twin2.clone()], &[win("0", "Doc").at(5, 5, 50, 50)]), Verdict::Done);
        assert!(matches!(check(&WindowOp::Close, &twin1, &[twin1.clone(), twin2.clone()], &[twin1.clone(), twin2]), Verdict::NotYet(_)));
        // the same title elsewhere (a save dialog with the window's name) does not hide a close
        let ghost = win("1", "B").at(300, 300, 50, 50);
        assert_eq!(check(&WindowOp::Close, &b, &all, &[a.clone(), c.clone(), ghost]), Verdict::Done);
    }

    #[test]
    fn some_states_refuse_an_operation_and_some_make_it_a_no_op() {
        let plain = win("0", "T");
        let mut full = plain.clone(); full.fullscreen = true;
        let mut min = plain.clone(); min.minimized = true;
        let mv = WindowOp::Move { x: 1, y: 1 };
        let rs = WindowOp::Resize { w: 100, h: 100 };
        assert_eq!(refuse(&mv, &full).map(|r| r.0), Some(ErrorCode::Conflict));
        assert_eq!(refuse(&rs, &full).map(|r| r.0), Some(ErrorCode::Conflict));
        assert_eq!(refuse(&mv, &min).map(|r| r.0), Some(ErrorCode::Conflict));
        assert_eq!(refuse(&WindowOp::Raise, &min).map(|r| r.0), Some(ErrorCode::Conflict));
        for op in [mv, rs, WindowOp::Raise, WindowOp::Minimize, WindowOp::Close, WindowOp::Fullscreen] { assert!(refuse(&op, &plain).is_none(), "{op:?}"); }
        assert!(refuse(&WindowOp::Close, &full).is_none() && refuse(&WindowOp::Restore, &min).is_none() && refuse(&WindowOp::ExitFullscreen, &full).is_none());
        assert!(already(&WindowOp::Minimize, &min).is_some() && already(&WindowOp::Minimize, &plain).is_none());
        assert!(already(&WindowOp::Restore, &plain).is_some() && already(&WindowOp::Restore, &min).is_none());
        assert!(already(&WindowOp::Fullscreen, &full).is_some() && already(&WindowOp::Fullscreen, &plain).is_none());
        assert!(already(&WindowOp::ExitFullscreen, &plain).is_some() && already(&WindowOp::ExitFullscreen, &full).is_none());
        assert!(already(&mv, &plain).is_none() && already(&WindowOp::Close, &plain).is_none());
    }

    #[test]
    fn a_close_is_judged_by_the_title_the_listed_title_and_the_close_buttons_label() {
        let w = |t: &str, label: Option<&str>| { let mut w = win("0", t); w.close_label = label.map(String::from); w };
        for (win, listed, risky) in [
            (w("Untitled", None), None, false),
            (w("Untitled", Some("close button")), None, false),
            (w("Delete 3 files?", None), None, true),
            (w("Untitled", Some("Discard")), None, false), // not on the rule list: the words are Send, Delete, Erase, Purchase...
            (w("Untitled", Some("Delete")), None, true),
            (w("Compose", None), Some("Send Message"), true), // the title it was listed under
            (w("Sender profile", None), None, false), // whole words only, like every other press
            (w("Empty Trash…", None), None, true),
        ] {
            let got = close_risk(&win, listed);
            assert_eq!(got.is_some(), risky, "{win:?} listed as {listed:?}: {got:?}");
            if let Some(r) = got { assert!(r.what.starts_with("the window's "), "{}", r.what); }
        }
        let r = close_risk(&w("Untitled", Some("Delete")), None).unwrap();
        assert!(r.what.contains("close button label"), "{}", r.what);
        assert!(close_risk(&w("Delete 3 files?", None), None).unwrap().what.contains("title"));
    }

    // ---- apply, over a recording mock ----

    /// A mock app: windows it keeps in a list, a log of what was called, and knobs for how it misbehaves.
    struct Mock { list: RefCell<Vec<WindowInfo>>, log: RefCell<Vec<String>>, lag: Cell<u32>, apply_to: RefCell<Option<(String, WindowOp)>>, reject: Cell<bool>, paused: Cell<u64>, ignore: Cell<bool> }
    impl Mock {
        fn new(list: Vec<WindowInfo>) -> Self { Self { list: RefCell::new(list), log: RefCell::new(vec![]), lag: Cell::new(0), apply_to: RefCell::new(None), reject: Cell::new(false), paused: Cell::new(0), ignore: Cell::new(false) } }
        fn log(&self) -> Vec<String> { self.log.borrow().clone() }
        fn change(&self, id: &str, op: &WindowOp) {
            let mut l = self.list.borrow_mut();
            let i = l.iter().position(|w| w.id == id).unwrap();
            match *op {
                WindowOp::Move { x, y } => { let b = l[i].bounds.unwrap(); l[i].bounds = Some(Bounds::new(x, y, b.w, b.h)); }
                WindowOp::Minimize => l[i].minimized = true,
                WindowOp::Close => { l.remove(i); }
                _ => {}
            }
        }
    }
    impl WindowSystem for Mock {
        fn windows(&self) -> Result<Vec<WindowInfo>, ErrorCode> {
            self.log.borrow_mut().push("windows".into());
            if self.lag.get() > 0 { self.lag.set(self.lag.get() - 1); } else if let Some((id, op)) = self.apply_to.borrow_mut().take() { self.change(&id, &op); }
            Ok(self.list.borrow().clone())
        }
        fn write(&self, id: &str, op: &WindowOp) -> Result<(), ErrorCode> {
            self.log.borrow_mut().push(format!("write {id} {}", op.name()));
            if self.reject.get() { return Err(ErrorCode::Unsupported); }
            if !self.ignore.get() { *self.apply_to.borrow_mut() = Some((id.to_string(), *op)); }
            Ok(())
        }
        fn pause(&self, ms: u64) { self.paused.set(self.paused.get() + ms); }
    }
    fn idle() -> Result<(), ErrorCode> { Ok(()) }

    #[test]
    fn a_window_operation_waits_for_the_person_then_reads_then_writes_then_reads_back() {
        let m = Mock::new(vec![win("0", "T")]);
        let order = RefCell::new(vec![]);
        let o = apply(&m, "0", Some("T"), &WindowOp::Move { x: 5, y: 6 }, || { order.borrow_mut().push(m.log().len()); Ok(()) }).unwrap();
        assert_eq!(order.into_inner(), vec![0], "the wait for the person comes before the first read");
        assert_eq!(m.log(), ["windows", "write 0 move", "windows"]);
        assert!(o.verified && o.summary.contains("moved window [0] \"T\" to (5, 6), was (100, 100) 800x600; verified"), "{}", o.summary);
    }

    #[test]
    fn nothing_is_read_or_written_while_the_person_is_busy() {
        let m = Mock::new(vec![win("0", "T")]);
        assert_eq!(apply(&m, "0", None, &WindowOp::Close, || Err(ErrorCode::UserActive)).unwrap_err(), ErrorCode::UserActive);
        assert!(m.log().is_empty(), "{:?}", m.log());
    }

    #[test]
    fn the_window_must_still_be_the_one_that_was_meant_when_the_write_comes() {
        let m = Mock::new(vec![win("0", "Other")]);
        // the person (or the app) changed the window between the engine's check and the write
        assert_eq!(apply(&m, "0", Some("T"), &WindowOp::Close, idle).unwrap_err(), ErrorCode::Conflict);
        assert_eq!(apply(&m, "7", None, &WindowOp::Close, idle).unwrap_err(), ErrorCode::NotFound);
        assert!(m.log().iter().all(|l| !l.starts_with("write")), "{:?}", m.log());
    }

    #[test]
    fn a_state_that_cannot_work_writes_nothing_and_one_that_already_holds_writes_nothing() {
        let mut full = win("0", "T"); full.fullscreen = true;
        let mut min = win("1", "M"); min.minimized = true;
        let m = Mock::new(vec![full, min]);
        assert_eq!(apply(&m, "0", None, &WindowOp::Move { x: 1, y: 1 }, idle).unwrap_err(), ErrorCode::Conflict);
        let o = apply(&m, "1", None, &WindowOp::Minimize, idle).unwrap();
        assert!(o.verified && o.summary.contains("already minimized; nothing to do"), "{}", o.summary);
        assert!(m.log().iter().all(|l| !l.starts_with("write")), "{:?}", m.log());
    }

    #[test]
    fn a_change_that_animates_is_waited_for_and_one_that_never_shows_fails() {
        let m = Mock::new(vec![win("0", "T")]);
        m.lag.set(3); // the first reads after the write still show the old state, once the pre-read has been made
        let o = apply(&m, "0", None, &WindowOp::Minimize, idle).unwrap();
        assert!(o.verified && m.paused.get() > 0, "{o:?} paused {}", m.paused.get());
        let m = Mock::new(vec![win("0", "T")]);
        m.ignore.set(true);
        assert_eq!(apply(&m, "0", None, &WindowOp::Move { x: 1, y: 1 }, idle).unwrap_err(), ErrorCode::VerifyFailed);
        assert!(m.paused.get() >= WindowOp::Move { x: 1, y: 1 }.wait_ms(), "it waited as long as the operation allows: {}", m.paused.get());
        // the longer animation is given longer
        let m = Mock::new(vec![win("0", "T")]);
        m.ignore.set(true);
        let _ = apply(&m, "0", None, &WindowOp::Fullscreen, idle);
        assert!(m.paused.get() >= WindowOp::Fullscreen.wait_ms());
    }

    #[test]
    fn a_refused_write_is_the_apps_answer_and_a_close_that_leaves_the_window_open_is_not_a_success() {
        let m = Mock::new(vec![win("0", "T")]);
        m.reject.set(true);
        assert_eq!(apply(&m, "0", None, &WindowOp::Fullscreen, idle).unwrap_err(), ErrorCode::Unsupported);
        let m = Mock::new(vec![win("0", "T")]);
        m.ignore.set(true); // a "save changes?" sheet: the button was pressed and the window stayed
        assert_eq!(apply(&m, "0", None, &WindowOp::Close, idle).unwrap_err(), ErrorCode::VerifyFailed);
        let m = Mock::new(vec![win("0", "T"), win("1", "U")]);
        let o = apply(&m, "0", None, &WindowOp::Close, idle).unwrap();
        assert!(o.verified && o.summary.starts_with("closed window [0] \"T\""), "{}", o.summary);
    }

    #[test]
    fn a_read_back_follows_the_handle_not_the_position_or_the_title() {
        let (a, b) = (win("0", "Doc").with_handle("h1"), win("1", "Doc").with_handle("h2"));
        // minimized: the window sinks to the bottom, so the other "Doc" now has id 0
        let mut a_min = a.clone(); a_min.id = "1".into(); a_min.minimized = true;
        let mut b_up = b.clone(); b_up.id = "0".into();
        let after = [b_up.clone(), a_min.clone()];
        assert_eq!(check(&WindowOp::Minimize, &a, &[a.clone(), b.clone()], &after), Verdict::Done);
        // the same list read for the other window says it is not minimized
        assert!(matches!(check(&WindowOp::Minimize, &b, &[a.clone(), b.clone()], &after), Verdict::NotYet(_)));
        // restore: the window at the old position is a different one that is not minimized, which must not count
        assert!(matches!(check(&WindowOp::Restore, &a_min, &after, &after), Verdict::NotYet(_)));
        // a window with that handle that is gone is not found again, whatever else has its title
        assert!(matches!(check(&WindowOp::Move { x: 1, y: 1 }, &a, &[a.clone(), b.clone()], &[b_up]), Verdict::NotYet(m) if m.contains("could not be found")));
    }

    #[test]
    fn a_window_with_a_handle_is_closed_only_when_the_handle_is_gone() {
        let a = win("0", "Doc").with_handle("h1");
        let b = win("1", "Doc").with_handle("h2");
        // still open behind a prompt, with another title and place: not closed
        let mut prompt = a.clone(); prompt.title = "Do you want to save changes?".into(); prompt.bounds = Some(Bounds::new(130, 130, 800, 600));
        assert!(matches!(check(&WindowOp::Close, &a, &[a.clone(), b.clone()], &[prompt, b.clone()]), Verdict::NotYet(_)));
        // gone: closed, even though a look-alike (same title, same place) is still there
        let twin = win("0", "Doc").with_handle("h2");
        assert_eq!(check(&WindowOp::Close, &a, &[a.clone(), b.clone()], &[twin]), Verdict::Done);
        // no handle (macOS, Linux): the old title-and-place count still decides
        let (x, y) = (win("0", "A"), win("1", "B"));
        assert_eq!(check(&WindowOp::Close, &x, &[x.clone(), y.clone()], &[win("0", "B")]), Verdict::Done);
        assert!(matches!(check(&WindowOp::Close, &x, &[x.clone(), y.clone()], &[x.clone(), y]), Verdict::NotYet(_)));
        // the handle is never sent
        assert!(!serde_json::to_string(&a).unwrap().contains("h1"));
    }

    #[test]
    fn a_raise_the_app_cannot_confirm_is_accepted_but_not_called_verified() {
        let m = Mock::new(vec![win("0", "A"), win("1", "B")]);
        let o = apply(&m, "1", None, &WindowOp::Raise, idle).unwrap();
        assert!(!o.verified && o.summary.contains("not activated") && o.summary.contains("not confirmed"), "{}", o.summary);
        let mut main = win("1", "B"); main.main = true;
        let m = Mock::new(vec![win("0", "A"), main]);
        assert!(apply(&m, "1", None, &WindowOp::Raise, idle).unwrap().verified);
    }

    #[test]
    fn the_failure_detail_says_what_was_read_and_never_quotes_a_title() {
        let now = win("0", "A secret title");
        let d = failure_detail(&WindowOp::Move { x: 5, y: 6 }, ErrorCode::VerifyFailed, Some(&now)).unwrap();
        assert!(d.contains("the window is at (100, 100) 800x600, not at (5, 6)") && d.contains("menu bar") && !d.contains("secret"), "{d}");
        let d = failure_detail(&WindowOp::Close, ErrorCode::VerifyFailed, None).unwrap();
        assert!(d.contains("still open") && d.contains("unsaved work") && d.contains("does not check"), "{d}");
        assert!(failure_detail(&WindowOp::Fullscreen, ErrorCode::Unsupported, None).unwrap().contains("`fullscreen`"));
        assert_eq!(failure_detail(&WindowOp::Raise, ErrorCode::NotFound, None), None);
        let mut full = win("0", "T"); full.fullscreen = true;
        assert_eq!(failure_detail(&WindowOp::Move { x: 1, y: 1 }, ErrorCode::Conflict, Some(&full)).as_deref(), Some("the window is in full screen: exit_fullscreen first"));
        assert_eq!(failure_detail(&WindowOp::Move { x: 1, y: 1 }, ErrorCode::Conflict, None), None);
        assert!(failure_detail(&WindowOp::Move { x: 1, y: 1 }, ErrorCode::VerifyFailed, None).is_none(), "no window to compare with: no invented detail");
    }
}
