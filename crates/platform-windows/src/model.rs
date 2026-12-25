//! Walking and acting on a UI Automation tree, written against the `Uia` trait so it can be
//! tested with an in-memory tree and run for real against `IUIAutomation` (`bus.rs`).
use crate::input::{exe_alias, KeyEvent};
use crate::roles::{ax_role, is_row};
use deskhand_core::{
    child_id, clip_for_children, off_screen, parse_path, snippet, Action, Bounds, Check, ElementId, ErrorCode, Event, EventKind,
    EventSink, Foreground, Node, Outcome, Platform, Subscription,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A UI Automation element. On the real bus this is the element's runtime id; in tests, an index.
pub type El = String;

pub(crate) const MAX_NODES: usize = 2000;
/// Lists and tables longer than this apply the visible-rows + header rule (same threshold as macOS, R2.11).
const VISIBLE_ROW_THRESHOLD: usize = 20;
/// Most on-screen elements a cached read walks before it is cut (what is past the limit is counted as left out).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const MAX_CACHE_ITEMS: usize = 20_000;
pub(crate) const MAX_DEPTH: usize = 12;
/// Two identical events closer together than this are one change seen by two listeners.
const DUPLICATE_WINDOW: Duration = Duration::from_millis(150);

/// A change UI Automation reported, before we turn it into an `Event`.
/// `kind` is one of `value`, `name`, `focus`, `window_open`, `window_close`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawEvent {
    pub kind: String,
    pub source: El,
}

/// Called from UI Automation's thread for every raw event of one application.
pub type RawSink = Box<dyn Fn(RawEvent) + Send + Sync>;

/// One node from a bulk UI Automation `CacheRequest` (`FindAllBuildCache` / `BuildUpdatedCache`),
/// carrying every property `UiaPlatform::read` needs without further COM calls.
#[derive(Debug, Clone)]
pub struct CachedTree {
    pub el: El,
    pub name: String,
    pub control_type: u32,
    pub is_offscreen: Option<bool>,
    pub bounds: Option<Bounds>,
    pub is_password: bool,
    pub is_multiline: bool,
    /// `WindowPattern.IsModal`: false for what has no window pattern.
    pub is_modal: bool,
    pub can_value: bool,
    /// `None` when `is_password` is true or there is no `ValuePattern`.
    pub value: Option<String>,
    pub children: Vec<CachedTree>,
    /// Total direct children (equals `children.len()` unless truncated at `MAX_DEPTH`).
    pub child_count: usize,
    /// On a window: the `BuildUpdatedCache` calls its read took (`Metrics.platform_calls`). 0 counts as one.
    pub cache_calls: u64,
}

/// The questions we ask UI Automation. A failure to answer about one element (it vanished,
/// the app is busy) comes back as `None`/empty, not as a reason to abandon the whole tree.
pub trait Uia: Send + Sync {
    /// Top-level windows whose process image name (without `.exe`) is exactly `app`.
    fn windows(&self, app: &str) -> Result<Vec<El>, ErrorCode>;
    /// Whether bulk `CacheRequest` reads should be attempted (false when `DESKHAND_NO_CACHE=1`).
    fn use_cache(&self) -> bool { true }
    /// Bulk-read all top-level windows of `app` and their subtrees with a `CacheRequest`.
    /// `Unsupported` when caching is unavailable or fails, so the caller falls back to per-node reads.
    fn cached_windows(&self, _app: &str) -> Result<Vec<CachedTree>, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    /// Process names (without `.exe`) that own a top-level window, for `doctor`.
    fn app_names(&self) -> Result<Vec<String>, ErrorCode>;
    /// Every process that owns a top-level window, as `(name without .exe, pid)`, once per process. `windows(app)` also takes
    /// `Name#pid` and then means that process's windows only, and refuses a bare name that two processes go by (see
    /// `deskhand_core::select_instance`). Default: not known, and `list_apps` gives names only.
    fn processes(&self) -> Result<Vec<(String, u32)>, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The process id that owns the foreground window (`GetForegroundWindow`); `None` when it cannot be told.
    fn foreground_pid(&self) -> Option<u32> { None }
    fn name(&self, el: &El) -> Option<String>;
    fn control_type(&self, el: &El) -> u32;
    /// `None` when the toolkit did not say (keep the element). `Some(true)` is off-screen.
    fn is_offscreen(&self, el: &El) -> Option<bool>;
    /// Where the element is on screen (`CurrentBoundingRectangle`, already in screen coordinates). One
    /// property read, with no pattern check first. An empty rectangle, which UI Automation gives to
    /// what has no position (and to off-screen elements), is `None`, so such an element is never judged
    /// off-screen by it. Default: not known.
    fn bounds(&self, _el: &El) -> Option<Bounds> { None }
    fn is_password(&self, el: &El) -> bool;
    fn is_multiline(&self, el: &El) -> bool;
    /// `WindowPattern.IsModal` of a window: the rest of the application cannot be used until it is dismissed (a `MessageBox`,
    /// a `ShowDialog`). False without the pattern, and by default (a transport that cannot tell scopes nothing).
    fn is_modal(&self, _el: &El) -> bool { false }
    fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode>;
    /// Current value, already hiding passwords. `None` when there is no Value pattern.
    fn value(&self, el: &El) -> Option<String>;
    fn can_value(&self, el: &El) -> bool;
    /// Replace the whole value. `ValuePattern.SetValue` does not insert.
    fn set_value(&self, el: &El, text: &str) -> Result<(), ErrorCode>;
    /// Replace `len` UTF-16 units from `start` (`None`: to the end of the text) of a classic Win32 edit control with `text`, by window
    /// messages (`EM_SETSEL`, then `EM_REPLACESEL`) instead of the pattern. For such a control (a plain `Edit`, a WinForms text box)
    /// UI Automation's own proxy brings the control's window forward when it is asked to write (seen live, R5.2), which a background
    /// action must not do; a message to the window reaches it where it is. The caret ends after the inserted text (unlike
    /// `WM_SETTEXT`, which puts it back at the start; a message write also moves or clears the person's own selection in the edit) and the app's own undo keeps the edit. `Unsupported` for anything that is not
    /// such a control (a rich edit is not: it would read RTF), and for one that is read-only, a password, disabled or in a disabled
    /// window (`input::quiet_edit_allowed`); `Unavailable` when the window did not take the messages (a hung app, a higher integrity
    /// level). The caller falls back to `set_value` for either.
    fn replace_text_quiet(&self, _el: &El, _start: usize, _len: Option<usize>, _text: &str) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Press a classic Win32 button by posting it `BM_CLICK`, for the same reason: UI Automation's `Invoke` on such a button
    /// brings its window forward. Posted, not sent, so a click handler that opens a dialog does not hold the caller, and it is
    /// not known whether the button took it. Reached only through `Click`, which needs `can_invoke`: if the proxy exposes Invoke for a check box or
    /// a radio button, `BM_CLICK` is its own click (it toggles or selects), as `Toggle` or `Select` would have, but the press then
    /// loses the Toggle state read-back. Same `Unsupported` and `Unavailable` as `replace_text_quiet`.
    fn click_quiet(&self, _el: &El) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    fn can_invoke(&self, el: &El) -> bool;
    fn invoke(&self, el: &El) -> Result<(), ErrorCode>;
    /// Process name (without `.exe`) of the foreground window, if we can tell.
    fn foreground(&self) -> Option<String>;
    /// The foreground window as `(process name without .exe, window handle)`: `GetForegroundWindow` and the owning
    /// process, with no UI Automation call, so it is cheap enough for the focus watch to ask every 15 ms. The handle
    /// is opaque (an `HWND` on the real bus) and 0 when the transport has none; `set_foreground` takes it back.
    /// Default: the name from `foreground()` and no handle.
    fn foreground_window(&self) -> Option<(String, u64)> { self.foreground().map(|n| (n, 0)) }
    /// Ask Windows to make the window `handle` (from `foreground_window`) the foreground window, by
    /// `SetForegroundWindow` and nothing else: no input is synthesised, no thread is attached, no lock timeout is
    /// changed. `app` is the process the handle was seen to belong to: a handle that now belongs to another process (the
    /// window was closed and its number reused) is `Err(NotFound)`, as is one that is gone, hidden or minimised. Windows
    /// may refuse (the foreground lock): `Err(Unavailable)`. `Ok` means the call was accepted, not that the window is in
    /// front: the caller reads `foreground_window` afterwards.
    fn set_foreground(&self, _handle: u64, _app: &str) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    fn diagnostics(&self) -> Vec<Check>;
    fn watch(&self, app: &str, sink: RawSink) -> Result<Box<dyn FnOnce() + Send>, ErrorCode> {
        let _ = (app, sink);
        Err(ErrorCode::Unsupported)
    }

    // ---- input beyond the tree (see `act.rs`) -------------------------------------------------------
    // Every default says "this transport cannot": the action is then `unsupported`, never approximated.

    /// `ScrollItemPattern.ScrollIntoView`. `Unsupported` when the element has no such pattern.
    fn scroll_into_view(&self, _el: &El) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// `IUIAutomationElement::SetFocus`. `Unsupported` when the element cannot take the keyboard focus.
    fn set_focus(&self, _el: &El) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// `CurrentHasKeyboardFocus`.
    fn has_focus(&self, _el: &El) -> Option<bool> { None }
    /// `ExpandCollapsePattern.Expand`. `Unsupported` when the element has no such pattern.
    fn expand(&self, _el: &El) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Whether the element's `ExpandCollapseState` is expanded; `None` without the pattern.
    fn is_expanded(&self, _el: &El) -> Option<bool> { None }
    /// The `RangeValuePattern` numbers; `None` without the pattern.
    fn range(&self, _el: &El) -> Option<RangeInfo> { None }
    /// `RangeValuePattern.SetValue`.
    fn set_range(&self, _el: &El, _value: f64) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The text control's selection as `(start, length)` in UTF-16 units (a caret has length 0), from
    /// `TextPattern`; `None` when it cannot be told.
    fn selection(&self, _el: &El) -> Option<(usize, usize)> { None }
    /// Select `len` UTF-16 units from `start` (`len` 0 puts the caret there) through `TextPattern`.
    fn select_text(&self, _el: &El, _start: usize, _len: usize) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The text of the first selection range, through `TextPattern`; `None` when there is none.
    fn selected_text(&self, _el: &El) -> Option<String> { None }
    /// The control of `app` that has the keyboard focus, if it can be told.
    fn focused(&self, _app: &str) -> Option<El> { None }
    /// How long, in seconds, the *person* has been away from the keyboard and mouse. Input we sent
    /// ourselves does not count (see `input::human_idle_ms`). `None` when it cannot be read, or nobody
    /// has used the machine since our own last input.
    fn idle_secs(&self) -> Option<f64> { None }
    /// Send these key events to whatever window is in the foreground (`SendInput`). The caller has already
    /// checked that this is the app it means: this method does not look.
    fn send_keys(&self, _events: &[KeyEvent]) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Ask Windows to make this top-level window the foreground window. Windows may refuse (the foreground
    /// lock); the caller reads `foreground()` to see whether it happened.
    fn activate_window(&self, _el: &El) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Start a program by its (already validated) name and say its process id. `NotFound` if there is none.
    fn spawn(&self, _program: &str) -> Result<u32, ErrorCode> { Err(ErrorCode::Unsupported) }

    // ---- window management (R3.6, see `window.rs`) ----------------------------------------------------

    /// What the top-level window's `WindowPattern` and `TransformPattern` say now. `None`: it has no `WindowPattern`
    /// (a pane, or something that is not a window), so there is nothing to manage.
    fn window_facts(&self, _el: &El) -> Option<WindowFacts> { None }
    /// One window write: `WindowPattern.SetWindowVisualState` (minimize, restore) and `Close`, `TransformPattern.Move`
    /// and `Resize`, and a z-order raise through `SetWindowPos` with `SWP_NOACTIVATE` (UI Automation has no raise). Never
    /// reads back (the caller does), and never activates a window. `Unsupported`: the window's patterns do not allow it.
    fn window_write(&self, _el: &El, _op: &deskhand_core::WindowOp) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Why a call failed `unavailable` (COM failure, UIPI elevation block). Default: none.
    fn unavailable_detail(&self, _app: &str) -> Option<String> { None }
    /// Whether this transport may be used from several threads at once, each for its own app (F5): the hub then makes an action's, a
    /// read's and a `capability`'s call without its lock, so a hung app holds up only its own thread. Default: no, and every call is made
    /// under the hub lock. The real bus says yes (UI Automation's `CUIAutomation` is the free-threaded object; see `bus.rs`).
    fn concurrent(&self) -> bool { false }
    /// Called first thing in every call the hub makes without its lock, on whichever thread that is: a transport whose API needs
    /// something set up per thread (COM) does it here. Default: nothing.
    fn enter_thread(&self) {}
    /// Why an empty or near-empty tree happened (window minimized, UIPI/elevation, Electron). Default: none.
    fn empty_tree_cause(&self, _app: &str) -> Option<deskhand_core::EmptyTreeCause> { None }
    /// The reader of text from a window's pixels (R2.6), if this transport has one: the real bus gives `Windows.Media.Ocr` over a
    /// `PrintWindow` picture, a mock gives canned answers. Default: none, and `ocr` is `unsupported`.
    fn ocr_provider(&self) -> Option<Box<dyn deskhand_core::PixelProvider>> { None }
    /// Wait; a mock does not.
    fn sleep(&self, d: Duration) { std::thread::sleep(d) }
}

/// What `RangeValuePattern` reports for a slider, scroll bar or spinner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangeInfo {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub small_change: f64,
    pub read_only: bool,
}

/// What UI Automation's window patterns say about one top-level window (R3.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowFacts {
    /// `WindowPattern.CurrentWindowVisualState` is minimized.
    pub minimized: bool,
    /// `WindowPattern.CurrentCanMinimize`.
    pub can_minimize: bool,
    /// `TransformPattern.CurrentCanMove`; false without the pattern.
    pub can_move: bool,
    /// `TransformPattern.CurrentCanResize`; false without the pattern.
    pub can_resize: bool,
    /// No visible, un-minimized window of the same process is above it in the z-order: what a raise puts it at.
    pub top: bool,
    /// It is the foreground window.
    pub foreground: bool,
}

pub struct UiaPlatform<B: Uia> {
    pub uia: Arc<B>,
    /// What the event translators' window-list caches count into (`Platform::cache_stats`, R5.5).
    cache_counters: Arc<deskhand_core::CacheCounters>,
    /// Who is in front, remembered with their windows for the hand-back (R5.2); also what the focus watch reads.
    front: Arc<crate::focus::WinFront<B>>,
    /// The focus watch's thread, started by the first action it is asked to watch (R5.2). Shared with the handle the hub calls without
    /// its lock (`UiaLive`).
    focus: Arc<std::sync::OnceLock<deskhand_core::FocusMonitor>>,
    /// UI Automation calls made during tree reads (`Platform::platform_calls`, R0.5).
    calls: Arc<deskhand_core::CallCounter>,
}

/// How long one listing of an app's top-level windows serves the events of a burst (R5.5, F24).
const WINDOW_LIST_TTL: Duration = Duration::from_millis(150);

impl<B: Uia + 'static> UiaPlatform<B> {
    fn monitor(&self) -> &deskhand_core::FocusMonitor {
        self.focus.get_or_init(|| deskhand_core::FocusMonitor::spawn(Arc::clone(&self.front) as Arc<dyn deskhand_core::FrontSource>))
    }
}

impl<B: Uia> UiaPlatform<B> {
    /// Is `app` in front? `Name#pid` is in front only if that very process owns the foreground window.
    fn front_of(&self, app: &str) -> Foreground {
        let (name, pid) = deskhand_core::split_instance(app);
        match self.uia.foreground() {
            Some(f) if f == name => match (pid, self.uia.foreground_pid()) {
                (None, _) => Foreground::InFront,
                (Some(want), Some(have)) => if want == have { Foreground::InFront } else { Foreground::NotInFront },
                (Some(_), None) => Foreground::Unknown,
            },
            Some(_) => Foreground::NotInFront,
            None => Foreground::Unknown,
        }
    }

    /// A second handle on the same platform: everything it holds is shared (the transport, the front, the focus watch, the counters), so
    /// a call made through it is a call of this one.
    fn handle(&self) -> Self {
        Self { uia: Arc::clone(&self.uia), cache_counters: Arc::clone(&self.cache_counters), front: Arc::clone(&self.front), focus: Arc::clone(&self.focus), calls: Arc::clone(&self.calls) }
    }

    pub fn new(uia: B) -> Self {
        let uia = Arc::new(uia);
        Self { front: Arc::new(crate::focus::WinFront::new(Arc::clone(&uia))), uia, cache_counters: deskhand_core::CacheCounters::new(), focus: Arc::new(std::sync::OnceLock::new()), calls: deskhand_core::CallCounter::new() }
    }

    pub(crate) fn resolve(&self, app: &str, id: &str) -> Result<El, ErrorCode> {
        let path = parse_path(id).ok_or(ErrorCode::InvalidInput)?;
        let mut it = path.into_iter();
        let first = it.next().ok_or(ErrorCode::InvalidInput)?;
        let mut el = self.uia.windows(app)?.into_iter().nth(first).ok_or(ErrorCode::NotFound)?;
        for i in it {
            el = self.uia.children(&el)?.into_iter().nth(i).ok_or(ErrorCode::NotFound)?;
        }
        Ok(el)
    }

    /// `clip`: `None` reads everything; `Some(area)` (the compact view) skips what lies outside `area`
    /// (itself `None` until a window sets it). Skipped elements cost no node budget and their parent counts
    /// them in `collapsed`. When reading via `NodeSource::Cached`, all properties and children come
    /// from the `CacheRequest` snapshot with no further COM calls.
    fn build_node(&self, src: NodeSource<'_>, id: String, depth: usize, budget: &mut usize, clip: Option<Option<Bounds>>, keep_header: bool) -> Read {
        let offscreen = match src {
            NodeSource::Cached(c) => c.is_offscreen,
            NodeSource::Live(el) => {
                self.calls.inc();
                self.uia.is_offscreen(el)
            }
        };
        let mut control = match src {
            NodeSource::Cached(c) => Some(c.control_type),
            NodeSource::Live(_) => None,
        };
        let mut forced = false;
        let mut child_clip_override = false;
        // Off-screen elements are out of the agent's view. A toolkit that reports nothing
        // (`None`) is kept: we cannot tell, same as the Linux backend.
        if !visible(offscreen) {
            // WinForms' ListView, WPF's ListBox and DataGrid and WinUI's ListView mark a row scrolled out of view off screen,
            // instead of leaving it on screen at a position outside the viewport. In the compact view such a row is counted
            // like one at that position; anything else that is off screen (a closed menu, a hidden pane, a scroll bar that is
            // not shown) is out of the agent's view and not counted, except the header of a long list, which is kept (R2.11).
            let ct = match control {
                Some(ct) => ct,
                None if keep_header || clip.is_some() => match src {
                    NodeSource::Live(el) => {
                        self.calls.inc();
                        let c = self.uia.control_type(el);
                        control = Some(c);
                        c
                    }
                    NodeSource::Cached(c) => c.control_type,
                },
                None => 0,
            };
            if keep_header && is_header(ct) {
                forced = true;
                child_clip_override = true;
            } else {
                return Read::NotShowing { row: clip.is_some() && is_row(ct) };
            }
        }
        let bounds = match src {
            NodeSource::Cached(c) => c.bounds.filter(Bounds::has_area),
            NodeSource::Live(el) => {
                self.calls.inc();
                self.uia.bounds(el)
            }
        };
        let (control, multiline) = match src {
            NodeSource::Cached(c) => (c.control_type, c.is_multiline),
            NodeSource::Live(el) => {
                let ct = match control {
                    Some(ct) => ct,
                    None => {
                        self.calls.inc();
                        self.uia.control_type(el)
                    }
                };
                // a modal window UI Automation lists below its owner is what the person has to answer wherever it is
                // (R2.2), so the owner's area does not judge it (only asked of what would be dropped)
                if depth > 1 && clip.is_some_and(|c| off_screen(bounds, c)) && !(ct == crate::roles::WINDOW && {
                    self.calls.inc();
                    self.uia.is_modal(el)
                }) {
                    if keep_header && is_header(ct) {
                        forced = true;
                        child_clip_override = true;
                    } else {
                        return Read::ScrolledOut;
                    }
                }
                self.calls.inc();
                (ct, self.uia.is_multiline(el))
            }
        };
        // the windows themselves are never skipped; below them, what is outside the visible area is, except a modal window
        // (R2.2, as above)
        if matches!(src, NodeSource::Cached(_)) && depth > 1 && clip.is_some_and(|c| off_screen(bounds, c)) && !self.is_modal_window(src) {
            if keep_header && is_header(control) {
                forced = true;
                child_clip_override = true;
            } else {
                return Read::ScrolledOut;
            }
        }
        *budget = budget.saturating_sub(1);
        let role = ax_role(control, multiline);
        let child_clip = if child_clip_override { None } else { clip.map(|c| clip_children(depth, role, bounds, c)) };
        let mut node = Node::new(id.clone(), role);
        // R2.2: only a window can be modal, so no other element costs the question
        node.modal = role == "AXWindow" && match src {
            NodeSource::Cached(c) => c.is_modal,
            NodeSource::Live(el) => {
                self.calls.inc();
                self.uia.is_modal(el)
            }
        };
        node.bounds = bounds;
        node.title = match src {
            NodeSource::Cached(c) => c.name.clone(),
            NodeSource::Live(el) => {
                self.calls.inc();
                self.uia.name(el).unwrap_or_default()
            }
        };
        node.value = match src {
            NodeSource::Cached(c) => cached_readable_value(c, role),
            NodeSource::Live(el) => readable_value(&*self.uia, el, role, Some(&self.calls)),
        };
        match src {
            NodeSource::Cached(c) if depth >= MAX_DEPTH => {
                node.collapsed = c.child_count;
            }
            NodeSource::Cached(c) => {
                // a cached read cut at its limits keeps the real count: what it did not read is left out, and said so
                node.collapsed += c.child_count.saturating_sub(c.children.len());
                let is_long_rows = clip.is_some() && is_rows_container(c.control_type) && c.children.len() > VISIBLE_ROW_THRESHOLD;
                let only = if is_long_rows {
                    cached_visible_row_indexes(&c.children, child_clip.flatten())
                } else {
                    None
                };
                match only {
                    Some((keep, hidden)) => {
                        node.collapsed += hidden;
                        if hidden > 0 {
                            node.note = Some(deskhand_core::VISIBLE_ROWS_NOTE.into());
                        }
                        for (n, i) in keep.iter().copied().enumerate() {
                            if *budget == 0 {
                                node.collapsed += keep.len() - n;
                                break;
                            }
                            let child = &c.children[i];
                            let is_hdr = is_header(child.control_type);
                            match self.build_node(NodeSource::Cached(child), child_id(&id, i), depth + 1, budget, if is_hdr { None } else { child_clip }, is_hdr) {
                                Read::Node { node: cn, .. } => node.children.push(cn),
                                Read::ScrolledOut | Read::NotShowing { .. } => node.collapsed += 1,
                            }
                        }
                    }
                    None => {
                        let before_collapsed = node.collapsed;
                        for (i, child) in c.children.iter().enumerate() {
                            if *budget == 0 {
                                node.collapsed += c.children.len() - i;
                                break;
                            }
                            match self.build_node(NodeSource::Cached(child), child_id(&id, i), depth + 1, budget, child_clip, false) {
                                Read::Node { node: n, .. } => node.children.push(n),
                                Read::ScrolledOut => node.collapsed += 1,
                                Read::NotShowing { row: true } if holds_rows(role) => node.collapsed += 1,
                                // a long list with no row in view: the live read keeps its header, then drops and counts it
                                Read::NotShowing { .. } if is_long_rows && is_header(child.control_type) => node.collapsed += 1,
                                Read::NotShowing { .. } => {}
                            }
                        }
                        if is_long_rows && node.collapsed > before_collapsed {
                            node.note = Some(deskhand_core::VISIBLE_ROWS_NOTE.into());
                        }
                    }
                }
            }
            NodeSource::Live(el) => {
                self.calls.inc();
                let kids = self.uia.children(el).unwrap_or_default();
                if depth >= MAX_DEPTH {
                    node.collapsed = kids.len(); // at least this many: what is below was not read
                } else {
                    let is_long_rows = clip.is_some() && is_rows_container(control) && kids.len() > VISIBLE_ROW_THRESHOLD;
                    let before_collapsed = node.collapsed;
                    let mut kept_non_header = 0usize;
                    let mut forced_positions: Vec<usize> = Vec::new();
                    for (i, c) in kids.iter().enumerate() {
                        if *budget == 0 {
                            node.collapsed += kids.len() - i; // siblings cut by the node budget
                            break;
                        }
                        match self.build_node(NodeSource::Live(c), child_id(&id, i), depth + 1, budget, child_clip, is_long_rows) {
                            Read::Node { node: n, forced: child_forced } => {
                                if child_forced {
                                    forced_positions.push(node.children.len());
                                } else if is_long_rows {
                                    kept_non_header += 1;
                                }
                                node.children.push(n);
                            }
                            Read::ScrolledOut => node.collapsed += 1,
                            Read::NotShowing { row: true } if holds_rows(role) => node.collapsed += 1,
                            Read::NotShowing { .. } => {} // left out silently, as before
                        }
                    }
                    if is_long_rows && kept_non_header == 0 && !forced_positions.is_empty() {
                        for idx in forced_positions.into_iter().rev() {
                            node.children.remove(idx);
                            node.collapsed += 1;
                        }
                    }
                    if is_long_rows && node.collapsed > before_collapsed {
                        node.note = Some(deskhand_core::VISIBLE_ROWS_NOTE.into());
                    }
                }
            }
        }
        Read::Node { node, forced }
    }

    /// Whether `src` is a window whose `WindowPattern.IsModal` is true (R2.2).
    fn is_modal_window(&self, src: NodeSource<'_>) -> bool {
        match src {
            NodeSource::Cached(c) => c.control_type == crate::roles::WINDOW && c.is_modal,
            NodeSource::Live(el) => {
                self.calls.inc();
                if self.uia.control_type(el) != crate::roles::WINDOW { return false; }
                self.calls.inc();
                self.uia.is_modal(el)
            }
        }
    }

    fn read(&self, app: &str, prune: bool) -> Result<Node, ErrorCode> {
        let mut budget = MAX_NODES;
        let mut node = Node::new("", "AXApplication");
        node.title = app.to_string();
        if self.uia.use_cache() {
            self.calls.inc(); // FindAllBuildCache
            if let Ok(windows) = self.uia.cached_windows(app) {
                self.calls.add(windows.iter().map(|w| w.cache_calls.max(1)).sum::<u64>()); // BuildUpdatedCache calls
                if windows.is_empty() {
                    return Err(ErrorCode::NotFound);
                }
                for (i, w) in windows.iter().enumerate() {
                    if budget == 0 {
                        break;
                    }
                    if let Read::Node { node: n, .. } = self.build_node(NodeSource::Cached(w), child_id("", i), 1, &mut budget, prune.then_some(None), false) {
                        node.children.push(n);
                    }
                }
                return Ok(node);
            }
        }
        self.calls.inc();
        let windows = self.uia.windows(app)?;
        if windows.is_empty() {
            return Err(ErrorCode::NotFound);
        }
        for (i, w) in windows.iter().enumerate() {
            if budget == 0 {
                break;
            }
            if let Read::Node { node: n, .. } = self.build_node(NodeSource::Live(w), child_id("", i), 1, &mut budget, prune.then_some(None), false) {
                node.children.push(n);
            }
        }
        Ok(node)
    }
}

#[derive(Clone, Copy)]
enum NodeSource<'a> {
    Live(&'a El),
    Cached(&'a CachedTree),
}

/// What reading one element came to.
enum Read {
    Node { node: Node, forced: bool },
    /// Off-screen by UI Automation's own flag: out of the agent's view, not counted, unless it is a row (a list item, a tree
    /// item or a data item) of a list, tree or table and the view is the compact one: a row a toolkit marks off screen was
    /// scrolled out, and is counted. (A closed combo box's list items are rows too, but their parent is not a list.)
    NotShowing { row: bool },
    /// On screen, but outside the window or scrolled out of its scroll area, in the compact view: counted.
    ScrolledOut,
}

fn is_rows_container(control: u32) -> bool {
    matches!(control, crate::roles::LIST | crate::roles::TREE | crate::roles::TABLE | crate::roles::DATA_GRID)
}

fn is_header(control: u32) -> bool {
    matches!(control, crate::roles::HEADER | crate::roles::HEADER_ITEM)
}

/// Same rule as macOS `visible_children` (R2.11): keep only the visible rows and header(s), by their real
/// child index, and report how many were left out.
fn visible_children(total: usize, visible: &[usize], headers: &[usize]) -> Option<(Vec<usize>, usize)> {
    if visible.is_empty() || visible.len() >= total {
        return None;
    }
    let mut keep: Vec<usize> = visible
        .iter()
        .copied()
        .chain(headers.iter().copied())
        .filter(|&i| i < total)
        .collect();
    keep.sort_unstable();
    keep.dedup();
    let hidden = total - keep.len();
    (hidden > 0).then_some((keep, hidden))
}

fn cached_visible_row_indexes(kids: &[CachedTree], clip: Option<Bounds>) -> Option<(Vec<usize>, usize)> {
    let mut visible_rows = Vec::new();
    let mut headers = Vec::new();
    for (i, ch) in kids.iter().enumerate() {
        if is_header(ch.control_type) {
            headers.push(i);
        } else if visible(ch.is_offscreen) && !off_screen(ch.bounds.filter(Bounds::has_area), clip) {
            visible_rows.push(i);
        }
    }
    visible_children(kids.len(), &visible_rows, &headers)
}

/// Whether a cached read fetches what is below an element: not below one that is off screen, except a header, which the
/// read keeps (and reads into) even when scrolled out (R2.11). One rule for the live bus and the mock.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn cache_reads_below(offscreen: Option<bool>, control: u32) -> bool {
    visible(offscreen) || is_header(control)
}

/// Whether a node of this role holds rows that are counted when a toolkit marks them off screen: a list, tree or table.
fn holds_rows(role: &str) -> bool {
    matches!(role, "AXList" | "AXTable")
}

/// The visible area for the children of an element: what the shared rule says (the window, narrowed by scroll panes), and also
/// a table or data grid's own rectangle. On Windows that rectangle is the viewport the control shows (WinForms' DataGridView),
/// not the height of all its rows: a data grid does not flag its rows below the viewport as off screen, they sit at positions
/// below the grid and, with only the window to clip them, 10 rows under a 150 px grid were read as rows in view (R2.10, seen on
/// the `windows-uia-toolkits` job). Only tables: a list's children may legitimately lie outside its rectangle (a web page's
/// submenu or flyout under a `ul`), and the lists that were seen (ListView, ListBox, WinUI's ListView) flag their own rows.
fn clip_children(depth: usize, role: &str, bounds: Option<Bounds>, clip: Option<Bounds>) -> Option<Bounds> {
    let area = clip_for_children(depth, role, bounds, clip);
    match bounds.filter(Bounds::has_area) {
        Some(b) if role == "AXTable" => Some(area.map_or(b, |c| c.intersection(&b))),
        _ => area,
    }
}

fn visible(offscreen: Option<bool>) -> bool {
    offscreen != Some(true)
}

/// The text a read would show: a text field or area that has a value, never a password.
/// One rule for the tree and for events.
fn readable_value<B: Uia>(uia: &B, el: &El, role: &str, calls: Option<&deskhand_core::CallCounter>) -> Option<String> {
    if !matches!(role, "AXTextField" | "AXTextArea") {
        return None;
    }
    if let Some(c) = calls { c.inc(); }
    if uia.is_password(el) {
        return None;
    }
    if let Some(c) = calls { c.inc(); }
    if !uia.can_value(el) {
        return None;
    }
    if let Some(c) = calls { c.inc(); }
    uia.value(el)
}

/// Fail-closed value guard for the cached path: never exposes a value for a password field or non-text control.
fn cached_readable_value(c: &CachedTree, role: &str) -> Option<String> {
    if !matches!(role, "AXTextField" | "AXTextArea") || c.is_password || !c.can_value {
        return None;
    }
    c.value.clone()
}

fn id_of<B: Uia>(uia: &B, windows: &[El], target: &El) -> Option<String> {
    fn go<B: Uia>(uia: &B, el: &El, target: &El, id: String, depth: usize, budget: &mut usize) -> Option<String> {
        if el == target {
            return Some(id);
        }
        if depth >= MAX_DEPTH {
            return None;
        }
        for (i, c) in uia.children(el).unwrap_or_default().iter().enumerate() {
            if *budget == 0 {
                return None;
            }
            *budget -= 1;
            if let Some(found) = go(uia, c, target, child_id(&id, i), depth + 1, budget) {
                return Some(found);
            }
        }
        None
    }
    let mut budget = MAX_NODES;
    for (i, w) in windows.iter().enumerate() {
        if let Some(found) = go(uia, w, target, child_id("", i), 1, &mut budget) {
            return Some(found);
        }
    }
    None
}

/// An app's top-level windows by app name, kept for `WINDOW_LIST_TTL`.
type WindowCache = deskhand_core::enumcache::EnumCache<String, Vec<El>>;

fn translate<B: Uia>(uia: &B, app: &str, raw: &RawEvent, windows_cache: &mut WindowCache) -> Option<Event> {
    if raw.kind == "window_close" {
        windows_cache.clear(); // the set of windows just changed
        return Some(Event::new(app, EventKind::ElementDestroyed));
    }
    let kind = match raw.kind.as_str() {
        "window_open" => EventKind::WindowCreated,
        "focus" => EventKind::FocusChanged,
        "value" => EventKind::ValueChanged,
        "name" => EventKind::TitleChanged,
        _ => return None,
    };
    // Find the element in the tree *before* asking anything about it: the bus can only answer for
    // elements it has enumerated, and an unanswered question reads as "visible, not a password,
    // role unknown". An element we cannot place in the tree is one the agent could never address,
    // so it is dropped rather than described from defaults.
    // The list of windows is what a burst of events (one per key typed) asked for again and again. A listing a moment old serves a
    // value or name change; an event that can change the set or the order of windows (one opened, focus moved) always lists afresh,
    // and an element a cached listing does not hold is looked for in a fresh one before it is given up on.
    let now = Instant::now();
    let key = app.to_string();
    let list = || uia.windows(app).unwrap_or_default();
    let volatile = matches!(kind, EventKind::WindowCreated | EventKind::FocusChanged);
    let (windows, from_cache) = if volatile { (windows_cache.refresh(&key, now, list), false) } else { windows_cache.get_or_fetch_from(&key, now, list) };
    let mut id = id_of(uia, &windows, &raw.source);
    if id.is_none() && from_cache {
        id = id_of(uia, &windows_cache.refresh(&key, now, list), &raw.source);
    }
    if id.is_none() && kind != EventKind::WindowCreated {
        return None;
    }
    if kind != EventKind::WindowCreated && !visible(uia.is_offscreen(&raw.source)) {
        return None;
    }
    let role = ax_role(uia.control_type(&raw.source), uia.is_multiline(&raw.source));
    let mut e = Event::new(app, kind).with_role(role);
    if let Some(id) = id {
        e = e.with_id(id);
    }
    if let Some(name) = uia.name(&raw.source).filter(|n| !n.is_empty()) {
        e = e.with_title(name);
    }
    if kind == EventKind::ValueChanged {
        if let Some(text) = readable_value(uia, &raw.source, role, None) {
            e = e.with_value(snippet(&text, 200));
        }
    }
    // a password box is an `AXTextField` here, and often not labelled "password": say so (R7.9)
    let secure = matches!(role, "AXTextField" | "AXTextArea") && uia.is_password(&raw.source);
    Some(e.with_secure(secure))
}

impl<B: Uia + 'static> Platform for UiaPlatform<B> {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.read(app, false) }

    fn pixel_provider(&self) -> Option<Box<dyn deskhand_core::PixelProvider>> { self.uia.ocr_provider() }

    /// The compact view also leaves out what is scrolled out of view (counted in `collapsed`); with
    /// `menus` everything that is on screen is read.
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        let t = self.read(app, !menus)?;
        Ok(if menus { t } else { t.compact() })
    }

    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        match action {
            Action::Click(ElementId(id)) => {
                let el = self.resolve(app, id)?;
                if !self.uia.can_invoke(&el) {
                    return Err(ErrorCode::Unsupported);
                }
                // a classic Win32 button is pressed by message: Invoke would bring its window forward (see `Uia::click_quiet`)
                if self.uia.click_quiet(&el).is_ok() {
                    return Ok(Outcome::new(format!("pressed {id}; effect not read back"), false).with_delivery("message"));
                }
                self.uia.invoke(&el)?;
                Ok(Outcome::new(format!("pressed {id}; effect not read back"), false).with_delivery("ax"))
            }
            Action::AppendText(ElementId(id), text) => {
                let el = self.resolve(app, id)?;
                // SetValue replaces the whole value, so append is "read, concatenate, write, read back".
                if !self.uia.can_value(&el) || self.uia.is_password(&el) {
                    return Err(ErrorCode::Unsupported);
                }
                let before = self.uia.value(&el).unwrap_or_default();
                let want = format!("{before}{text}");
                let delivery = self.write_range(&el, &before, before.encode_utf16().count(), Some(0), text, &want)?;
                let after = self.uia.value(&el).unwrap_or_default();
                if after == want {
                    Ok(Outcome::new(format!("appended to {id}; verified"), true).with_diff(snippet(&before, 200), snippet(&after, 200)).with_delivery(delivery))
                } else {
                    Err(ErrorCode::VerifyFailed)
                }
            }
            Action::Perform(ElementId(id), verb) => self.perform(app, id, verb),
            Action::TypeText(text) => self.type_text(app, text),
            Action::Key(spec) => self.press_key(app, spec),
            Action::Launch { activate } => self.launch(app, *activate),
            Action::Activate => self.activate(app),
            Action::Window { id, title, op } => self.manage_window(app, id, title.as_deref(), op), // R3.6, `window.rs`
            Action::Menu { .. } | Action::Undo | Action::Pointer(_) | Action::TypeSecret { .. } | Action::Quit => Err(ErrorCode::Unsupported), // TypeSecret: r4.5, macOS only; Quit: macOS only for now
            Action::SetValue(ElementId(id), text) => {
                let el = self.resolve(app, id)?;
                if !self.uia.can_value(&el) || self.uia.is_password(&el) {
                    return Err(ErrorCode::Unsupported);
                }
                let before = self.uia.value(&el).unwrap_or_default();
                let delivery = self.write_range(&el, &before, 0, None, text, text)?;
                let after = self.uia.value(&el).unwrap_or_default();
                if after == *text {
                    Ok(Outcome::new(format!("set {id}; verified"), true).with_diff(snippet(&before, 200), snippet(&after, 200)).with_delivery(delivery))
                } else {
                    Err(ErrorCode::VerifyFailed)
                }
            }
        }
    }

    fn apps(&self) -> Result<Vec<String>, ErrorCode> {
        let mut names = self.uia.app_names()?;
        names.sort();
        names.dedup();
        Ok(names)
    }

    fn frontmost(&self) -> Option<String> {
        self.front.read()
    }

    /// The apps with a pid each (one entry per process, so an app running twice is two entries) and whether each is the one that
    /// owns the foreground window: from the foreground window, with no UI Automation call. Where the process list is not known, names only.
    fn app_infos(&self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> {
        let Ok(procs) = self.uia.processes() else {
            return Ok(self.apps()?.into_iter().map(deskhand_core::AppInfo::named).collect());
        };
        let front = self.uia.foreground_window().map(|(name, _)| name);
        let front_pid = self.uia.foreground_pid();
        let procs = procs.into_iter().map(|(name, pid)| {
            // the pid when it is known, else the name: a backend that gives no foreground pid still says which app, unless it has several
            let frontmost = match (&front, front_pid) {
                (None, _) => None,
                (Some(f), Some(fp)) => Some(*f == name && fp == pid),
                (Some(f), None) => Some(*f == name),
            };
            deskhand_core::Proc { name, pid: Some(pid), frontmost }
        }).collect();
        Ok(deskhand_core::from_processes(procs))
    }

    // ---- R5.2: the focus watch. The rules are `deskhand_core::FocusWatch`'s; the thread is `FocusMonitor`'s.
    fn focus_begin(&self, app: &str, seq: u64, before: Option<&str>) { self.monitor().begin(app, seq, before); }
    fn focus_end(&self) { if let Some(m) = self.focus.get() { m.end(); } }
    /// Each action has a window of its own (actions on different apps overlap, F5): one that returns closes its own and not another's.
    fn focus_end_for(&self, seq: u64) { if let Some(m) = self.focus.get() { m.end_seq(seq); } }
    fn focus_events(&self) -> Vec<deskhand_core::FocusEvent> { self.focus.get().map(|m| m.take_events()).unwrap_or_default() }
    fn set_focus_restore(&self, on: bool) { self.monitor().set_restore(on); }
    /// The same hand-back the focus watch does (`--foreground allow` gives the front back through it too).
    fn hand_front_back(&self, identity: &str) -> bool { self.front.hand_back(identity) }

    fn user_idle_secs(&self) -> Option<f64> { self.uia.idle_secs() }

    fn capability(&self, req: &deskhand_core::Capability) -> Result<deskhand_core::CapResult, ErrorCode> {
        match req {
            deskhand_core::Capability::Windows { app } => self.list_windows(app).map(|windows| deskhand_core::CapResult::Windows { windows }),
            _ => Err(ErrorCode::Unsupported),
        }
    }

    /// `SendInput` goes to the foreground window, so every key chord needs its app in front (whereas on
    /// macOS only `cmd` shortcuts do). A chord that is refused anyway (the Windows key, window switchers,
    /// something that is not a chord) is `NotNeeded`: the dry run's own verdict says why.
    fn foreground(&self, app: &str, action: &Action) -> Foreground {
        match action {
            Action::Key(spec) if deskhand_core::parse_chord(spec).is_some_and(|c| !deskhand_core::is_system_chord(&c)) => self.front_of(app),
            // a raise puts the window above other apps' windows, which changes what the person sees: it follows the same rule
            Action::Window { op: deskhand_core::WindowOp::Raise, .. } => self.front_of(app),
            // `SetFocus` on an element of a background app brings its window forward (seen live, R5.2), so a focus is a front action
            Action::Perform(_, deskhand_core::Verb::Focus) => self.front_of(app),
            _ => Foreground::NotNeeded,
        }
    }

    /// `notepad.exe` and `notepad` are one program: a deny written either way has to stop both.
    fn aliases(&self, app: &str) -> Vec<String> {
        exe_alias(deskhand_core::split_instance(app).0).into_iter().collect()
    }

    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        if self.uia.windows(app)?.is_empty() {
            return Err(ErrorCode::NotFound);
        }
        let (uia, name) = (Arc::clone(&self.uia), app.to_string());
        // UI Automation and the WinEvent hook can both report the same change. An event identical to
        // the one just delivered adds nothing (it describes the same state), so it is dropped.
        let last: Mutex<Option<(Event, Instant)>> = Mutex::new(None);
        let windows_cache = Mutex::new(WindowCache::new(WINDOW_LIST_TTL, Arc::clone(&self.cache_counters)));
        let cancel = self.uia.watch(
            app,
            Box::new(move |raw| {
                let Some(e) = translate(&*uia, &name, &raw, &mut windows_cache.lock().unwrap_or_else(|p| p.into_inner())) else { return };
                {
                    let mut l = last.lock().unwrap_or_else(|p| p.into_inner());
                    if l.as_ref().is_some_and(|(prev, at)| *prev == e && at.elapsed() < DUPLICATE_WINDOW) {
                        return;
                    }
                    *l = Some((e.clone(), Instant::now()));
                }
                sink(e);
            }),
        )?;
        Ok(Subscription::new(cancel))
    }

    fn cache_stats(&self) -> deskhand_core::CacheStats { self.cache_counters.stats() }
    fn platform_calls(&self) -> Option<u64> { Some(self.calls.count()) }

    // ---- R5.5 and F5: the calls the hub makes without its lock, when the transport can be used from several threads
    fn live_source(&self) -> Option<Arc<dyn deskhand_core::LiveSource>> {
        self.uia.concurrent().then(|| Arc::new(UiaLive(self.handle())) as Arc<dyn deskhand_core::LiveSource>)
    }

    fn unavailable_detail(&self, app: &str) -> Option<String> { self.uia.unavailable_detail(app).or_else(|| deskhand_core::take_ambiguous(app)) }

    fn empty_tree_cause(&self, app: &str) -> Option<deskhand_core::EmptyTreeCause> {
        if let Some(c) = self.uia.empty_tree_cause(app) {
            return Some(c);
        }
        if deskhand_core::looks_like_chromium_app(app) {
            return Some(deskhand_core::EmptyTreeCause::ElectronOptIn);
        }
        if let Ok(wins) = self.uia.windows(app) {
            if !wins.is_empty() && wins.iter().all(|w| self.uia.is_offscreen(w) == Some(true)) {
                return Some(deskhand_core::EmptyTreeCause::WindowMinimized);
            }
        }
        None
    }

    fn diagnostics(&self) -> Vec<Check> {
        let mut d = self.uia.diagnostics();
        d.push(match self.frontmost() {
            Some(app) => Check::new("focus detection", true, format!("active window belongs to {app}")),
            None => Check::new(
                "focus detection",
                true,
                "no window is active: focus_steals reads 0 (blind) until one is",
            ),
        });
        // R5.2: say what the focus watch can do here, with what one look at the front costs on this machine
        const LOOKS: u32 = 50;
        let t = Instant::now();
        let seen = (0..LOOKS).filter(|_| self.uia.foreground_window().is_some()).count();
        let per_look = t.elapsed().as_micros() as u64 / LOOKS as u64;
        d.push(Check::new(
            "focus watch",
            true,
            format!(
                "a steal is seen by reading the foreground window every 15 ms while an action runs and for 1.5 s after (one read {per_look} us{}); the front is handed back with SetForegroundWindow only, which Windows refuses unless deskhand is allowed to take the foreground (foreground lock), in which case the result says `could not hand the front back` and no other method is tried; never while you are using the keyboard or mouse",
                if seen == 0 { ", but no window is in the foreground now" } else { "" }
            ),
        ));
        d
    }
}

/// What the hub may use without its lock (R5.5, F5): the same calls `UiaPlatform` makes under it, made from the calling thread. UI
/// Automation is called from any thread (the transport says so with `Uia::concurrent` and sets up each thread in `Uia::enter_thread`),
/// and nothing here is per call: the transport's element cache, the front and the focus watch are behind their own locks.
///
/// What every app shares is not made concurrent: `SendInput` goes to whichever window is in front, so a key, typed text, a raise, an
/// activation or a launch uses the front, and the hub takes those one at a time across all apps (`uses_front`). A press, a value
/// write or a read of one app's elements is its own and runs beside any other app's. There is no quit and no typed secret on
/// Windows (`unsupported`), so those stay under the lock where they are refused at once.
struct UiaLive<B: Uia + 'static>(UiaPlatform<B>);

impl<B: Uia + 'static> deskhand_core::LiveSource for UiaLive<B> {
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> { self.0.uia.enter_thread(); Platform::tree_view(&self.0, app, menus) }
    fn can_act(&self, _app: &str) -> bool { true }
    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { self.0.uia.enter_thread(); Platform::act(&self.0, app, action) }
    fn unavailable_detail(&self, app: &str) -> Option<String> { Platform::unavailable_detail(&self.0, app) }
    fn foreground(&self, app: &str, action: &Action) -> Foreground { self.0.uia.enter_thread(); Platform::foreground(&self.0, app, action) }
    fn uses_front(&self, _app: &str, action: &Action) -> bool { uses_front(action) }
    fn can_capability(&self, req: &deskhand_core::Capability) -> bool { matches!(req, deskhand_core::Capability::Windows { .. }) }
    fn capability(&self, req: &deskhand_core::Capability) -> Result<deskhand_core::CapResult, ErrorCode> { self.0.uia.enter_thread(); Platform::capability(&self.0, req) }
    /// Listing the apps walks UI Automation's top-level windows (each asked for its process): one hung window waits the transaction timeout.
    fn can_list_apps(&self) -> bool { true }
    fn apps(&self) -> Result<Vec<String>, ErrorCode> { self.0.uia.enter_thread(); Platform::apps(&self.0) }
    fn app_infos(&self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> { self.0.uia.enter_thread(); Platform::app_infos(&self.0) }
    /// Starting a watch lists the app's windows and registers UI Automation handlers: the same free-threaded calls a read makes.
    fn can_subscribe(&self, _app: &str) -> bool { true }
    fn subscribe(&self, app: &str, sink: deskhand_core::EventSink) -> Result<deskhand_core::Subscription, ErrorCode> { self.0.uia.enter_thread(); Platform::subscribe(&self.0, app, sink) }
}

/// Whether an action goes to whichever window is in front or changes what is: see `UiaLive`.
fn uses_front(action: &Action) -> bool {
    match action {
        Action::Key(_) | Action::TypeText(_) | Action::TypeSecret { .. } | Action::Pointer(_) | Action::Launch { .. } | Action::Activate | Action::Window { .. } | Action::Quit => true,
        // giving an element the keyboard focus can bring its window forward
        Action::Perform(_, deskhand_core::Verb::Focus) => true,
        Action::Click(_) | Action::AppendText(..) | Action::SetValue(..) | Action::Perform(..) | Action::Menu { .. } | Action::Undo => false,
    }
}

/// An in-memory UI Automation tree for tests: this crate's own, and the conformance suite's (feature `testing`).
#[cfg(any(test, feature = "testing"))]
pub mod mock {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Clone)]
    pub struct Item {
        pub name: String,
        pub control: u32,
        pub password: bool,
        pub offscreen: Option<bool>,
        pub multiline: bool,
        /// A window whose `WindowPattern.IsModal` is true.
        pub modal: bool,
        pub value: Option<String>,
        pub can_value: bool,
        pub can_invoke: bool,
        pub children: Vec<usize>,
        /// What `BoundingRectangle` answers (screen coordinates); `None` for an element that has none.
        pub rect: Option<Bounds>,
        /// Has a `ScrollItemPattern`: scrolling it into view moves its rectangle to the top of the window.
        pub scrollable: bool,
        /// Can take the keyboard focus (`SetFocus`).
        pub focusable: bool,
        /// `ExpandCollapsePattern` state; `None` for an element without the pattern.
        pub expand: Option<bool>,
        /// `RangeValuePattern`; `None` for an element without the pattern.
        pub range: Option<RangeInfo>,
        /// `TextPattern` selection as `(start, length)` in UTF-16 units; `None` for an element without the pattern.
        pub selection: Option<(usize, usize)>,
        /// A top-level window that is minimized (its `WindowPattern` says so, and it is off screen).
        pub minimized: bool,
        /// A top-level window that cannot be moved or resized (`TransformPattern.CanMove` and `CanResize` are false), as a
        /// maximized one cannot.
        pub fixed: bool,
        /// A classic Win32 control with a window handle (an `Edit`, a `Button`): it takes edit messages (`EM_REPLACESEL`) / `BM_CLICK`, and
        /// UI Automation's proxy for it brings its window forward when a pattern is called (`Mock::proxy_activates`).
        pub native: bool,
        /// `ES_READONLY` / `IsReadOnly`: the pattern refuses to write it.
        pub read_only: bool,
        /// `WS_DISABLED` on the control itself.
        pub disabled: bool,
        /// A window or panel above it is disabled (the owner of an open modal dialog).
        pub blocked: bool,
        /// `EM_GETLIMITTEXT` (UTF-16 units); `None`: no limit.
        pub limit: Option<usize>,
    }

    impl Default for Item {
        fn default() -> Self {
            Self {
                name: String::new(),
                control: GROUP_PLACEHOLDER,
                password: false,
                offscreen: Some(false),
                multiline: false,
                modal: false,
                value: None,
                can_value: false,
                can_invoke: false,
                children: vec![],
                rect: None,
                scrollable: false,
                focusable: false,
                expand: None,
                range: None,
                selection: None,
                minimized: false,
                fixed: false,
                native: false,
                read_only: false,
                disabled: false,
                blocked: false,
                limit: None,
            }
        }
    }

    const GROUP_PLACEHOLDER: u32 = 50026;

    /// A text the mock OCR engine finds: (text, confidence, x, y, w, h), the box in points from the window's top left corner.
    pub type ScreenText = (String, f32, i32, i32, i32, i32);

    pub struct Mock {
        pub items: Mutex<Vec<Item>>,
        /// (process name, window indexes). Names are already without `.exe`.
        pub apps: Vec<(String, Vec<usize>)>,
        pub foreground: Mutex<Option<String>>,
        pub swallow_sets: bool,
        /// A transport that says it may not be called from several threads at once (`Uia::concurrent`).
        pub serial: bool,
        pub invokes: Mutex<HashMap<usize, u32>>,
        pub watchers: Arc<Mutex<Vec<Option<RawSink>>>>,
        pub refuse_watch: bool,
        /// Behave like the real bus: only elements that have been enumerated can be asked about; for
        /// any other the attribute questions come back as their defaults.
        pub cold: bool,
        pub seen: Mutex<std::collections::HashSet<usize>>,
        /// How many times `bounds` was asked, so a test can pin the cost of geometry.
        pub rect_calls: std::sync::atomic::AtomicUsize,
        /// Total COM-equivalent calls made to this mock (`windows`, `cached_windows`, `name`,
        /// `control_type`, `is_offscreen`, `bounds`, `is_password`, `is_multiline`, `children`,
        /// `value`, `can_value`, etc.).
        pub com_calls: std::sync::atomic::AtomicUsize,
        /// How many times the windows of an app were listed (`windows`): what an event burst used to repeat per event.
        pub window_lists: std::sync::atomic::AtomicUsize,
        /// Make `cached_windows` fail (simulates an app/provider where `CacheRequest` fails).
        pub fail_cache: bool,
        /// Fail `cached_windows` mid-way once this many elements have been read.
        pub fail_cache_after: Option<usize>,
        /// The item with the keyboard focus.
        pub focus: Mutex<Option<usize>>,
        pub swallow_focus: bool,
        pub swallow_expand: bool,
        pub swallow_range: bool,
        /// A range write that lands on the wrong number.
        pub corrupt_range: bool,
        pub swallow_select: bool,
        /// `set_value` stores something other than what it was given.
        pub corrupt_sets: bool,
        /// Programs that start but never show a window.
        pub windowless: Vec<String>,
        /// How long the person has been idle: the next answers in order, then `idle`.
        pub idle_script: Mutex<std::collections::VecDeque<Option<f64>>>,
        pub idle: Mutex<Option<f64>>,
        /// Every `send_keys` call, in order.
        pub sent: Mutex<Vec<Vec<KeyEvent>>>,
        /// Typed events change the focused control's value, as an app that takes input does.
        pub echo_keys: bool,
        /// After this key (a virtual-key code) is pressed, the focus moves to this item (Tab or Return in a form).
        pub focus_after_key: Option<(u16, usize)>,
        /// `send_keys` fails (blocked by another thread's input, or the target is elevated).
        pub refuse_keys: bool,
        /// Programs that can be started: (program as spawned, app name it then runs as, window index).
        pub programs: Vec<(String, String, usize)>,
        pub spawned: Mutex<Vec<String>>,
        /// Window indexes started by `spawn`, with the app name they belong to.
        pub started: Mutex<Vec<(String, usize)>>,
        /// Window handle of each app's main window, for `foreground_window` and `set_foreground` (R5.2).
        pub windows_by_app: Mutex<HashMap<String, u64>>,
        /// Every `set_foreground` handle, in order.
        pub set_foreground_calls: Mutex<Vec<u64>>,
        /// `set_foreground` says no, like the foreground lock does.
        pub refuse_set_foreground: std::sync::atomic::AtomicBool,
        /// `set_foreground` says yes and changes nothing.
        pub ignore_set_foreground: std::sync::atomic::AtomicBool,
        /// Processes that own a top-level window, `(name, pid)` (empty: `processes` is not known).
        pub procs: Vec<(String, u32)>,
        /// The pid that owns the foreground window.
        pub fg_pid: Mutex<Option<u32>>,
        /// Handles of windows that have been closed.
        pub gone: Mutex<Vec<u64>>,
        /// Windows (item indexes) closed by `window_write`: they are no longer listed.
        pub closed_windows: Mutex<Vec<usize>>,
        /// The window each app's z-order has on top (item index); an app not here has its first window on top.
        pub top_window: Mutex<HashMap<String, usize>>,
        /// `window_write` says yes and changes nothing, like an app that keeps its size or will not close.
        pub ignore_window_writes: std::sync::atomic::AtomicBool,
        /// Like Windows, which lists top-level windows in z-order: a minimize sends the window to the bottom of the list and a
        /// restore brings it to the top, so the positions (the window ids) of the others change under the caller.
        pub z_moves: std::sync::atomic::AtomicBool,
        /// Item index -> where it sits in the z-order (negative: above the rest, positive: below), set by `z_moves`.
        pub z_rank: Mutex<HashMap<usize, i64>>,
        /// A close that opens a "save changes?" prompt: the window stays open, but its title and place are not what they were.
        pub close_prompts: std::sync::atomic::AtomicBool,
        /// Every `window_write`, in order, as (item index, operation).
        pub window_writes: Mutex<Vec<(usize, deskhand_core::WindowOp)>>,
        /// `activate_window` does nothing, like a foreground lock.
        pub refuse_activate: bool,
        pub activated: Mutex<Vec<usize>>,
        /// Everything slept, so a test can say how long something waited without waiting.
        pub slept: Mutex<Duration>,
        /// A callback run on every `idle_secs` call, for a test that changes the world during a wait.
        #[allow(clippy::type_complexity)]
        pub on_idle: Mutex<Option<Box<dyn FnMut(&Mock) + Send>>>,
        /// What the OCR engine would find in the app's main window: (text, confidence, x, y, w, h), the box in points from the
        /// window's top left corner. The picture the mock hands the recogniser is the window at one tenth of its size.
        pub screen: Arc<Mutex<Vec<ScreenText>>>,
        /// No OCR language is installed (the recogniser cannot run: `unavailable` with the hint).
        pub no_ocr_language: bool,
        /// The window cannot be pictured (minimised, protected): `unavailable`.
        pub unpicturable: bool,
        /// Like the real proxy for a classic Win32 control: a pattern call (`set_value`, `invoke`, `set_focus`) on a `native`
        /// item brings this app to the front.
        pub proxy_activates: Option<String>,
        /// `replace_text_quiet` and `click_quiet` say the window did not take the message.
        pub refuse_quiet: bool,
        /// Every quiet write or click that was made: `replace_text` or `click`.
        pub quiet_calls: Mutex<Vec<&'static str>>,
        /// The next quiet write empties the control instead of writing (an edit that cut the text and lost the old): one time only.
        pub quiet_empties_once: std::sync::atomic::AtomicBool,
        /// After that, the window takes no more messages (it hung), so the old text has to be put back through the pattern.
        pub quiet_dies_after_empty: std::sync::atomic::AtomicBool,
        refuse_quiet_now: std::sync::atomic::AtomicBool,
    }

    impl Mock {
        /// What the real proxy for a classic Win32 control does on a pattern call: it takes the front (`proxy_activates`).
        fn proxy_pulls_forward(&self, e: &El) {
            if let Some(app) = &self.proxy_activates {
                if self.item(idx(e)).is_some_and(|i| i.native) { *self.foreground.lock().unwrap() = Some(app.clone()); }
            }
        }

        pub fn new(items: Vec<Item>, apps: Vec<(String, Vec<usize>)>) -> Self {
            Mock {
                items: Mutex::new(items),
                apps,
                foreground: Mutex::new(None),
                swallow_sets: false,
                serial: false,
                invokes: Mutex::new(HashMap::new()),
                watchers: Default::default(),
                refuse_watch: false,
                cold: false,
                seen: Default::default(),
                rect_calls: Default::default(),
                com_calls: Default::default(),
                window_lists: Default::default(),
                fail_cache: false,
                fail_cache_after: None,
                focus: Mutex::new(None),
                swallow_focus: false,
                swallow_expand: false,
                swallow_range: false,
                corrupt_range: false,
                swallow_select: false,
                corrupt_sets: false,
                windowless: vec![],
                idle_script: Default::default(),
                idle: Mutex::new(Some(60.0)),
                sent: Default::default(),
                echo_keys: false,
                refuse_keys: false,
                focus_after_key: None,
                programs: vec![],
                spawned: Default::default(),
                started: Default::default(),
                windows_by_app: Default::default(),
                set_foreground_calls: Default::default(),
                refuse_set_foreground: Default::default(),
                ignore_set_foreground: Default::default(),
                gone: Default::default(),
                procs: vec![],
                fg_pid: Mutex::new(None),
                closed_windows: Default::default(),
                top_window: Default::default(),
                ignore_window_writes: Default::default(),
                z_moves: Default::default(),
                z_rank: Default::default(),
                close_prompts: Default::default(),
                window_writes: Default::default(),
                refuse_activate: false,
                activated: Default::default(),
                slept: Mutex::new(Duration::ZERO),
                on_idle: Mutex::new(None),
                screen: Default::default(),
                no_ocr_language: false,
                unpicturable: false,
                proxy_activates: None,
                refuse_quiet: false,
                quiet_calls: Default::default(),
                quiet_empties_once: Default::default(),
                quiet_dies_after_empty: Default::default(),
                refuse_quiet_now: Default::default(),
            }
        }
        /// What the real bus does with `Name#pid`: the name, if that process exists, and a refusal of a bare name that fits two processes.
        fn instance_of<'a>(&self, app: &'a str) -> Result<&'a str, ErrorCode> {
            let name = deskhand_core::split_instance(app).0;
            if self.procs.is_empty() { return Ok(app); }
            let pids: Vec<u32> = self.procs.iter().filter(|(n, _)| n == name).map(|(_, p)| *p).collect();
            deskhand_core::select_instance(app, &pids)?;
            Ok(name)
        }
        fn app_of(&self, window: usize) -> Option<String> {
            let started = self.started.lock().unwrap();
            self.apps.iter().find(|(_, w)| w.contains(&window)).map(|(n, _)| n.clone()).or_else(|| started.iter().find(|(_, w)| *w == window).map(|(n, _)| n.clone()))
        }
        fn known(&self, e: &El) -> bool {
            !self.cold || self.seen.lock().unwrap().contains(&idx(e))
        }
        fn see(&self, e: &El) {
            self.seen.lock().unwrap().insert(idx(e));
        }
        pub fn fire(&self, kind: &str, source: usize) {
            for w in self.watchers.lock().unwrap().iter().flatten() {
                w(RawEvent { kind: kind.into(), source: el(source) });
            }
        }
        pub fn live_watchers(&self) -> usize {
            self.watchers.lock().unwrap().iter().flatten().count()
        }
        pub fn item(&self, i: usize) -> Option<Item> {
            self.items.lock().unwrap().get(i).cloned()
        }
        pub fn calls(&self) -> usize {
            self.com_calls.load(std::sync::atomic::Ordering::Relaxed)
        }
        pub fn reset_calls(&self) {
            self.com_calls.store(0, std::sync::atomic::Ordering::Relaxed);
            self.rect_calls.store(0, std::sync::atomic::Ordering::Relaxed);
        }
        fn count(&self) {
            self.com_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn idx(el: &El) -> usize {
        el.parse().unwrap_or(usize::MAX)
    }
    fn el(i: usize) -> El {
        i.to_string()
    }

    impl Uia for Mock {
        fn concurrent(&self) -> bool { !self.serial }
        fn windows(&self, app: &str) -> Result<Vec<El>, ErrorCode> {
            self.count();
            self.window_lists.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let app = self.instance_of(app)?; // as the real bus does: the name, once the process asked for is known to be there
            let mut w: Vec<El> = self.apps.iter().find(|(n, _)| n == app).map(|(_, w)| w.iter().copied().map(el).collect()).unwrap_or_default();
            w.extend(self.started.lock().unwrap().iter().filter(|(n, _)| n == app).map(|(_, i)| el(*i)));
            let closed = self.closed_windows.lock().unwrap();
            w.retain(|e| !closed.contains(&idx(e)));
            if self.z_moves.load(std::sync::atomic::Ordering::SeqCst) {
                let rank = self.z_rank.lock().unwrap();
                w.sort_by_key(|e| rank.get(&idx(e)).copied().unwrap_or(0)); // stable: untouched windows keep their order
            }
            w.iter().for_each(|e| self.see(e));
            Ok(w)
        }
        fn cached_windows(&self, app: &str) -> Result<Vec<CachedTree>, ErrorCode> {
            self.count(); // FindAllBuildCache on desktop children
            if self.fail_cache {
                return Err(ErrorCode::Unsupported);
            }
            let app = self.instance_of(app)?;
            let mut win_ids: Vec<usize> = self.apps.iter().find(|(n, _)| n == app).map(|(_, w)| w.clone()).unwrap_or_default();
            win_ids.extend(self.started.lock().unwrap().iter().filter(|(n, _)| n == app).map(|(_, i)| *i));
            win_ids.retain(|i| !self.closed_windows.lock().unwrap().contains(i));
            if win_ids.is_empty() {
                return Ok(Vec::new());
            }
            let items = self.items.lock().unwrap();
            let mut built_nodes = 0usize;
            let mut out = Vec::with_capacity(win_ids.len());
            #[allow(clippy::too_many_arguments)]
            fn build_mock_cached(
                mock: &Mock,
                items: &[Item],
                cur: usize,
                depth: usize,
                seen_nodes: &mut usize,
                visited: &mut std::collections::HashSet<usize>,
            ) -> Result<Option<CachedTree>, ErrorCode> {
                if !visited.insert(cur) {
                    return Ok(None);
                }
                if mock.fail_cache_after.is_some_and(|limit| *seen_nodes >= limit) {
                    return Err(ErrorCode::Unavailable);
                }
                *seen_nodes += 1;
                let Some(it) = items.get(cur) else { return Ok(None) };
                let e = el(cur);
                mock.see(&e);
                let mut children = Vec::new();
                let below = cache_reads_below(it.offscreen, it.control);
                if below && depth < MAX_DEPTH {
                    for &k in &it.children {
                        if let Some(child) = build_mock_cached(mock, items, k, depth + 1, seen_nodes, visited)? {
                            children.push(child);
                        }
                    }
                }
                Ok(Some(CachedTree {
                    el: e,
                    name: it.name.clone(),
                    control_type: it.control,
                    is_offscreen: it.offscreen,
                    bounds: it.rect.filter(Bounds::has_area),
                    is_password: it.password,
                    is_multiline: it.multiline,
                    is_modal: it.modal,
                    can_value: it.can_value,
                    value: if it.password { None } else { it.value.clone() },
                    children,
                    // as the bus: nothing is counted below what is not read below
                    child_count: if below { it.children.len() } else { 0 }, cache_calls: 0,
                }))
            }
            for w_idx in win_ids {
                self.count(); // BuildUpdatedCache per window
                let mut visited = std::collections::HashSet::new();
                if let Some(tree) = build_mock_cached(self, &items, w_idx, 1, &mut built_nodes, &mut visited)? {
                    out.push(tree);
                }
            }
            Ok(out)
        }
        fn processes(&self) -> Result<Vec<(String, u32)>, ErrorCode> {
            if self.procs.is_empty() { Err(ErrorCode::Unsupported) } else { Ok(self.procs.clone()) }
        }
        fn foreground_pid(&self) -> Option<u32> { *self.fg_pid.lock().unwrap() }
        fn app_names(&self) -> Result<Vec<String>, ErrorCode> {
            self.count();
            Ok(self.apps.iter().map(|(n, _)| n.clone()).collect())
        }
        fn name(&self, e: &El) -> Option<String> {
            self.count();
            if !self.known(e) { return None; }
            self.item(idx(e)).map(|i| i.name)
        }
        fn control_type(&self, e: &El) -> u32 {
            self.count();
            if !self.known(e) { return 0; }
            self.item(idx(e)).map(|i| i.control).unwrap_or(0)
        }
        fn is_offscreen(&self, e: &El) -> Option<bool> {
            self.count();
            if !self.known(e) { return None; }
            self.item(idx(e)).and_then(|i| i.offscreen)
        }
        fn bounds(&self, e: &El) -> Option<Bounds> {
            self.count();
            self.rect_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if !self.known(e) { return None; }
            // like the real bus: an empty rectangle is "not known"
            self.item(idx(e)).and_then(|i| i.rect).filter(Bounds::has_area)
        }
        fn is_password(&self, e: &El) -> bool {
            self.count();
            self.known(e) && self.item(idx(e)).is_some_and(|i| i.password)
        }
        fn is_multiline(&self, e: &El) -> bool {
            self.count();
            self.known(e) && self.item(idx(e)).is_some_and(|i| i.multiline)
        }
        fn is_modal(&self, e: &El) -> bool {
            self.count();
            self.known(e) && self.item(idx(e)).is_some_and(|i| i.modal)
        }
        fn children(&self, e: &El) -> Result<Vec<El>, ErrorCode> {
            self.count();
            let kids: Vec<El> = self.item(idx(e)).ok_or(ErrorCode::NotFound)?.children.into_iter().map(el).collect();
            kids.iter().for_each(|k| self.see(k));
            Ok(kids)
        }
        fn value(&self, e: &El) -> Option<String> {
            self.count();
            if !self.known(e) { return None; }
            let i = self.item(idx(e))?;
            if i.password {
                None
            } else {
                i.value
            }
        }
        fn can_value(&self, e: &El) -> bool {
            self.count();
            self.known(e) && self.item(idx(e)).is_some_and(|i| i.can_value)
        }
        fn set_value(&self, e: &El, text: &str) -> Result<(), ErrorCode> {
            self.count();
            self.proxy_pulls_forward(e);
            if self.item(idx(e)).is_some_and(|i| i.read_only || i.disabled || i.blocked) { return Err(ErrorCode::Unavailable); } // as UI Automation refuses
            if self.swallow_sets {
                return Ok(());
            }
            let mut items = self.items.lock().unwrap();
            let it = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?;
            it.value = Some(if self.corrupt_sets { format!("{text}!") } else { text.to_string() });
            Ok(())
        }
        fn replace_text_quiet(&self, e: &El, start: usize, len: Option<usize>, text: &str) -> Result<(), ErrorCode> {
            let Some(item) = self.item(idx(e)).filter(|i| i.native && i.can_value) else { return Err(ErrorCode::Unsupported) };
            // the same gate the real window messages go through
            let style = (if item.password { crate::input::ES_PASSWORD } else { 0 }) | (if item.read_only { crate::input::ES_READONLY } else { 0 }) | (if item.disabled { crate::input::WS_DISABLED } else { 0 });
            if !crate::input::quiet_edit_allowed(style, text, !item.blocked) { return Err(ErrorCode::Unsupported); }
            if let Some(limit) = item.limit {
                let cur = item.value.as_deref().unwrap_or("").encode_utf16().count();
                if !crate::input::fits_edit_limit(cur, start, len, text.encode_utf16().count(), limit) { return Err(ErrorCode::Unsupported); }
            }
            if self.refuse_quiet || self.refuse_quiet_now.load(std::sync::atomic::Ordering::SeqCst) { return Err(ErrorCode::Unavailable); }
            self.quiet_calls.lock().unwrap().push("replace_text");
            let mut items = self.items.lock().unwrap();
            let it = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?;
            if self.quiet_empties_once.swap(false, std::sync::atomic::Ordering::SeqCst) {
                it.value = Some(String::new());
                if self.quiet_dies_after_empty.load(std::sync::atomic::Ordering::SeqCst) { self.refuse_quiet_now.store(true, std::sync::atomic::Ordering::SeqCst); }
                return Ok(());
            }
            let old = it.value.clone().unwrap_or_default();
            let len = len.unwrap_or_else(|| old.encode_utf16().count().saturating_sub(start));
            let Some(new) = crate::input::splice_utf16(&old, start, len, text) else { return Err(ErrorCode::Unavailable) };
            if !self.swallow_sets {
                it.value = Some(if self.corrupt_sets { format!("{new}!") } else { new });
                if it.selection.is_some() { it.selection = Some((start + text.encode_utf16().count(), 0)); } // the caret is after the new text
            }
            Ok(())
        }
        fn click_quiet(&self, e: &El) -> Result<(), ErrorCode> {
            let Some(item) = self.item(idx(e)).filter(|i| i.native && i.can_invoke) else { return Err(ErrorCode::Unsupported) };
            let style = if item.disabled { crate::input::WS_DISABLED } else { 0 };
            if !crate::input::quiet_click_allowed(style, !item.blocked) { return Err(ErrorCode::Unsupported); }
            if self.refuse_quiet { return Err(ErrorCode::Unavailable); }
            self.quiet_calls.lock().unwrap().push("click");
            Ok(())
        }
        fn can_invoke(&self, e: &El) -> bool {
            self.count();
            self.item(idx(e)).is_some_and(|i| i.can_invoke)
        }
        fn invoke(&self, e: &El) -> Result<(), ErrorCode> {
            self.count();
            self.proxy_pulls_forward(e);
            *self.invokes.lock().unwrap().entry(idx(e)).or_default() += 1;
            Ok(())
        }
        fn foreground(&self) -> Option<String> {
            self.foreground.lock().unwrap().clone()
        }
        fn foreground_window(&self) -> Option<(String, u64)> {
            let name = self.foreground.lock().unwrap().clone()?;
            let handle = self.windows_by_app.lock().unwrap().get(&name).copied().unwrap_or(0);
            Some((name, handle))
        }
        fn set_foreground(&self, handle: u64, app: &str) -> Result<(), ErrorCode> {
            self.set_foreground_calls.lock().unwrap().push(handle);
            if self.gone.lock().unwrap().contains(&handle) { return Err(ErrorCode::NotFound); }
            if self.windows_by_app.lock().unwrap().get(app) != Some(&handle) { return Err(ErrorCode::NotFound); } // the number now belongs to another app
            if self.refuse_set_foreground.load(std::sync::atomic::Ordering::SeqCst) { return Err(ErrorCode::Unavailable); }
            if self.ignore_set_foreground.load(std::sync::atomic::Ordering::SeqCst) { return Ok(()); }
            let app = self.windows_by_app.lock().unwrap().iter().find(|(_, h)| **h == handle).map(|(n, _)| n.clone()).ok_or(ErrorCode::NotFound)?;
            *self.foreground.lock().unwrap() = Some(app);
            Ok(())
        }
        fn diagnostics(&self) -> Vec<Check> {
            vec![Check::new("mock uia", true, "in-memory")]
        }
        fn scroll_into_view(&self, e: &El) -> Result<(), ErrorCode> {
            let mut items = self.items.lock().unwrap();
            let it = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?;
            if !it.scrollable { return Err(ErrorCode::Unsupported); }
            if let Some(r) = it.rect.as_mut() { r.y = 0; }
            Ok(())
        }
        fn set_focus(&self, e: &El) -> Result<(), ErrorCode> {
            if !self.item(idx(e)).is_some_and(|i| i.focusable) { return Err(ErrorCode::Unsupported); }
            self.proxy_pulls_forward(e);
            if !self.swallow_focus { *self.focus.lock().unwrap() = Some(idx(e)); }
            Ok(())
        }
        fn has_focus(&self, e: &El) -> Option<bool> { Some(*self.focus.lock().unwrap() == Some(idx(e))) }
        fn expand(&self, e: &El) -> Result<(), ErrorCode> {
            let mut items = self.items.lock().unwrap();
            let it = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?;
            if it.expand.is_none() { return Err(ErrorCode::Unsupported); }
            if !self.swallow_expand { it.expand = Some(true); }
            Ok(())
        }
        fn is_expanded(&self, e: &El) -> Option<bool> { self.item(idx(e)).and_then(|i| i.expand) }
        fn range(&self, e: &El) -> Option<RangeInfo> { self.item(idx(e)).and_then(|i| i.range) }
        fn set_range(&self, e: &El, v: f64) -> Result<(), ErrorCode> {
            let mut items = self.items.lock().unwrap();
            let r = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?.range.as_mut().ok_or(ErrorCode::Unsupported)?;
            if self.corrupt_range { r.value = v + 1.0; } else if !self.swallow_range { r.value = v; }
            Ok(())
        }
        fn selection(&self, e: &El) -> Option<(usize, usize)> { self.item(idx(e)).and_then(|i| i.selection) }
        fn select_text(&self, e: &El, start: usize, len: usize) -> Result<(), ErrorCode> {
            let mut items = self.items.lock().unwrap();
            let it = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?;
            if it.selection.is_none() { return Err(ErrorCode::Unsupported); }
            if !self.swallow_select { it.selection = Some((start, len)); }
            Ok(())
        }
        fn selected_text(&self, e: &El) -> Option<String> {
            let it = self.item(idx(e))?;
            let (s, l) = it.selection?;
            let u: Vec<u16> = it.value?.encode_utf16().collect();
            String::from_utf16(u.get(s..s + l)?).ok()
        }
        fn focused(&self, app: &str) -> Option<El> {
            let app = self.instance_of(app).ok()?; // as the real bus: a name two processes go by has no focus to give
            if !self.apps.iter().any(|(n, _)| n == app) { return None; }
            (*self.focus.lock().unwrap()).map(el)
        }
        fn idle_secs(&self) -> Option<f64> {
            let hook = self.on_idle.lock().unwrap().take();
            if let Some(mut f) = hook {
                f(self);
                *self.on_idle.lock().unwrap() = Some(f);
            }
            if let Some(v) = self.idle_script.lock().unwrap().pop_front() { return v; }
            *self.idle.lock().unwrap()
        }
        fn send_keys(&self, events: &[KeyEvent]) -> Result<(), ErrorCode> {
            if self.refuse_keys { return Err(ErrorCode::Unavailable); }
            self.sent.lock().unwrap().push(events.to_vec());
            if self.echo_keys {
                let Some(i) = *self.focus.lock().unwrap() else { return Ok(()) };
                let mut items = self.items.lock().unwrap();
                let Some(it) = items.get_mut(i) else { return Ok(()) };
                let mut value = it.value.clone().unwrap_or_default();
                let mut units: Vec<u16> = vec![];
                for e in events.iter().filter(|e| !e.up) {
                    match e.code {
                        crate::input::KeyCode::Unit(u) => units.push(u),
                        crate::input::KeyCode::Vk(0x0D) => { value.push_str(&String::from_utf16_lossy(&units)); units.clear(); value.push('\n'); }
                        crate::input::KeyCode::Vk(_) => {}
                    }
                }
                value.push_str(&String::from_utf16_lossy(&units));
                it.value = Some(value);
            }
            if let Some((vk, to)) = self.focus_after_key {
                if events.iter().any(|e| !e.up && e.code == crate::input::KeyCode::Vk(vk)) { *self.focus.lock().unwrap() = Some(to); }
            }
            Ok(())
        }
        fn window_facts(&self, e: &El) -> Option<WindowFacts> {
            self.count();
            let app = self.app_of(idx(e))?;
            let it = self.item(idx(e))?;
            let first = self.windows(&app).ok()?.first().map(idx);
            let top = self.top_window.lock().unwrap().get(&app).copied().or(first) == Some(idx(e));
            Some(WindowFacts {
                minimized: it.minimized,
                can_minimize: true,
                can_move: !it.fixed && !it.minimized,
                can_resize: !it.fixed && !it.minimized,
                top,
                foreground: self.foreground.lock().unwrap().as_deref() == Some(app.as_str()) && top,
            })
        }
        fn window_write(&self, e: &El, op: &deskhand_core::WindowOp) -> Result<(), ErrorCode> {
            use deskhand_core::WindowOp as W;
            self.window_writes.lock().unwrap().push((idx(e), *op));
            if self.ignore_window_writes.load(std::sync::atomic::Ordering::SeqCst) { return Ok(()); }
            let app = self.app_of(idx(e)).ok_or(ErrorCode::NotFound)?;
            if self.z_moves.load(std::sync::atomic::Ordering::SeqCst) {
                let mut rank = self.z_rank.lock().unwrap();
                let step = rank.len() as i64 + 1;
                match *op { W::Minimize => { rank.insert(idx(e), step); } W::Restore => { rank.insert(idx(e), -step); } _ => {} }
            }
            let mut items = self.items.lock().unwrap();
            let it = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?;
            if matches!(*op, W::Close) && self.close_prompts.load(std::sync::atomic::Ordering::SeqCst) {
                it.name = "Do you want to save changes?".into();
                if let Some(r) = it.rect.as_mut() { r.x += 30; r.y += 30; }
                return Ok(());
            }
            match *op {
                W::Move { x, y } => if let Some(r) = it.rect.as_mut() { r.x = x; r.y = y; },
                W::Resize { w, h } => if let Some(r) = it.rect.as_mut() { r.w = w; r.h = h; },
                W::Minimize => { it.minimized = true; it.offscreen = Some(true); }
                W::Restore => { it.minimized = false; it.offscreen = Some(false); }
                W::Close => { self.closed_windows.lock().unwrap().push(idx(e)); }
                W::Raise => { self.top_window.lock().unwrap().insert(app, idx(e)); }
                W::Fullscreen | W::ExitFullscreen => return Err(ErrorCode::Unsupported),
            }
            Ok(())
        }
        fn activate_window(&self, e: &El) -> Result<(), ErrorCode> {
            self.activated.lock().unwrap().push(idx(e));
            if !self.refuse_activate {
                *self.foreground.lock().unwrap() = self.app_of(idx(e));
            }
            Ok(())
        }
        fn spawn(&self, program: &str) -> Result<u32, ErrorCode> {
            self.spawned.lock().unwrap().push(program.to_string());
            if self.windowless.iter().any(|p| p == program) { return Ok(7); }
            let (_, app, window) = self.programs.iter().find(|(p, _, _)| p == program).ok_or(ErrorCode::NotFound)?;
            self.started.lock().unwrap().push((app.clone(), *window));
            Ok(4242)
        }
        fn sleep(&self, d: Duration) { *self.slept.lock().unwrap() += d; }
        fn ocr_provider(&self) -> Option<Box<dyn deskhand_core::PixelProvider>> {
            use deskhand_core::ocr::shot::{Failure, Recognizer, Shot, ShotOcr, WindowPicture};
            use deskhand_core::ocr::{Observation, WindowRect};
            /// One tenth of a point to a pixel, so the conversion back to points is part of what the suite checks.
            const SCALE: i32 = 10;
            struct Pic { windows: Vec<(String, Bounds)>, unpicturable: bool }
            impl WindowPicture for Pic {
                fn capture(&self, app: &str) -> Result<Shot, Failure> {
                    if self.unpicturable { return Err(Failure::new(ErrorCode::Unavailable, "the app's window is minimised")); }
                    let (_, b) = self.windows.iter().find(|(a, _)| a == app).ok_or(ErrorCode::NotFound)?;
                    let (w, h) = ((b.w / SCALE) as u32, (b.h / SCALE) as u32);
                    Shot::new(WindowRect { x: f64::from(b.x), y: f64::from(b.y), w: f64::from(b.w), h: f64::from(b.h) }, w, h, vec![255; (w * h * 4) as usize]).map_err(Failure::from)
                }
            }
            struct Reco { screen: Arc<Mutex<Vec<ScreenText>>>, language: bool }
            impl Recognizer for Reco {
                fn check(&self) -> Result<(), Failure> { if self.language { Ok(()) } else { Err(Failure::new(ErrorCode::Unavailable, crate::ocr::NO_LANGUAGE_HINT)) } }
                fn recognize(&self, shot: &Shot) -> Result<Vec<Observation>, Failure> {
                    let s = f64::from(SCALE);
                    Ok(self.screen.lock().unwrap().iter().filter_map(|(t, c, x, y, w, h)| Observation::from_pixels(t.clone(), *c, [f64::from(*x) / s, f64::from(*y) / s, f64::from(*w) / s, f64::from(*h) / s], (shot.width, shot.height))).collect())
                }
            }
            let items = self.items.lock().unwrap();
            let windows = self.apps.iter().filter_map(|(a, w)| Some((a.clone(), items.get(*w.first()?)?.rect?))).collect();
            Some(Box::new(ShotOcr::new(Arc::new(Pic { windows, unpicturable: self.unpicturable }), Arc::new(Reco { screen: Arc::clone(&self.screen), language: !self.no_ocr_language }))))
        }
        fn watch(&self, app: &str, sink: RawSink) -> Result<Box<dyn FnOnce() + Send>, ErrorCode> {
            if self.refuse_watch || self.windows(app)?.is_empty() {
                return Err(ErrorCode::Unavailable);
            }
            let slot = {
                let mut w = self.watchers.lock().unwrap();
                w.push(Some(sink));
                w.len() - 1
            };
            let all = Arc::clone(&self.watchers);
            Ok(Box::new(move || all.lock().unwrap()[slot] = None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::*;
    use super::*;
    use crate::roles::{BUTTON, EDIT, TEXT, WINDOW};
    use std::sync::Mutex;

    fn item(name: &str, control: u32, kids: &[usize]) -> Item {
        Item { name: name.into(), control, children: kids.to_vec(), ..Item::default() }
    }

    /// "Notepad" -> window "Doc" -> [Save, hidden Ghost, multiline Body, password, label]
    fn app() -> Mock {
        let items = vec![
            Item { name: "Doc".into(), control: WINDOW, children: vec![1, 2, 3, 4, 5], ..Item::default() },
            Item { can_invoke: true, ..item("Save", BUTTON, &[]) },
            Item { offscreen: Some(true), ..item("Ghost", BUTTON, &[]) },
            Item {
                multiline: true,
                can_value: true,
                value: Some("héllo".into()),
                ..item("Body", EDIT, &[])
            },
            Item {
                password: true,
                can_value: true,
                value: Some("s3cret".into()),
                ..item("Password", EDIT, &[])
            },
            item("Status", TEXT, &[]),
            item("OtherWin", WINDOW, &[]),
        ];
        Mock::new(items, vec![("Notepad".into(), vec![0]), ("Other".into(), vec![6])])
    }

    fn platform() -> UiaPlatform<Mock> {
        UiaPlatform::new(app())
    }

    #[test]
    fn the_tree_uses_shared_roles_hides_what_is_offscreen_and_never_reads_passwords() {
        let t = platform().tree("Notepad").unwrap();
        assert_eq!((t.role.as_str(), t.title.as_str()), ("AXApplication", "Notepad"));
        let win = &t.children[0];
        assert_eq!((win.id.as_str(), win.role.as_str()), ("0", "AXWindow"));
        let titles: Vec<_> = win.children.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Save", "Body", "Password", "Status"], "Ghost is off-screen");
        let body = t.find("AXTextArea", Some("Body")).unwrap();
        assert_eq!(body.value.as_deref(), Some("héllo"));
        let pw = t.find("AXTextField", Some("Password")).unwrap();
        assert_eq!(pw.value, None);
        assert!(!format!("{t:?}").contains("s3cret"));
    }

    #[test]
    fn an_element_with_no_offscreen_answer_is_kept() {
        let p = platform();
        p.uia.items.lock().unwrap()[2].offscreen = None; // Ghost: property unavailable
        let titles: Vec<_> = p.tree("Notepad").unwrap().children[0].children.iter().map(|c| c.title.clone()).collect();
        assert!(titles.iter().any(|t| t == "Ghost"));
    }

    #[test]
    fn ids_follow_source_positions_even_when_a_sibling_is_hidden() {
        let t = platform().tree("Notepad").unwrap();
        assert_eq!(t.find("AXButton", Some("Save")).unwrap().id, "0.0");
        assert_eq!(t.find("AXTextArea", Some("Body")).unwrap().id, "0.2");
        assert_eq!(t.find("AXStaticText", Some("Status")).unwrap().id, "0.4");
        let p = platform();
        let o = p.act("Notepad", &Action::AppendText(ElementId("0.2".into()), " world".into())).unwrap();
        assert!(o.verified);
        assert_eq!(p.uia.item(3).unwrap().value.as_deref(), Some("héllo world"));
    }

    #[test]
    fn append_reads_the_whole_value_back_and_keeps_characters() {
        let p = platform();
        let o = p.act("Notepad", &Action::AppendText(ElementId("0.2".into()), "!".into())).unwrap();
        assert_eq!((o.before.as_deref(), o.after.as_deref()), (Some("héllo"), Some("héllo!")));
        assert!(o.verified);
    }

    #[test]
    fn a_write_that_does_not_stick_is_a_verify_failure() {
        let mut m = app();
        m.swallow_sets = true;
        let p = UiaPlatform::new(m);
        assert_eq!(
            p.act("Notepad", &Action::AppendText(ElementId("0.2".into()), "x".into())).unwrap_err(),
            ErrorCode::VerifyFailed
        );
    }

    #[test]
    fn passwords_non_editable_things_and_missing_elements_are_refused() {
        let p = platform();
        let append = |id: &str| p.act("Notepad", &Action::AppendText(ElementId(id.into()), "x".into()));
        assert_eq!(append("0.3").unwrap_err(), ErrorCode::Unsupported, "password field");
        assert_eq!(append("0.0").unwrap_err(), ErrorCode::Unsupported, "a button is not text");
        assert_eq!(append("0.4").unwrap_err(), ErrorCode::Unsupported, "a label is not editable");
        assert_eq!(append("9.9").unwrap_err(), ErrorCode::NotFound);
        assert_eq!(append("a.b").unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(p.uia.item(4).unwrap().value.as_deref(), Some("s3cret"), "unchanged");
    }

    #[test]
    fn click_reports_unverified() {
        let p = platform();
        let o = p.act("Notepad", &Action::Click(ElementId("0.0".into()))).unwrap();
        assert!(!o.verified);
        assert_eq!(p.uia.invokes.lock().unwrap().get(&1), Some(&1));
        assert_eq!(
            p.act("Notepad", &Action::Click(ElementId("0.4".into()))).unwrap_err(),
            ErrorCode::Unsupported
        );
    }

    // ---- zoom and quit_app: macOS only for now; these platforms say so and send nothing
    #[test]
    fn quit_and_zoom_and_the_richer_list_are_unsupported_or_names_only_here() {
        let p = platform();
        let name = p.apps().unwrap().into_iter().next().expect("one app");
        assert_eq!(p.act(&name, &Action::Quit).unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(p.capability(&deskhand_core::Capability::Zoom { app: name.clone(), x: 0.0, y: 0.0, w: 50.0, h: 50.0, max_side: None }).unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(p.app_infos().unwrap(), p.apps().unwrap().into_iter().map(deskhand_core::AppInfo::named).collect::<Vec<_>>(), "names only, as before");
        assert_eq!(p.quit_refusal(&name, &[1]), None);
    }


    // ---- R3.5: frontmost and several processes of one app
    fn two_notepads() -> UiaPlatform<Mock> {
        let mut m = app();
        m.procs = vec![("Notepad".into(), 4100), ("Notepad".into(), 2200), ("Other".into(), 900)];
        UiaPlatform::new(m)
    }

    #[test]
    fn each_process_of_an_app_is_an_entry_and_the_one_that_owns_the_foreground_window_is_flagged() {
        let p = two_notepads();
        *p.uia.foreground.lock().unwrap() = Some("Notepad".into());
        *p.uia.fg_pid.lock().unwrap() = Some(4100);
        let lines: Vec<String> = p.app_infos().unwrap().iter().map(deskhand_core::AppInfo::line).collect();
        assert_eq!(lines, ["Notepad#2200  (pid 2200, instance 1)", "Notepad#4100  (pid 4100, instance 2, frontmost)", "Other  (pid 900)"]);
        // nothing is in front (a locked screen): not "no", nothing said
        *p.uia.foreground.lock().unwrap() = None;
        assert!(p.app_infos().unwrap().iter().all(|i| i.frontmost.is_none()));
        // the foreground pid cannot be read: the name decides, and it says so only about what it knows
        *p.uia.foreground.lock().unwrap() = Some("Other".into());
        *p.uia.fg_pid.lock().unwrap() = None;
        let infos = p.app_infos().unwrap();
        assert_eq!(infos.iter().find(|i| i.name == "Other").unwrap().frontmost, Some(true));
        // a backend that does not list processes gives the names, as before
        assert_eq!(platform().app_infos().unwrap(), platform().apps().unwrap().into_iter().map(deskhand_core::AppInfo::named).collect::<Vec<_>>());
    }

    #[test]
    fn a_name_two_processes_go_by_is_refused_with_their_pids_and_name_hash_pid_reaches_one() {
        let p = two_notepads();
        assert_eq!(p.tree("Notepad").unwrap_err(), ErrorCode::NotFound);
        let why = p.unavailable_detail("Notepad").expect("why");
        assert!(why.contains("ambiguous_app") && why.contains("2200") && why.contains("4100"), "{why}");
        assert!(p.act("Notepad", &Action::Click(ElementId("0.0".into()))).is_err());
        assert!(p.tree("Notepad#4100").is_ok());
        assert!(p.tree("Notepad#2200").is_ok());
        assert_eq!(p.tree("Notepad#900").unwrap_err(), ErrorCode::NotFound, "another app's pid reaches nothing");
        assert!(p.tree("Other").is_ok(), "an app with one process is as before");
    }

    #[test]
    fn the_focused_control_of_a_name_two_processes_go_by_is_not_given_to_either() {
        let p = two_notepads();
        *p.uia.focus.lock().unwrap() = Some(3);
        assert_eq!(p.uia.focused("Notepad"), None, "typing must not land in whichever Notepad has the focus");
        assert!(p.uia.focused("Notepad#4100").is_some());
        assert_eq!(p.uia.focused("Notepad#1"), None);
    }

    #[test]
    fn a_key_chord_needs_that_very_process_in_front() {
        let p = two_notepads();
        let key = Action::Key("ctrl+a".into());
        *p.uia.foreground.lock().unwrap() = Some("Notepad".into());
        *p.uia.fg_pid.lock().unwrap() = Some(4100);
        assert_eq!(p.foreground("Notepad#4100", &key), Foreground::InFront);
        assert_eq!(p.foreground("Notepad#2200", &key), Foreground::NotInFront, "the other Notepad is not the one in front");
        *p.uia.fg_pid.lock().unwrap() = None;
        assert_eq!(p.foreground("Notepad#2200", &key), Foreground::Unknown, "the process cannot be told: not guessed");
    }

    #[test]
    fn a_deny_written_with_exe_covers_an_instance_of_it() {
        assert_eq!(platform().aliases("Notepad.exe#12"), ["Notepad"]);
    }

    #[test]
    fn apps_are_found_by_exact_name_only() {
        let p = platform();
        assert!(p.tree("Other").is_ok());
        for bad in ["notepad", "Note", "Note.ad", "Notepad.exe", ".*", "", "Notepad "] {
            assert_eq!(p.tree(bad).unwrap_err(), ErrorCode::NotFound, "{bad:?}");
        }
    }

    #[test]
    fn diagnostics_say_plainly_when_focus_is_blind() {
        let d = platform().diagnostics();
        assert!(d.iter().any(|c| c.name == "focus detection" && c.detail.contains("blind")));
        assert!(d.iter().all(|c| c.ok));
    }

    #[test]
    fn frontmost_is_the_foreground_process_name() {
        let p = platform();
        assert_eq!(p.frontmost(), None);
        *p.uia.foreground.lock().unwrap() = Some("Notepad".into());
        assert_eq!(p.frontmost().as_deref(), Some("Notepad"));
        let d = p.diagnostics();
        assert!(d.iter().any(|c| c.name == "focus detection" && c.detail.contains("Notepad")));
    }

    fn collect(p: &UiaPlatform<Mock>) -> (Subscription, Arc<Mutex<Vec<Event>>>) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = Arc::clone(&got);
        (p.subscribe("Notepad", Arc::new(move |e| g.lock().unwrap().push(e))).unwrap(), got)
    }

    #[test]
    fn raw_events_become_ours_with_the_same_ids_the_tree_uses() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 3);
        p.uia.fire("focus", 1);
        p.uia.fire("name", 5);
        p.uia.fire("window_open", 0);
        let got = got.lock().unwrap();
        let kinds: Vec<_> = got.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [EventKind::ValueChanged, EventKind::FocusChanged, EventKind::TitleChanged, EventKind::WindowCreated]);
        assert!(got.iter().all(|e| !e.secure), "no password field here: {got:?}");
        assert_eq!((got[0].id.as_deref(), got[0].value.as_deref()), (Some("0.2"), Some("héllo")));
        assert_eq!(got[0].role.as_deref(), Some("AXTextArea"));
        assert_eq!(got[1].id.as_deref(), Some("0.0"));
        assert_eq!(got[1].title.as_deref(), Some("Save"));
        assert!(got.iter().all(|e| e.app == "Notepad"));
    }

    // ---- R5.5 (F24): one listing of the windows per burst of events, not one per event
    fn lists(p: &UiaPlatform<Mock>) -> usize { p.uia.window_lists.load(std::sync::atomic::Ordering::Relaxed) }

    #[test]
    fn a_burst_of_value_events_lists_the_windows_once_and_names_every_event_the_way_a_read_does() {
        let p = platform();
        let (_sub, got) = collect(&p);
        let before = lists(&p);
        for i in 0..40 {
            p.uia.fire("value", if i % 2 == 0 { 3 } else { 5 }); // typing in Body, a label changing
        }
        assert_eq!(lists(&p) - before, 1, "forty events, one enumeration of the windows (it was forty)");
        let stats = p.cache_stats();
        assert_eq!((stats.hits, stats.misses), (39, 1), "{stats:?}");
        let got = got.lock().unwrap();
        assert_eq!((got[0].id.as_deref(), got[1].id.as_deref()), (Some("0.2"), Some("0.4")), "the same ids as the tree");
    }

    #[test]
    fn an_event_that_can_change_the_windows_lists_them_afresh() {
        let p = platform();
        let (_sub, _got) = collect(&p);
        let before = lists(&p);
        p.uia.fire("value", 3); // lists (1)
        p.uia.fire("value", 3); // cached
        p.uia.fire("focus", 1); // focus can reorder windows: afresh (2)
        p.uia.fire("value", 5); // served from the listing focus just made
        p.uia.fire("window_open", 0); // afresh (3)
        p.uia.fire("name", 5); // cached
        assert_eq!(lists(&p) - before, 3);
        // a window that closed empties the cache: the next event lists again
        p.uia.fire("window_close", 0);
        p.uia.fire("value", 3);
        assert_eq!(lists(&p) - before, 4);
    }

    #[test]
    fn an_element_a_cached_listing_does_not_hold_is_looked_for_in_a_fresh_one() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 3); // the listing is cached: just window 0
        // the app gets a second window (6) that no event announced; the cache cannot know
        p.uia.started.lock().unwrap().push(("Notepad".into(), 6));
        let before = lists(&p);
        p.uia.fire("value", 6);
        assert_eq!(lists(&p) - before, 1, "one more listing, to look again before giving up");
        let got = got.lock().unwrap();
        assert_eq!(got.last().unwrap().id.as_deref(), Some("1"), "found: the cache cost a call, it did not lose the element");
    }

    #[test]
    fn passwords_never_leak_through_events_and_uninteresting_kinds_are_dropped() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 4);
        p.uia.fire("bounds", 1);
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].kind, EventKind::ValueChanged);
        assert_eq!(got[0].value, None);
        assert!(!format!("{got:?}").contains("s3cret"));
        assert!(got[0].secure, "the event says it came from a password field, so a recorder can leave it out (R7.9)");
    }

    #[test]
    fn events_never_say_more_than_a_read_would() {
        let p = platform();
        {
            let mut items = p.uia.items.lock().unwrap();
            items[2].offscreen = Some(false);
            items[2].control = EDIT;
            items[2].can_value = true;
            items[2].value = Some("hidden secret".into());
            items[2].name = "Ghost".into();
            // put it back off-screen: a read hides it, so an event must too
            items[2].offscreen = Some(true);
            items[5].value = Some("label text".into());
            items[5].can_value = false;
        }
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 2);
        p.uia.fire("value", 5);
        let got = got.lock().unwrap();
        assert!(!format!("{got:?}").contains("hidden secret"), "{got:?}");
        assert!(!format!("{got:?}").contains("Ghost"), "{got:?}");
        assert!(!format!("{got:?}").contains("label text"), "{got:?}");
        assert_eq!(got.len(), 1, "the label's change is reported, but without any text");
        assert_eq!(got[0].value, None);
    }

    fn cold_platform() -> UiaPlatform<Mock> {
        let mut m = app();
        m.cold = true;
        UiaPlatform::new(m)
    }

    #[test]
    fn the_first_event_for_an_element_still_has_its_real_role_and_id() {
        // the bus only knows elements it has enumerated; an event must not be described from defaults
        let p = cold_platform();
        let (_sub, got) = collect(&p);
        p.uia.fire("focus", 3);
        p.uia.fire("value", 1);
        let got = got.lock().unwrap();
        assert_eq!((got[0].role.as_deref(), got[0].id.as_deref()), (Some("AXTextArea"), Some("0.2")), "{got:?}");
        assert_eq!((got[1].role.as_deref(), got[1].title.as_deref()), (Some("AXButton"), Some("Save")), "{got:?}");
    }

    #[test]
    fn a_cold_bus_cannot_make_events_say_more_than_a_read_would() {
        let p = cold_platform();
        {
            let mut items = p.uia.items.lock().unwrap();
            items[2].control = EDIT; // the hidden one is a text field holding text
            items[2].can_value = true;
            items[2].value = Some("hidden secret".into());
        }
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 2); // hidden (offscreen)
        p.uia.fire("value", 4); // the password
        let got = got.lock().unwrap();
        assert!(!format!("{got:?}").contains("hidden secret"), "{got:?}");
        assert!(!format!("{got:?}").contains("s3cret"), "{got:?}");
        assert!(got.iter().all(|e| e.value.is_none()), "{got:?}");
        assert_eq!(got.len(), 1, "only the password edit is announced, without text: {got:?}");
    }

    #[test]
    fn an_element_outside_the_tree_is_dropped_not_described() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 99);
        assert!(got.lock().unwrap().is_empty());
    }

    #[test]
    fn one_change_seen_by_two_listeners_is_one_event_but_a_new_state_is_not_swallowed() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 3);
        p.uia.fire("value", 3); // the second listener reporting the same change
        assert_eq!(got.lock().unwrap().len(), 1);
        p.uia.items.lock().unwrap()[3].value = Some("héllo!".into());
        p.uia.fire("value", 3); // same element, new text, straight away: must come through
        assert_eq!(got.lock().unwrap().len(), 2);
        assert_eq!(got.lock().unwrap()[1].value.as_deref(), Some("héllo!"));
        std::thread::sleep(DUPLICATE_WINDOW + Duration::from_millis(50));
        p.uia.fire("value", 3); // identical state again, but later: a real second change event
        assert_eq!(got.lock().unwrap().len(), 3);
    }

    #[test]
    fn closing_is_reported_without_an_id_and_unsubscribing_stops_delivery() {
        let p = platform();
        let (sub, got) = collect(&p);
        p.uia.fire("window_close", 0);
        assert_eq!(got.lock().unwrap().iter().map(|e| (e.kind, e.id.clone())).collect::<Vec<_>>(), vec![(EventKind::ElementDestroyed, None)]);
        assert_eq!(p.uia.live_watchers(), 1);
        drop(sub);
        assert_eq!(p.uia.live_watchers(), 0, "dropping the subscription cancels the watch");
        p.uia.fire("window_open", 0);
        assert_eq!(got.lock().unwrap().len(), 1, "nothing after unsubscribe");
    }

    #[test]
    fn subscribing_needs_a_real_app_and_a_bus_that_agrees() {
        let p = platform();
        assert_eq!(p.subscribe("Nope", Arc::new(|_| {})).err(), Some(ErrorCode::NotFound));
        let mut m = app();
        m.refuse_watch = true;
        assert_eq!(UiaPlatform::new(m).subscribe("Notepad", Arc::new(|_| {})).err(), Some(ErrorCode::Unavailable));
    }

    fn at(mut it: Item, x: i32, y: i32, w: i32, h: i32) -> Item { it.rect = Some(Bounds::new(x, y, w, h)); it }

    fn geo_mock() -> Mock {
        let label = |name: &str, y: i32| at(item(name, TEXT, &[]), 10, y, 100, 20);
        let items = vec![
            at(item("Win", WINDOW, &[1, 7, 8, 9]), 0, 0, 800, 600),
            at(item("Files", crate::roles::PANE, &[2]), 0, 100, 400, 200),
            at(item("List", crate::roles::LIST, &[3, 4, 5, 6]), 0, -1000, 400, 5000),
            label("in view", 110),
            label("in view too", 250),
            label("below", 400),
            label("above", -500),
            label("Footer", 560),
            label("Beyond", 900),
            item("Unplaced", TEXT, &[]),
            at(item("Far", WINDOW, &[]), 5000, 5000, 300, 300),
        ];
        Mock::new(items, vec![("Geo".into(), vec![0, 10])])
    }

    /// "Geo" -> window "Win" (0,0 800x600) -> [pane "Files" (0,100 400x200) -> [list (0,-1000 400x5000) -> ["in view" y110, "in view too" y250, "below" y400, "above" y-500]], "Footer" y560, "Beyond" y900, "Unplaced" (no rect)]; second window "Far"
    fn geo() -> UiaPlatform<Mock> {
        UiaPlatform::new(geo_mock())
    }

    fn titles(n: &Node) -> Vec<String> {
        let mut out = vec![];
        fn go(n: &Node, out: &mut Vec<String>) { out.push(n.title.clone()); n.children.iter().for_each(|c| go(c, out)); }
        go(n, &mut out);
        out
    }

    #[test]
    fn bounds_are_filled_from_the_rectangle_and_unknown_ones_stay_empty() {
        let t = geo().tree("Geo").unwrap();
        assert_eq!(t.find("AXWindow", Some("Win")).unwrap().bounds, Some(Bounds::new(0, 0, 800, 600)));
        assert_eq!(t.find("AXStaticText", Some("Footer")).unwrap().bounds, Some(Bounds::new(10, 560, 100, 20)));
        assert_eq!(t.find("AXStaticText", Some("Unplaced")).unwrap().bounds, None);
        assert_eq!(t.bounds, None, "the application node has no rectangle of its own");
        let p = geo();
        p.uia.items.lock().unwrap()[7].rect = Some(Bounds::new(0, 0, 0, 0)); // UI Automation's empty rectangle
        assert_eq!(p.tree("Geo").unwrap().find("AXStaticText", Some("Footer")).unwrap().bounds, None);
    }

    #[test]
    fn the_full_view_keeps_what_is_scrolled_out_of_view() {
        let p = geo();
        for t in [p.tree("Geo").unwrap(), p.tree_view("Geo", true).unwrap()] {
            let all = titles(&t);
            for kept in ["below", "above", "Beyond", "Far", "in view"] { assert!(all.iter().any(|x| x == kept), "{kept} in {all:?}"); }
            assert!(!t.render().contains("hidden"), "{}", t.render());
        }
    }

    #[test]
    fn the_compact_view_leaves_out_what_is_outside_the_window_or_scrolled_out_and_counts_it() {
        let t = geo().tree_view("Geo", false).unwrap();
        let all = titles(&t);
        for gone in ["below", "above", "Beyond"] { assert!(!all.iter().any(|x| x == gone), "{gone} should be pruned: {all:?}"); }
        for kept in ["in view", "in view too", "Footer", "Unplaced", "Win", "Far"] { assert!(all.iter().any(|x| x == kept), "{kept} in {all:?}"); }
        assert_eq!(t.find("AXList", None).unwrap().collapsed, 2, "rows outside the pane's viewport");
        assert_eq!(t.find("AXWindow", Some("Win")).unwrap().collapsed, 1, "Beyond");
        assert!(t.render().contains("AXWindow \"Win\" (+1 hidden)"), "{}", t.render());
        assert_eq!(t.find("AXStaticText", Some("in view too")).unwrap().id, "0.0.0.1");
        assert_eq!(t.find("AXStaticText", Some("Footer")).unwrap().id, "0.1");
    }

    /// "Rows" -> window "Win" -> [list "Items" -> [Row 0, Row 1 in view; Row 2 (list item) and Row 3 (data item) off screen; a
    /// horizontal scroll bar that is not shown], table "Grid" -> [data item "Cell 0" in view, "Cell 1" off screen], a closed menu, a hidden button].
    /// What WinForms' ListView and DataGridView, WPF's ListBox and DataGrid and WinUI's ListView send for rows scrolled out of
    /// view (R2.10, seen on the `windows-uia-toolkits` job): off screen by the flag, at a position the toolkit still reports.
    fn rows_mock() -> Mock {
        use crate::roles::{DATA_GRID, DATA_ITEM, LIST, LIST_ITEM, MENU_ITEM, SCROLL_BAR};
        let off = |it: Item| Item { offscreen: Some(true), ..it };
        let items = vec![
            at(item("Win", WINDOW, &[1, 7, 10, 11, 12, 13]), 0, 0, 800, 600),
            at(item("Items", LIST, &[2, 3, 4, 5, 6]), 0, 100, 400, 40),
            at(item("Row 0", LIST_ITEM, &[]), 0, 100, 400, 20),
            at(item("Row 1", LIST_ITEM, &[]), 0, 120, 400, 20),
            off(at(item("Row 2", LIST_ITEM, &[]), 0, 140, 400, 20)),
            off(at(item("Row 3", DATA_ITEM, &[]), 0, 160, 400, 20)),
            off(item("Horizontal", SCROLL_BAR, &[])),
            at(item("Grid", DATA_GRID, &[8, 9]), 0, 300, 400, 40),
            at(item("Cell 0", DATA_ITEM, &[]), 0, 300, 400, 20),
            off(at(item("Cell 1", DATA_ITEM, &[]), 0, 320, 400, 20)),
            off(item("File", MENU_ITEM, &[])),
            off(item("Ghost", BUTTON, &[])),
            at(item("Footer", TEXT, &[]), 10, 560, 100, 20),
            at(item("Combo", crate::roles::COMBO_BOX, &[14]), 0, 400, 100, 20), // closed: its one list item is off screen
            off(at(item("Choice", LIST_ITEM, &[]), 0, 420, 100, 20)),
        ];
        Mock::new(items, vec![("Rows".into(), vec![0])])
    }

    #[test]
    fn rows_a_toolkit_marks_off_screen_are_counted_in_the_compact_view_not_dropped_without_a_word() {
        for fail_cache in [false, true] {
            let mut m = rows_mock();
            m.fail_cache = fail_cache; // the cached read and the live fallback say the same
            let p = UiaPlatform::new(m);
            let compact = p.tree_view("Rows", false).unwrap();
            let shown: Vec<_> = titles(&compact).into_iter().filter(|t| t.starts_with("Row ") || t.starts_with("Cell ")).collect();
            assert_eq!(shown, ["Row 0", "Row 1", "Cell 0"], "cache failed: {fail_cache}: {}", compact.render());
            assert_eq!(compact.find("AXList", Some("Items")).unwrap().collapsed, 2, "the two rows that are off screen, and not the scroll bar: {}", compact.render());
            assert_eq!(compact.find("AXTable", Some("Grid")).unwrap().collapsed, 1, "a data item too: {}", compact.render());
            assert_eq!(compact.find("AXWindow", Some("Win")).unwrap().collapsed, 0, "a closed menu item and a hidden button stay out without a count");
            assert_eq!(compact.find("AXPopUpButton", Some("Combo")).unwrap().collapsed, 0, "a closed combo box's list item is not a scrolled-out row: {}", compact.render());
            assert!(compact.render().contains("AXList \"Items\" (+2 hidden)"), "{}", compact.render());
            // the full view is the "everything on screen" view: off screen is out of it, with no count, as before
            let full = p.tree("Rows").unwrap();
            assert!(!full.render().contains("hidden"), "{}", full.render());
            assert!(!titles(&full).iter().any(|t| t == "Row 2"));
            // ids are still the real positions
            assert_eq!(compact.find("AXGroup", Some("Row 1")).unwrap().id, "0.0.1");
        }
    }

    /// A data grid whose rows below its viewport are not flagged off screen: they are on screen as far as the toolkit says, at positions
    /// under the grid but inside the window (WinForms' DataGridView, seen on the `windows-uia-toolkits` job: rows 6 to 15 of a grid that
    /// shows 5 were read as rows in view, 10 empty `Row n` groups, and only the rest, below the window, were counted).
    #[test]
    fn rows_under_a_grids_viewport_but_inside_the_window_are_counted_not_read() {
        use crate::roles::{DATA_GRID, DATA_ITEM};
        let row = |name: &str, y: i32| at(item(name, DATA_ITEM, &[]), 0, y, 400, 20);
        let items = vec![
            at(item("Win", WINDOW, &[1, 7]), 0, 0, 800, 600),
            at(item("Grid", DATA_GRID, &[2, 3, 4, 5, 6]), 0, 300, 400, 40),
            row("Row 0", 300),
            row("Row 1", 320),
            row("Row 2", 340), // under the grid's 40 px viewport, inside the window
            row("Row 3", 360),
            row("Row 4", 5000), // below the window
            at(item("Footer", TEXT, &[]), 10, 560, 100, 20),
        ];
        let p = UiaPlatform::new(Mock::new(items, vec![("Grid".into(), vec![0])]));
        let compact = p.tree_view("Grid", false).unwrap();
        let rows: Vec<_> = titles(&compact).into_iter().filter(|t| t.starts_with("Row ")).collect();
        assert_eq!(rows, ["Row 0", "Row 1"], "{}", compact.render());
        assert_eq!(compact.find("AXTable", Some("Grid")).unwrap().collapsed, 3, "{}", compact.render());
        assert!(compact.find("AXStaticText", Some("Footer")).is_some(), "what is outside the grid but in the window is still read");
        // the full view has them all, as before
        let full = p.tree("Grid").unwrap();
        assert_eq!(titles(&full).iter().filter(|t| t.starts_with("Row ")).count(), 5);
    }

    /// A list is not clipped to its own rectangle: on the web (Chromium over UI Automation) a submenu or flyout of a `ul` item is
    /// on screen and can lie outside the list's rectangle. Only a table's rectangle is its viewport.
    #[test]
    fn a_visible_child_outside_a_lists_rectangle_is_still_read() {
        use crate::roles::{LIST, LIST_ITEM};
        let items = vec![
            at(item("Win", WINDOW, &[1]), 0, 0, 800, 600),
            at(item("Nav", LIST, &[2, 3]), 0, 0, 400, 40),
            at(item("Home", LIST_ITEM, &[]), 0, 0, 100, 20),
            at(item("Flyout", LIST_ITEM, &[]), 0, 200, 100, 20), // a submenu opened below the 40 px list, in the window
        ];
        let p = UiaPlatform::new(Mock::new(items, vec![("Web".into(), vec![0])]));
        let compact = p.tree_view("Web", false).unwrap();
        assert!(titles(&compact).iter().any(|t| t == "Flyout"), "{}", compact.render());
        assert_eq!(compact.find("AXList", Some("Nav")).unwrap().collapsed, 0);
    }

    #[test]
    fn rows_that_are_off_screen_cost_the_cached_read_no_extra_calls() {
        let p = UiaPlatform::new(rows_mock());
        let _ = p.tree_view("Rows", false).unwrap();
        assert!(p.uia.calls() <= 5, "one bulk read, {} calls", p.uia.calls());
    }

    #[test]
    fn a_window_is_never_pruned_and_a_tall_list_does_not_widen_its_scroll_area() {
        let t = geo().tree_view("Geo", false).unwrap();
        assert!(t.find("AXWindow", Some("Far")).is_some(), "a window far off screen is still a window");
        assert!(t.find("AXStaticText", Some("below")).is_none(), "inside the list's own huge rectangle, outside the pane's");
    }

    #[test]
    fn an_element_whose_rectangle_is_not_known_is_kept_in_the_compact_view() {
        let p = geo();
        p.uia.items.lock().unwrap()[0].rect = None; // the window says nothing: no area to compare with
        assert!(titles(&p.tree_view("Geo", false).unwrap()).iter().any(|x| x == "Beyond"));
    }

    #[test]
    fn pruning_saves_the_node_budget_and_the_budget_still_cuts_what_is_in_view() {
        let n = MAX_NODES + 100;
        let kids: Vec<usize> = (1..1 + n + 5).collect();
        let mut items = vec![at(item("Win", WINDOW, &kids), 0, 0, 800, 600)];
        for i in 0..n { items.push(at(item(&format!("off{i}"), TEXT, &[]), 0, 1000 + i as i32, 50, 10)); }
        for i in 0..5 { items.push(at(item(&format!("on{i}"), TEXT, &[]), 0, 10 * i, 50, 10)); }
        let p = UiaPlatform::new(Mock::new(items, vec![("Big".into(), vec![0])]));
        let compact = p.tree_view("Big", false).unwrap();
        assert_eq!(compact.children[0].children.len(), 5, "off-screen nodes cost no budget");
        assert_eq!(compact.children[0].collapsed, n);
        let full = p.tree("Big").unwrap();
        assert_eq!(full.count() - 1, MAX_NODES, "budget unchanged (the application node is not counted)");
        assert!(full.children[0].collapsed > 0, "and the cut is not silent");
    }

    #[test]
    fn geometry_costs_one_rectangle_read_per_element_read_and_none_for_what_is_off_screen() {
        // Cached path reads BoundingRectangle inside the bulk CacheRequest (0 per-node rect calls).
        let cached = geo();
        cached.uia.items.lock().unwrap()[9].offscreen = Some(true);
        let _ = cached.tree("Geo").unwrap();
        assert_eq!(cached.uia.rect_calls.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(cached.uia.calls() <= 5);

        // Fallback uncached path asks for each element's rectangle once, and never for off-screen elements.
        let mut m = geo_mock();
        m.fail_cache = true;
        m.items.lock().unwrap()[9].offscreen = Some(true); // "Unplaced"
        let p = UiaPlatform::new(m);
        let calls = || p.uia.rect_calls.load(std::sync::atomic::Ordering::Relaxed);
        let t = p.tree("Geo").unwrap();
        assert_eq!(calls(), t.count() - 1, "every window and element read, once; the application node is synthetic");
        let before = calls();
        let c = p.tree_view("Geo", false).unwrap();
        let skipped = c.find("AXWindow", Some("Win")).unwrap().collapsed + c.find("AXList", None).unwrap().collapsed;
        assert_eq!(calls() - before, c.count() - 1 + skipped);
    }

    #[test]
    fn a_deep_tree_is_cut_off_safely() {
        let mut items = vec![item("n0", WINDOW, &[])];
        for i in 1..=30 {
            items.push(item(&format!("n{i}"), 50026, &[]));
        }
        for (i, it) in items.iter_mut().enumerate().take(30) {
            it.children = vec![i + 1];
        }
        let p = UiaPlatform::new(Mock::new(items, vec![("Deep".into(), vec![0])]));
        let t = p.tree("Deep").unwrap();
        let mut depth = 0;
        let mut n = &t;
        while let Some(c) = n.children.first() {
            n = c;
            depth += 1;
        }
        assert_eq!(depth, MAX_DEPTH, "stopped at the depth limit");
        assert_eq!(n.collapsed, 1, "and the last node says something is below it, so the cut is not silent");
        assert_eq!(t.collapsed, 0, "nodes that were fully read say nothing");
    }

    fn tree_with_n_elements(total: usize) -> Mock {
        assert!(total >= 5);
        let child_count = total - 1;
        let kids: Vec<usize> = (1..1 + child_count).collect();
        let mut items = vec![at(item("Win", WINDOW, &kids), 0, 0, 800, 600)];
        for i in 0..child_count {
            let it = match i % 5 {
                0 => Item {
                    can_value: true,
                    value: Some(format!("val{i}")),
                    ..at(item(&format!("field{i}"), EDIT, &[]), 10, (i as i32) * 20, 200, 18)
                },
                1 => Item {
                    password: true,
                    can_value: true,
                    value: Some("not-a-secret".into()),
                    ..at(item(&format!("pw{i}"), EDIT, &[]), 10, (i as i32) * 20, 200, 18)
                },
                2 if i % 10 == 2 => Item {
                    offscreen: Some(true),
                    ..at(item(&format!("hidden{i}"), TEXT, &[]), 10, (i as i32) * 20, 100, 18)
                },
                _ => at(item(&format!("btn{i}"), BUTTON, &[]), 10, (i as i32) * 20, 100, 18),
            };
            items.push(it);
        }
        Mock::new(items, vec![("Big".into(), vec![0])])
    }

    #[test]
    fn cached_tree_read_uses_constant_com_calls_for_300_elements() {
        let small = UiaPlatform::new(tree_with_n_elements(30));
        let small_tree = small.tree("Big").unwrap();
        let small_calls = small.uia.calls();

        let big = UiaPlatform::new(tree_with_n_elements(300));
        let big_tree = big.tree("Big").unwrap();
        let big_calls = big.uia.calls();

        assert!(big_calls <= 5, "expected <= 5 COM calls for 300 elements, got {big_calls}");
        assert_eq!(small_calls, big_calls, "COM call count must not grow with node count");
        assert_eq!(big.platform_calls(), Some(big_calls as u64), "Platform::platform_calls reflects COM calls");
        assert_eq!(small.platform_calls(), Some(small_calls as u64));
        assert!(big_tree.count() > 250);
        assert!(big_tree.find("AXTextField", Some("pw1")).unwrap().value.is_none());
        assert!(small_tree.find("AXTextField", Some("pw1")).unwrap().value.is_none());

        let mut uncached_mock = tree_with_n_elements(300);
        uncached_mock.fail_cache = true;
        let uncached = UiaPlatform::new(uncached_mock);
        let fallback_tree = uncached.tree("Big").unwrap();
        let uncached_calls = uncached.uia.calls();
        assert!(uncached_calls > 1000, "uncached path makes O(nodes) COM calls ({uncached_calls})");
        assert_eq!(big_tree, fallback_tree, "cached and uncached trees must match");
    }

    fn assert_equivalent_trees(make: impl Fn() -> Mock, app_name: &str) {
        let cached = UiaPlatform::new(make());
        let mut no_cache = make();
        no_cache.fail_cache = true;
        let uncached = UiaPlatform::new(no_cache);
        let mut mid_fail = make();
        mid_fail.fail_cache_after = Some(3);
        let partial = UiaPlatform::new(mid_fail);

        for menus in [false, true] {
            let tc = cached.tree_view(app_name, menus).unwrap();
            let tu = uncached.tree_view(app_name, menus).unwrap();
            let tp = partial.tree_view(app_name, menus).unwrap();
            assert_eq!(tc, tu, "cached vs uncached (menus={menus})");
            assert_eq!(tp, tu, "mid-way cache fallback vs uncached (menus={menus})");
            assert!(tc.find("AXTextField", Some("Password")).is_none_or(|n| n.value.is_none()));
            assert!(tp.find("AXTextField", Some("Password")).is_none_or(|n| n.value.is_none()));
        }
        assert_eq!(cached.tree(app_name).unwrap(), uncached.tree(app_name).unwrap());
        assert_eq!(partial.tree(app_name).unwrap(), uncached.tree(app_name).unwrap());
    }

    #[test]
    fn cached_and_fallback_paths_produce_identical_trees() {
        assert_equivalent_trees(app, "Notepad");
        assert_equivalent_trees(geo_mock, "Geo");
        assert_equivalent_trees(|| {
            let mut items = vec![item("n0", WINDOW, &[])];
            for i in 1..=30 {
                items.push(item(&format!("n{i}"), 50026, &[]));
            }
            for (i, it) in items.iter_mut().enumerate().take(30) {
                it.children = vec![i + 1];
            }
            Mock::new(items, vec![("Deep".into(), vec![0])])
        }, "Deep");
        assert_equivalent_trees(|| {
            let mut m = app();
            m.cold = true;
            m
        }, "Notepad");
        assert_equivalent_trees(|| tree_with_n_elements(MAX_NODES + 50), "Big");
    }

    #[test]
    fn cached_password_guard_fails_closed_even_if_transport_supplies_value() {
        struct LeakyCache;
        impl Uia for LeakyCache {
            fn windows(&self, _: &str) -> Result<Vec<El>, ErrorCode> { Ok(vec!["0".into()]) }
            fn cached_windows(&self, _: &str) -> Result<Vec<CachedTree>, ErrorCode> {
                Ok(vec![CachedTree {
                    el: "0".into(),
                    name: "Win".into(),
                    control_type: WINDOW,
                    is_offscreen: Some(false),
                    bounds: None,
                    is_password: false,
                    is_multiline: false,
                    is_modal: false,
                    can_value: false,
                    value: None,
                    child_count: 1, cache_calls: 0,
                    children: vec![CachedTree {
                        el: "1".into(),
                        name: "Password".into(),
                        control_type: EDIT,
                        is_offscreen: Some(false),
                        bounds: None,
                        is_password: true,
                        is_multiline: false,
                        is_modal: false,
                        can_value: true,
                        value: Some("not-a-secret".into()),
                        children: vec![],
                        child_count: 0, cache_calls: 0,
                    }],
                }])
            }
            fn app_names(&self) -> Result<Vec<String>, ErrorCode> { Ok(vec!["App".into()]) }
            fn name(&self, _: &El) -> Option<String> { None }
            fn control_type(&self, _: &El) -> u32 { 0 }
            fn is_offscreen(&self, _: &El) -> Option<bool> { None }
            fn is_password(&self, _: &El) -> bool { false }
            fn is_multiline(&self, _: &El) -> bool { false }
            fn children(&self, _: &El) -> Result<Vec<El>, ErrorCode> { Ok(vec![]) }
            fn value(&self, _: &El) -> Option<String> { None }
            fn can_value(&self, _: &El) -> bool { false }
            fn set_value(&self, _: &El, _: &str) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
            fn can_invoke(&self, _: &El) -> bool { false }
            fn invoke(&self, _: &El) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
            fn foreground(&self) -> Option<String> { None }
            fn diagnostics(&self) -> Vec<Check> { vec![] }
        }
        let t = UiaPlatform::new(LeakyCache).tree("App").unwrap();
        assert_eq!(t.find("AXTextField", Some("Password")).unwrap().value, None);
        assert!(!format!("{t:?}").contains("not-a-secret"));
    }

    /// A transport whose cached read is the one tree given.
    struct Fixed(CachedTree);
    impl Uia for Fixed {
        fn windows(&self, _: &str) -> Result<Vec<El>, ErrorCode> { Ok(vec!["0".into()]) }
        fn cached_windows(&self, _: &str) -> Result<Vec<CachedTree>, ErrorCode> { Ok(vec![self.0.clone()]) }
        fn app_names(&self) -> Result<Vec<String>, ErrorCode> { Ok(vec!["App".into()]) }
        fn name(&self, _: &El) -> Option<String> { None }
        fn control_type(&self, _: &El) -> u32 { 0 }
        fn is_offscreen(&self, _: &El) -> Option<bool> { None }
        fn is_password(&self, _: &El) -> bool { false }
        fn is_multiline(&self, _: &El) -> bool { false }
        fn children(&self, _: &El) -> Result<Vec<El>, ErrorCode> { Ok(vec![]) }
        fn value(&self, _: &El) -> Option<String> { None }
        fn can_value(&self, _: &El) -> bool { false }
        fn set_value(&self, _: &El, _: &str) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
        fn can_invoke(&self, _: &El) -> bool { false }
        fn invoke(&self, _: &El) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
        fn foreground(&self) -> Option<String> { None }
        fn diagnostics(&self) -> Vec<Check> { vec![] }
    }

    fn cached(name: &str, control: u32, children: Vec<CachedTree>, child_count: usize) -> CachedTree {
        CachedTree {
            el: name.into(),
            name: name.into(),
            control_type: control,
            is_offscreen: Some(false),
            bounds: None,
            is_password: false,
            is_multiline: false,
            is_modal: false,
            can_value: false,
            value: None,
            children,
            child_count,
            cache_calls: 0,
        }
    }

    #[test]
    fn platform_calls_count_every_build_updated_cache_a_cached_read_made() {
        // the live bus walks a level at a time and says how many BuildUpdatedCache calls a window took
        for (said, counted) in [(0, 2), (1, 2), (37, 38)] {
            let p = UiaPlatform::new(Fixed(CachedTree { cache_calls: said, ..cached("Win", WINDOW, vec![], 0) }));
            p.tree("App").unwrap();
            assert_eq!(p.platform_calls(), Some(counted), "FindAllBuildCache + {said} BuildUpdatedCache (0 counts as one)");
        }
    }

    #[test]
    fn a_cached_read_cut_at_its_limit_counts_what_it_left_out() {
        // the bus stops past MAX_CACHE_ITEMS and keeps the real count: 3 of 50 buttons were read
        let read: Vec<CachedTree> = (0..3).map(|i| cached(&format!("B{i}"), BUTTON, vec![], 0)).collect();
        let p = UiaPlatform::new(Fixed(cached("Win", WINDOW, vec![cached("Pane", crate::roles::PANE, read, 50)], 1)));
        for compact in [false, true] {
            let t = p.tree_view("App", compact).unwrap();
            let pane = t.find("AXGroup", Some("Pane")).or_else(|| t.find("AXScrollArea", Some("Pane"))).expect("the pane");
            assert_eq!(pane.children.len(), 3, "compact={compact}");
            assert_eq!(pane.collapsed, 47, "what the cut left out is counted (compact={compact})");
        }
    }

    // ---- F5: what the hub may call without its lock

    #[test]
    fn a_transport_that_may_be_called_from_several_threads_gives_the_hub_a_handle_and_one_that_may_not_does_not() {
        use deskhand_core::Capability;
        let p = platform();
        let live = p.live_source().expect("a handle for a transport that says it is safe");
        // it answers as the platform does
        assert_eq!(format!("{:?}", live.tree_view("Notepad", false).unwrap()), format!("{:?}", p.tree_view("Notepad", false).unwrap()));
        assert!(live.can_act("Notepad") && !live.can_quit("Notepad") && !live.can_type_secret("Notepad"), "no quit and no typed secret here: those stay under the lock, refused at once");
        assert!(live.can_capability(&Capability::Windows { app: "Notepad".into() }) && !live.can_capability(&Capability::ClipboardRead));
        // a transport that does not say so keeps every call under the lock
        let mut m = app();
        m.serial = true;
        assert!(UiaPlatform::new(m).live_source().is_none());
    }

    #[test]
    fn what_goes_to_the_window_in_front_uses_the_front_and_what_is_an_elements_own_does_not() {
        use deskhand_core::{ElementId, Verb, WindowOp};
        let live = platform().live_source().unwrap();
        let el = || ElementId("1".into());
        for a in [Action::Key("return".into()), Action::TypeText("x".into()), Action::Activate, Action::Launch { activate: true }, Action::Quit, Action::Perform(el(), Verb::Focus), Action::Window { id: String::new(), title: None, op: WindowOp::Raise }] {
            assert!(live.uses_front("Notepad", &a), "{a:?} goes to whatever is in front");
        }
        for a in [Action::Click(el()), Action::AppendText(el(), "x".into()), Action::SetValue(el(), "x".into()), Action::Perform(el(), Verb::Increment), Action::Undo] {
            assert!(!live.uses_front("Notepad", &a), "{a:?} is the element's own");
        }
    }

    #[test]
    fn two_handles_share_one_platforms_counters_and_a_call_through_the_handle_is_counted() {
        let p = platform();
        let before = p.platform_calls().unwrap();
        let live = p.live_source().unwrap();
        live.tree_view("Notepad", false).unwrap();
        assert!(p.platform_calls().unwrap() > before, "the call made through the handle is the platform's call");
    }

    #[test]
    fn an_action_that_returns_closes_its_own_focus_window_and_not_another_actions() {
        // actions on different apps are in the platform together (F5): the one that returns first must not end the other's window
        let p = platform();
        p.focus_begin("Notepad", 1, Some("Other"));
        p.focus_begin("Other", 2, Some("Notepad"));
        p.focus_end_for(1);
        assert_eq!(p.focus.get().unwrap().open_windows(), [(1, true), (2, false)], "window 1 ended, window 2 is still open");
        p.focus_end_for(2);
        assert_eq!(p.focus.get().unwrap().open_windows(), [(1, true), (2, true)]);
    }

    // ---- R2.11 & R5.3: visible-rows + header folding and sub-linear call counts for 300/1,000/5,000-row lists

    fn long_list_mock(total: usize, visible_start: usize, visible_count: usize, header_at_end: bool) -> Mock {
        let pane = Bounds::new(0, 100, 400, 200);
        let mut kids = Vec::with_capacity(total + 1);
        let mut items = vec![
            at(item("Win", WINDOW, &[1]), 0, 0, 800, 600),
            at(item("Pane", crate::roles::PANE, &[2]), pane.x, pane.y, pane.w, pane.h),
            at(item("Items", crate::roles::LIST, &[]), 0, 100, 400, (total as i32) * 20),
        ];
        let header_idx = 3;
        items.push(Item {
            offscreen: Some(true), // scrolled out, yet kept because it is the header
            ..at(item("Header", crate::roles::HEADER, &[4, 5]), 0, -40, 400, 20)
        });
        // its column titles: a provider may flag the header off screen and say nothing about them (WinForms leaves
        // IsOffscreen to each element); the per-node read then keeps them, and so must the cached one
        for title in ["Name", "Value"] {
            items.push(Item { offscreen: None, ..at(item(title, crate::roles::HEADER_ITEM, &[]), 0, -40, 200, 20) });
        }
        if !header_at_end {
            kids.push(header_idx);
        }
        for i in 0..total {
            let in_view = i >= visible_start && i < visible_start + visible_count;
            let y = if in_view {
                100 + ((i - visible_start) as i32) * 20
            } else if i < visible_start {
                -1000
            } else {
                2000
            };
            let idx = items.len();
            items.push(Item {
                offscreen: Some(!in_view),
                ..at(item(&format!("Row {i}"), crate::roles::LIST_ITEM, &[]), 0, y, 400, 20)
            });
            kids.push(idx);
        }
        if header_at_end {
            kids.push(header_idx);
        }
        items[2].children = kids;
        Mock::new(items, vec![("BigList".into(), vec![0])])
    }

    #[test]
    fn visible_children_rule_matches_macos_semantics() {
        assert_eq!(visible_children(500, &[], &[0]), None);
        assert_eq!(visible_children(30, &(0..30).collect::<Vec<_>>(), &[]), None);
        let vis: Vec<usize> = (100..140).collect();
        let (keep, hidden) = visible_children(5_003, &vis, &[5_002]).unwrap();
        assert_eq!((keep.len(), keep.first(), keep.last(), hidden), (41, Some(&100), Some(&5_002), 5_003 - 41));
        assert_eq!(visible_children(50, &[3, 4, 4, 99], &[3, 60]), Some((vec![3, 4], 48)));
        assert_eq!(visible_children(25, &(1..25).collect::<Vec<_>>(), &[0]), None);
    }

    #[test]
    fn visible_rows_and_header_are_kept_with_real_ids_and_hidden_count_on_windows() {
        for header_at_end in [false, true] {
            let cached_p = UiaPlatform::new(long_list_mock(300, 100, 10, header_at_end));
            let mut no_cache = long_list_mock(300, 100, 10, header_at_end);
            no_cache.fail_cache = true;
            let uncached_p = UiaPlatform::new(no_cache);

            let compact = cached_p.tree_view("BigList", false).unwrap();
            let fallback = uncached_p.tree_view("BigList", false).unwrap();
            assert_eq!(compact, fallback, "cached and uncached folded trees must match (header_at_end={header_at_end})");

            let list = compact.find("AXList", Some("Items")).unwrap();
            assert_eq!(list.children.len(), 11, "10 visible rows + header");
            assert_eq!(list.collapsed, 290, "300 rows + 1 header - 11 kept");
            assert_eq!(list.note.as_deref(), Some(deskhand_core::VISIBLE_ROWS_NOTE));

            let row_offset = if header_at_end { 0 } else { 1 };
            let header_pos = if header_at_end { 300 } else { 0 };
            assert_eq!(list.find("AXHeading", Some("Header")).unwrap().id, format!("0.0.0.{header_pos}"));
            assert_eq!(list.find("AXGroup", Some("Row 100")).unwrap().id, format!("0.0.0.{}", 100 + row_offset));
            assert_eq!(list.find("AXGroup", Some("Row 109")).unwrap().id, format!("0.0.0.{}", 109 + row_offset));
            assert!(list.find("AXGroup", Some("Row 0")).is_none());
            assert!(list.find("AXGroup", Some("Row 299")).is_none());
        }

        // Scrolled to the end of a 5,000-row list
        let end_p = UiaPlatform::new(long_list_mock(5_000, 4_990, 10, false));
        let end_tree = end_p.tree_view("BigList", false).unwrap();
        let list = end_tree.find("AXList", Some("Items")).unwrap();
        assert_eq!(list.children.len(), 11);
        assert_eq!(list.collapsed, 4_990);
        assert_eq!(list.note.as_deref(), Some(deskhand_core::VISIBLE_ROWS_NOTE));
        assert_eq!(list.find("AXHeading", Some("Header")).unwrap().id, "0.0.0.0");
        assert_eq!(list.find("AXGroup", Some("Row 4999")).unwrap().id, "0.0.0.5000");

        // Short list (<= 20 rows) does not attach VISIBLE_ROWS_NOTE even if scrolled out
        let short_p = UiaPlatform::new(long_list_mock(15, 0, 15, false));
        let short_list = short_p.tree_view("BigList", false).unwrap();
        // the 5 rows below the 200px pane are counted; the header, flagged off screen and not kept in a short list, is not a
        // row, so it is left out silently (the rule from #176)
        assert_eq!(short_list.find("AXList", Some("Items")).unwrap().collapsed, 5, "5 rows outside the 200px pane");
        assert!(short_list.find("AXList", Some("Items")).unwrap().note.is_none());

        // When no non-header row is visible, a lone header is not kept (matches macOS visible_children)
        let none_vis = UiaPlatform::new(long_list_mock(50, 100, 0, false));
        let mut none_uncached_m = long_list_mock(50, 100, 0, false);
        none_uncached_m.fail_cache = true;
        let none_uncached = UiaPlatform::new(none_uncached_m);
        assert_eq!(none_vis.tree_view("BigList", false).unwrap(), none_uncached.tree_view("BigList", false).unwrap());
    }

    #[test]
    fn platform_calls_scale_sublinearly_for_300_1000_5000_row_lists() {
        let mut cached_counts = Vec::new();
        let mut uncached_counts = Vec::new();
        for n in [300, 1_000, 5_000] {
            let p = UiaPlatform::new(long_list_mock(n, 0, 10, false));
            let t = p.tree_view("BigList", false).unwrap();
            let calls = p.platform_calls().unwrap();
            assert_eq!(calls, p.uia.calls() as u64, "platform_calls tracks mock COM calls at n={n}");
            assert_eq!(t.find("AXList", Some("Items")).unwrap().children.len(), 11);
            assert_eq!(t.find("AXList", Some("Items")).unwrap().collapsed, n - 10);
            cached_counts.push(calls);

            let mut um = long_list_mock(n, 0, 10, false);
            um.fail_cache = true;
            let up = UiaPlatform::new(um);
            let _ = up.tree_view("BigList", false).unwrap();
            uncached_counts.push(up.platform_calls().unwrap());
        }
        assert!(cached_counts[2] <= 5, "cached calls at 5,000 rows stayed constant: {cached_counts:?}");
        assert_eq!(cached_counts[0], cached_counts[1], "300 vs 1,000 rows must be flat: {cached_counts:?}");
        assert_eq!(cached_counts[1], cached_counts[2], "1,000 vs 5,000 rows must be flat: {cached_counts:?}");
        assert!(uncached_counts[2] > uncached_counts[1] * 3, "uncached calls scale linearly: {uncached_counts:?}");
        assert!(cached_counts[2] * 100 < uncached_counts[2], "cache cuts 5,000-row calls by >100x: {cached_counts:?} vs {uncached_counts:?}");
    }

    #[test]
    fn use_cache_false_bypasses_cached_windows() {
        struct NoCache(Mock);
        impl Uia for NoCache {
            fn use_cache(&self) -> bool { false }
            fn windows(&self, app: &str) -> Result<Vec<El>, ErrorCode> { self.0.windows(app) }
            fn cached_windows(&self, _: &str) -> Result<Vec<CachedTree>, ErrorCode> { panic!("cached_windows must not be called when use_cache() is false") }
            fn app_names(&self) -> Result<Vec<String>, ErrorCode> { self.0.app_names() }
            fn name(&self, el: &El) -> Option<String> { self.0.name(el) }
            fn control_type(&self, el: &El) -> u32 { self.0.control_type(el) }
            fn is_offscreen(&self, el: &El) -> Option<bool> { self.0.is_offscreen(el) }
            fn bounds(&self, el: &El) -> Option<Bounds> { self.0.bounds(el) }
            fn is_password(&self, el: &El) -> bool { self.0.is_password(el) }
            fn is_multiline(&self, el: &El) -> bool { self.0.is_multiline(el) }
            fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode> { self.0.children(el) }
            fn value(&self, el: &El) -> Option<String> { self.0.value(el) }
            fn can_value(&self, el: &El) -> bool { self.0.can_value(el) }
            fn set_value(&self, el: &El, text: &str) -> Result<(), ErrorCode> { self.0.set_value(el, text) }
            fn replace_text_quiet(&self, el: &El, start: usize, len: Option<usize>, text: &str) -> Result<(), ErrorCode> { self.0.replace_text_quiet(el, start, len, text) }
            fn click_quiet(&self, el: &El) -> Result<(), ErrorCode> { self.0.click_quiet(el) }
            fn can_invoke(&self, el: &El) -> bool { self.0.can_invoke(el) }
            fn invoke(&self, el: &El) -> Result<(), ErrorCode> { self.0.invoke(el) }
            fn foreground(&self) -> Option<String> { self.0.foreground() }
            fn diagnostics(&self) -> Vec<Check> { vec![] }
        }
        let p = UiaPlatform::new(NoCache(app()));
        assert!(p.tree_view("Notepad", false).is_ok());
    }

    // ---- dialog scoping (R2.2): a window whose WindowPattern.IsModal is true narrows the compact read to itself ----

    /// 0 window "Doc" -> [1 "Bold", 2 pane -> [3 "Italic"], 4 window "Confirm" (owned by Doc) -> [5 text, 6 "OK"]]
    fn with_owned_window(modal: bool) -> Mock {
        let items = vec![
            item("Doc", WINDOW, &[1, 2, 4]),
            item("Bold", BUTTON, &[]),
            item("", crate::roles::PANE, &[3]),
            item("Italic", BUTTON, &[]),
            Item { modal, ..item("Confirm", WINDOW, &[5, 6]) },
            item("Discard changes?", TEXT, &[]),
            item("OK", BUTTON, &[]),
        ];
        Mock::new(items, vec![("Word".into(), vec![0])])
    }

    #[test]
    fn a_modal_window_is_marked_modal_and_stays_a_window_whether_read_cached_or_per_node() {
        for cache in [true, false] {
            let mut m = with_owned_window(true);
            m.fail_cache = !cache;
            let t = UiaPlatform::new(m).tree("Word").unwrap();
            let d = t.find("AXWindow", Some("Confirm")).unwrap();
            assert!(d.modal, "cache={cache}");
            assert!(!t.find("AXWindow", Some("Doc")).unwrap().modal, "the owner is not modal");
            assert!(!t.find("AXButton", Some("OK")).unwrap().modal, "only a window can be");
        }
    }

    #[test]
    fn an_owned_window_that_is_not_modal_is_just_a_window_and_scopes_nothing() {
        for cache in [true, false] {
            let mut m = with_owned_window(false);
            m.fail_cache = !cache;
            let p = UiaPlatform::new(m);
            assert!(!p.tree("Word").unwrap().find("AXWindow", Some("Confirm")).unwrap().modal);
            let compact = p.tree_view("Word", false).unwrap();
            assert!(compact.find("AXButton", Some("Bold")).is_some(), "the owner can still be used, so it is listed");
            assert!(compact.dialog_scoped().is_none());
        }
    }

    #[test]
    fn the_compact_read_lists_only_the_modal_window_and_the_path_to_it_and_counts_the_rest() {
        let p = UiaPlatform::new(with_owned_window(true));
        let full = p.tree_view("Word", true).unwrap();
        assert!(full.find("AXButton", Some("Bold")).is_some() && full.find("AXButton", Some("OK")).is_some(), "the full read shows everything:\n{}", full.render());
        let scoped = p.tree_view("Word", false).unwrap().dialog_scoped().expect("a modal window is open");
        assert!(scoped.find("AXButton", Some("OK")).is_some() && scoped.find("AXStaticText", Some("Discard changes?")).is_some());
        assert!(scoped.find("AXButton", Some("Bold")).is_none() && scoped.find("AXButton", Some("Italic")).is_none());
        let owner = scoped.find("AXWindow", Some("Doc")).unwrap();
        assert_eq!(owner.collapsed, 3, "Bold, the pane and Italic are counted: {}", scoped.render());
        assert!(scoped.render().contains("AXWindow \"Doc\" (+3 hidden)") && scoped.render().contains("-- dialog open"), "{}", scoped.render());
        assert_eq!(scoped.find("AXButton", Some("OK")).unwrap().id, full.find("AXButton", Some("OK")).unwrap().id, "ids are the full tree's");
    }

    #[test]
    fn a_modal_window_at_the_top_is_scoped_the_same_when_ui_automation_lists_it_beside_its_owner() {
        let items = vec![
            item("Doc", WINDOW, &[1]),
            item("Bold", BUTTON, &[]),
            Item { modal: true, ..item("Confirm", WINDOW, &[3]) },
            item("OK", BUTTON, &[]),
        ];
        let p = UiaPlatform::new(Mock::new(items, vec![("Word".into(), vec![0, 2])]));
        let scoped = p.tree_view("Word", false).unwrap().dialog_scoped().unwrap();
        assert_eq!(scoped.children.len(), 1);
        assert_eq!((scoped.children[0].title.as_str(), scoped.collapsed), ("Confirm", 2), "the owner and its button are counted");
    }

    #[test]
    fn a_transport_that_cannot_tell_scopes_nothing() {
        struct Blind;
        impl Uia for Blind {
            fn windows(&self, _: &str) -> Result<Vec<El>, ErrorCode> { Ok(vec!["0".into()]) }
            fn app_names(&self) -> Result<Vec<String>, ErrorCode> { Ok(vec!["App".into()]) }
            fn name(&self, _: &El) -> Option<String> { Some("Win".into()) }
            fn control_type(&self, _: &El) -> u32 { WINDOW }
            fn is_offscreen(&self, _: &El) -> Option<bool> { None }
            fn is_password(&self, _: &El) -> bool { false }
            fn is_multiline(&self, _: &El) -> bool { false }
            fn children(&self, _: &El) -> Result<Vec<El>, ErrorCode> { Ok(vec![]) }
            fn value(&self, _: &El) -> Option<String> { None }
            fn can_value(&self, _: &El) -> bool { false }
            fn set_value(&self, _: &El, _: &str) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
            fn can_invoke(&self, _: &El) -> bool { false }
            fn invoke(&self, _: &El) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
            fn foreground(&self) -> Option<String> { None }
            fn diagnostics(&self) -> Vec<Check> { vec![] }
        }
        assert!(!UiaPlatform::new(Blind).tree("App").unwrap().children[0].modal);
    }

    /// 0 window "Doc" (0,0 400x300) -> [1 "Bold" (10,10), 2 window "Confirm" (`rect`) owned by Doc, modal or not -> [3 "OK" (`ok`)]]
    fn owned_at(rect: Bounds, ok: Bounds, modal: bool) -> Mock {
        let items = vec![
            Item { rect: Some(Bounds::new(0, 0, 400, 300)), ..item("Doc", WINDOW, &[1, 2]) },
            Item { rect: Some(Bounds::new(10, 10, 60, 20)), ..item("Bold", BUTTON, &[]) },
            Item { rect: Some(rect), modal, ..item("Confirm", WINDOW, &[3]) },
            Item { rect: Some(ok), ..item("OK", BUTTON, &[]) },
        ];
        Mock::new(items, vec![("Word".into(), vec![0])])
    }

    #[test]
    fn a_modal_window_outside_or_half_outside_its_owner_keeps_its_controls_in_the_compact_read() {
        // beside the owner (a second monitor) and sticking out of it, with OK outside the owner's rectangle either way
        for (name, rect, ok) in [
            ("beside", Bounds::new(2000, 100, 300, 200), Bounds::new(2100, 250, 80, 30)),
            ("half out", Bounds::new(300, 200, 400, 300), Bounds::new(600, 450, 80, 30)),
        ] {
            for cache in [true, false] {
                let mut m = owned_at(rect, ok, true);
                m.fail_cache = !cache;
                let p = UiaPlatform::new(m);
                let compact = p.tree_view("Word", false).unwrap();
                assert!(compact.find("AXWindow", Some("Confirm")).is_some_and(|d| d.modal), "{name} cache={cache}: the dialog is kept:\n{}", compact.render());
                assert!(compact.find("AXButton", Some("OK")).is_some(), "{name} cache={cache}: so is its OK button (judged against the dialog, not the owner):\n{}", compact.render());
                let scoped = compact.dialog_scoped().unwrap_or_else(|| panic!("{name} cache={cache}: scoping must apply"));
                assert_eq!(scoped.find("AXButton", Some("OK")).unwrap().id, "0.1.0");
                assert!(scoped.find("AXButton", Some("Bold")).is_none(), "{name}: the owner's controls are hidden");
            }
        }
    }

    #[test]
    fn a_window_that_is_not_modal_outside_its_owner_is_still_counted_and_left_out() {
        let p = UiaPlatform::new(owned_at(Bounds::new(2000, 100, 300, 200), Bounds::new(2100, 250, 80, 30), false));
        let compact = p.tree_view("Word", false).unwrap();
        assert!(compact.find("AXWindow", Some("Confirm")).is_none());
        assert_eq!(compact.find("AXWindow", Some("Doc")).unwrap().collapsed, 1, "counted, as before");
    }
}
