//! Walking and acting on an accessibility tree, written against the `A11y` trait so it can be tested
//! with an in-memory tree and run for real over D-Bus (`bus.rs`).
use crate::input::{desktop_alias, desktop_id, entry_names, session_refusal_detail, EntryInfo, Session};
use crate::roles::{ax_role, has_state, is_modal_dialog, STATE_ACTIVE, STATE_CHECKED, STATE_EDITABLE, STATE_MULTI_LINE, STATE_SHOWING};
use deskhand_core::{
    child_id, clip_for_children, off_screen, parse_path, snippet, Action, Bounds, Check, ElementId, ErrorCode, Event, EventKind,
    EventSink, Foreground, Node, Outcome, Platform, Subscription,
};
use std::sync::Arc;
use std::time::Duration;

/// An element on the accessibility bus: (bus name, object path).
pub type El = (String, String);

const MAX_NODES: usize = 2000;
/// Lists and tables longer than this apply the visible-rows + header rule (same threshold as macOS, R2.11).
const VISIBLE_ROW_THRESHOLD: usize = 20;
/// The most items a `Cache.GetItems` answer may hold before it is refused and the per-node path is used.
pub(crate) const MAX_CACHE_ITEMS: usize = 20_000;
/// Chromium (Electron, Chrome) wraps a page in about ten nameless panels before its first control, so a table row
/// lands at depth 12 and its cells would be cut; the node budget, not this, is what bounds the cost of a wide tree.
const MAX_DEPTH: usize = 24;

/// A change the accessibility bus reported, before we turn it into an `Event`.
/// `kind` is AT-SPI's own spelling, e.g. `object:text-changed:insert`, `window:create`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawEvent {
    pub kind: String,
    /// AT-SPI's `detail1`; for `state-changed` it is 1 when the state was set and 0 when cleared.
    pub detail1: i32,
    pub source: El,
}

/// Called from the bus's own thread for every raw event of one application.
pub type RawSink = Box<dyn Fn(RawEvent) + Send + Sync>;

/// One accessible element returned in bulk by `org.a11y.atspi.Cache.GetItems`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedItem {
    pub el: El,
    pub parent: El,
    pub index_in_parent: i32,
    pub child_count: i32,
    /// Short interface names, e.g. `"Text"`, `"Component"`, `"Action"`.
    pub interfaces: Vec<String>,
    pub name: String,
    pub role_name: String,
    pub states: Vec<u32>,
    /// Screen bounds if the cache carries them (`None` from standard AT-SPI `Cache.GetItems`).
    pub bounds: Option<Bounds>,
}

/// The questions we ask the accessibility bus. Everything is by element; failures to answer a
/// question about one element (it vanished, the app is busy) come back as `None`/empty, not as a
/// reason to abandon the whole tree.
pub trait A11y: Send + Sync {
    /// Applications registered with the accessibility registry.
    fn applications(&self) -> Result<Vec<El>, ErrorCode>;
    /// Whether bulk `Cache.GetItems` reads should be attempted (false when `DESKHAND_NO_CACHE=1`).
    fn use_cache(&self) -> bool { true }
    /// Bulk-read every cached accessible item of the application at `root`
    /// (`org.a11y.atspi.Cache.GetItems`). `Unsupported` when the application has no cache interface.
    fn cache_items(&self, _root: &El) -> Result<Vec<CachedItem>, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }
    fn name(&self, el: &El) -> Option<String>;
    fn role_name(&self, el: &El) -> Option<String>;
    fn states(&self, el: &El) -> Vec<u32>;
    /// Short interface names the element implements, e.g. "Text", "EditableText", "Action".
    fn interfaces(&self, el: &El) -> Vec<String>;
    fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode>;
    /// The whole text of an element that implements `Text`.
    fn text(&self, el: &El) -> Option<String>;
    /// Characters in the text.
    fn char_count(&self, el: &El) -> Option<i32>;
    fn insert_text(&self, el: &El, at: i32, text: &str) -> Result<bool, ErrorCode>;
    fn do_action(&self, el: &El, index: i32) -> Result<bool, ErrorCode>;
    /// Where the element is on screen, in screen coordinates (`Component.GetExtents`). One call, made
    /// without first asking whether the element implements `Component`: an element that does not (the
    /// application itself, most labels in some toolkits) answers with an error, which is `None`. An
    /// extent with no area (0x0, or the -1 some toolkits give for "unknown") is also `None`, so such an
    /// element is never judged off-screen. Default: not known.
    fn bounds(&self, _el: &El) -> Option<Bounds> { None }
    /// Where the element is inside its top-level window (`Component.GetExtents` in window coordinates). Only asked
    /// of a toolkit that cannot say where on screen (see `positions_are_window_relative`). Default: not known.
    fn window_extents(&self, _el: &El) -> Option<Bounds> { None }
    fn diagnostics(&self) -> Vec<Check>;
    /// Deliver every event the application at `app` emits to `sink` until the returned function is
    /// called. Default: not supported.
    fn watch(&self, _app: &El, _sink: RawSink) -> Result<Box<dyn FnOnce() + Send>, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    // ---- input beyond the tree (see `act.rs`) -------------------------------------------------------
    // Every default says "this transport cannot": the action is then `unsupported`, never approximated.

    /// `Component.GrabFocus`; `false` when the toolkit would not.
    fn grab_focus(&self, _el: &El) -> Result<bool, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// `Component.ScrollTo(ANYWHERE)`; `false` when the toolkit would not.
    fn scroll_to(&self, _el: &El) -> Result<bool, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The names of the element's `Action` interface actions, in index order.
    fn action_names(&self, _el: &El) -> Vec<String> { vec![] }
    /// The `Value` interface: current, minimum, maximum and smallest step. `None` without it.
    fn value_range(&self, _el: &El) -> Option<ValueRange> { None }
    fn set_current_value(&self, _el: &El, _value: f64) -> Result<bool, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// `Text.CaretOffset`, in characters.
    fn caret(&self, _el: &El) -> Option<i32> { None }
    fn set_caret(&self, _el: &El, _offset: i32) -> Result<bool, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The first selection as `(start, end)` in characters; `None` when there is none.
    fn selection(&self, _el: &El) -> Option<(i32, i32)> { None }
    /// Make `start..end` the (first) selection.
    fn select_range(&self, _el: &El, _start: i32, _end: i32) -> Result<bool, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// `Text.GetText(start, end)`.
    fn text_range(&self, _el: &El, _start: i32, _end: i32) -> Option<String> { None }
    /// The display session, which decides whether synthetic input is possible at all.
    fn session(&self) -> Session { Session::Unknown }
    /// How long, in seconds, the person has been away from the keyboard and mouse; `None` when it cannot be read.
    fn idle_secs(&self) -> Option<f64> { None }
    /// The window the window manager calls active (`_NET_ACTIVE_WINDOW` on the root window, X11 only): one property read
    /// on the X connection, cheap enough for the focus watch to ask every 15 ms. `Some(0)`: no window is active.
    /// `None`: not an X11 session, no X connection, or no window manager that publishes the property.
    fn active_window(&self) -> Option<u32> { None }
    /// How long the *person* has been away from keyboard and mouse, from the X server's own idle counter, with input this
    /// process sent itself (XTEST, through `send_chord`) not counted as theirs. `None`: cannot be told, or the last input
    /// was ours.
    fn focus_idle(&self) -> Option<Duration> { None }
    /// Ask the window manager to make `window` the active one: the EWMH client message, sent as an application, and nothing
    /// else. The window manager may refuse (focus-stealing prevention); `Ok` means the request went out, not that it took
    /// effect, so the caller reads `active_window` afterwards.
    fn request_active_window(&self, _window: u32) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Whether the window exists and is on screen.
    fn window_viewable(&self, _window: u32) -> bool { false }
    /// Press this `xdotool key` spec (XTEST: the focused window receives it). X11 only; the caller has already
    /// checked the session, the app in front and the person.
    fn send_chord(&self, _spec: &str) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The process id behind an application's bus connection.
    fn app_pid(&self, _app: &El) -> Option<u32> { None }
    /// Ask the window manager to make this process's window the active one (`_NET_ACTIVE_WINDOW`). X11 only.
    fn activate_pid(&self, _pid: u32) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The top-level windows of process `pid` that the window manager manages, with their place and state (`_NET_CLIENT_LIST`
    /// and the window properties around it), in a stable order (by window id). X11 with an EWMH window manager only:
    /// `Unsupported` anywhere else (Wayland: a client cannot see or move other clients' windows), `Unavailable` with no
    /// window manager that publishes the list. R3.6.
    fn x_windows(&self, _pid: u32) -> Result<Vec<XWindow>, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// One window operation as the EWMH request an application sends the window manager (`_NET_MOVERESIZE_WINDOW`,
    /// `WM_CHANGE_STATE`, `_NET_CLOSE_WINDOW`, `_NET_RESTACK_WINDOW`, `_NET_WM_STATE`), and nothing else: no key, no
    /// pointer, no activation request. `Ok` means the request went out, not that the window manager did it: the caller reads
    /// `x_windows` afterwards.
    fn x_window_write(&self, _window: u32, _op: &deskhand_core::WindowOp) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The name of the program behind an application's bus connection (its executable's base name).
    fn process_name(&self, _app: &El) -> Option<String> { None }
    /// Start a desktop entry by id (`gtk-launch`). `NotFound` if there is no such entry.
    fn launch_entry(&self, _id: &str) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }
    /// The desktop entry with this id (without `.desktop`), if one is installed: what it is called and what
    /// it runs. A launch starts what the entry runs, whatever its id says.
    /// Entry's `Name=` and `Exec=` without opening a shell.
    fn entry_info(&self, _id: &str) -> Option<EntryInfo> { None }
    /// Why a call failed `unavailable` (AT-SPI bus down, D-Bus timeout). Default: none.
    fn unavailable_detail(&self, _app: &str) -> Option<String> { None }
    /// Whether this transport may be used from several threads at once, each for its own app (F5): the hub then makes an action's, a
    /// read's and a `capability`'s call without its lock, so a hung app holds up only its own thread. Default: no, and every call is
    /// made under the hub lock. The real bus says yes: the D-Bus connection is thread-safe, each call has its own 3 s timeout, and
    /// what it keeps (the X connection, the last input) is behind a lock.
    fn concurrent(&self) -> bool { false }
    /// Why an empty or near-empty tree happened (AT-SPI disabled, Electron/Chromium). Default: none.
    fn empty_tree_cause(&self, _app: &str) -> Option<deskhand_core::EmptyTreeCause> { None }
    /// What is on the screen in `area` (root coordinates; X11 only), the client area of X window `window`, as BGRA rows from
    /// the top, with the part of `area` that was on the screen; whatever window is stacked above `window` is painted black
    /// (see `x11::X11::capture`). It reads the screen and sends nothing to any window. Default: `Unsupported` (Wayland: a
    /// client cannot read other clients' pixels without the person's consent through a portal).
    fn x_capture(&self, _window: u32, _area: Bounds) -> Result<Picture, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// Why the last `x_capture` was refused, when there is more to say than its code (taken). Default: nothing.
    fn capture_detail(&self) -> Option<String> { None }
    /// The recogniser that reads text from a window's pixels (R2.6), if this transport has one: the real bus gives tesseract,
    /// a mock canned answers. The picture it reads is the one `x_capture` takes (see `shot`). Default: none, and `ocr` is
    /// `unsupported`.
    fn ocr_recognizer(&self) -> Option<Arc<dyn deskhand_core::ocr::shot::Recognizer>> { None }
    /// Wait; a mock does not.
    fn sleep(&self, d: Duration) { std::thread::sleep(d) }
}

/// A top-level window the window manager manages (`_NET_CLIENT_LIST`), as `list_windows` needs it (R3.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XWindow {
    pub id: u32,
    pub title: String,
    /// The client area in root coordinates (what `_NET_MOVERESIZE_WINDOW` with static gravity sets), not the frame the
    /// window manager draws around it; `None` for a minimized window, which no longer has a place.
    pub bounds: Option<Bounds>,
    pub minimized: bool,
    pub fullscreen: bool,
    /// It is the window `_NET_ACTIVE_WINDOW` names.
    pub active: bool,
    /// No other window of the same process is above it in `_NET_CLIENT_LIST_STACKING`.
    pub on_top: bool,
}

/// Pixels read from the screen by `A11y::x_capture`: BGRA, four bytes a pixel, rows from the top, no padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    /// The part of the asked area that was on the screen, in root coordinates (pixels, which are also the points
    /// accessibility positions use on X11).
    pub bounds: Bounds,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// What the `Value` interface reports for a slider or spin button.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ValueRange {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    /// `MinimumIncrement`: 0 when the toolkit does not say.
    pub step: f64,
}

pub struct AtspiPlatform<B: A11y> {
    pub a11y: Arc<B>,
    /// What the event translators' id caches count into (`Platform::cache_stats`, R5.5).
    cache_counters: Arc<deskhand_core::CacheCounters>,
    /// Who is in front by X11 window, with the accessibility lookup behind it (R5.2); also what the focus watch reads.
    front: Arc<crate::focus::LinuxFront<B>>,
    /// The focus watch's thread, started by the first action it is asked to watch on an X11 session (R5.2). Shared with the handle the
    /// hub calls without its lock (`AtspiLive`).
    focus: Arc<std::sync::OnceLock<deskhand_core::FocusMonitor>>,
    /// AT-SPI / D-Bus calls made during tree reads (`Platform::platform_calls`, R0.5).
    calls: Arc<deskhand_core::CallCounter>,
}

/// The application whose window the toolkit calls active (the first one that has one).
pub(crate) fn active_app_el<A: A11y + ?Sized>(a11y: &A) -> Option<El> {
    a11y.applications().ok()?.into_iter().find(|app| a11y.children(app).unwrap_or_default().iter().any(|w| has_state(&a11y.states(w), STATE_ACTIVE)))
}

/// The app whose window the toolkit calls active, by the accessibility tree: several D-Bus calls, so the focus watch asks
/// it only when the X11 active window changes.
pub(crate) fn active_app<A: A11y + ?Sized>(a11y: &A) -> Option<String> {
    let app = active_app_el(a11y)?;
    a11y.name(&app).filter(|n| !n.is_empty())
}


impl<B: A11y + 'static> AtspiPlatform<B> {
    /// Whether there is a focus watch here: an X11 session (Wayland lets a client neither see the front nor take it).
    fn focus_supported(&self) -> bool { self.a11y.session() == Session::X11 }

    fn monitor(&self) -> &deskhand_core::FocusMonitor {
        self.focus.get_or_init(|| deskhand_core::FocusMonitor::spawn(Arc::clone(&self.front) as Arc<dyn deskhand_core::FrontSource>))
    }
}

impl<B: A11y> AtspiPlatform<B> {
    /// A second handle on the same platform: everything it holds is shared, so a call made through it is a call of this one.
    pub(crate) fn handle(&self) -> Self {
        Self { a11y: Arc::clone(&self.a11y), cache_counters: Arc::clone(&self.cache_counters), front: Arc::clone(&self.front), focus: Arc::clone(&self.focus), calls: Arc::clone(&self.calls) }
    }

    pub fn new(a11y: B) -> Self {
        let a11y = Arc::new(a11y);
        Self { front: Arc::new(crate::focus::LinuxFront::new(Arc::clone(&a11y), active_app::<B>)), a11y, cache_counters: deskhand_core::CacheCounters::new(), focus: Arc::new(std::sync::OnceLock::new()), calls: deskhand_core::CallCounter::new() }
    }

    /// The application an `app` argument means: the one called exactly that, or, as `Name#pid`, the one of that name whose
    /// process is `pid`. A name that two applications go by (two processes) is refused rather than resolved to the first, and
    /// says so (`take_ambiguous`): nothing is read or done.
    fn find_app_root(&self, app: &str, count: bool) -> Result<El, ErrorCode> {
        if count { self.calls.inc(); }
        let (name, sel) = deskhand_core::split_instance(app);
        let mut named: Vec<(El, Option<u32>)> = vec![];
        for el in self.a11y.applications()? {
            if count { self.calls.inc(); }
            if self.a11y.name(&el).as_deref() == Some(name) {
                let pid = self.a11y.app_pid(&el);
                named.push((el, pid));
            }
        }
        if let Some(want) = sel {
            return named.into_iter().find(|(_, p)| *p == Some(want)).map(|(el, _)| el).ok_or(ErrorCode::NotFound);
        }
        if named.len() > 1 {
            // one process that registered twice is one app; two that cannot be told apart by pid are not
            let known: Vec<u32> = named.iter().filter_map(|(_, p)| *p).collect();
            let same_process = known.len() == named.len() && known.iter().all(|p| *p == known[0]);
            if !same_process {
                let mut distinct = known.clone();
                distinct.sort_unstable();
                distinct.dedup();
                let why = if known.len() == named.len() && distinct.len() > 1 { deskhand_core::ambiguous_detail(name, &distinct) } else { deskhand_core::ambiguous_unaddressable_detail(name, named.len()) };
                deskhand_core::note_ambiguous(app, why);
                return Err(ErrorCode::NotFound);
            }
        }
        named.into_iter().next().map(|(el, _)| el).ok_or(ErrorCode::NotFound)
    }

    /// The application named exactly `app`. Names are compared as plain strings, so the name the
    /// policy checked is the name that gets resolved.
    pub(crate) fn app_root(&self, app: &str) -> Result<El, ErrorCode> {
        self.find_app_root(app, false)
    }

    /// The desktop entry an app name is the id of, if there is one (a running app's name rarely is).
    pub(crate) fn entry(&self, app: &str) -> Option<(String, EntryInfo)> {
        let id = desktop_id(app)?;
        let stem = desktop_alias(&id).unwrap_or(id);
        self.a11y.entry_info(&stem).map(|i| (stem, i))
    }

    pub(crate) fn resolve(&self, app: &str, id: &str) -> Result<El, ErrorCode> {
        let path = parse_path(id).ok_or(ErrorCode::InvalidInput)?;
        let mut el = self.app_root(app)?;
        for i in path {
            el = self.a11y.children(&el)?.into_iter().nth(i).ok_or(ErrorCode::NotFound)?;
        }
        Ok(el)
    }

    /// Read the tree. Tries `org.a11y.atspi.Cache.GetItems` first (one call for the whole
    /// application), falling back to per-node calls when the cache is absent, fails, or is
    /// incomplete for a node. With `prune` (the compact view) what is outside the window, or
    /// scrolled out of a scroll area, is not read at all: it costs no node budget, and its parent
    /// counts it in `collapsed`.
    fn read(&self, app: &str, prune: bool) -> Result<Node, ErrorCode> {
        let root = self.find_app_root(app, true)?;
        let mut budget = MAX_NODES;
        let cache = if self.a11y.use_cache() {
            self.calls.inc();
            let trace = std::env::var_os("DESKHAND_CACHE_TRACE").is_some();
            match self.a11y.cache_items(&root) {
                Ok(items) => {
                    let raw_len = items.len();
                    if raw_len > MAX_CACHE_ITEMS {
                        if trace { eprintln!("cache-trace[linux]: refused cache len={raw_len} > MAX_CACHE_ITEMS={MAX_CACHE_ITEMS}"); }
                        None
                    } else {
                        let kept: Vec<_> = items.into_iter().filter(|i| i.el.0 == root.0).collect();
                        let kept_len = kept.len();
                        let tc = TreeCache::new(kept);
                        if tc.by_el.contains_key(&root) {
                            if trace { eprintln!("cache-trace[linux]: ok raw={raw_len} kept={kept_len} inconsistent={}", tc.inconsistent.len()); }
                            Some(tc)
                        } else {
                            if trace { eprintln!("cache-trace[linux]: missing root={root:?} raw={raw_len} kept={kept_len} sample={:?}", tc.by_el.keys().take(3).collect::<Vec<_>>()); }
                            None
                        }
                    }
                }
                Err(e) => {
                    if trace { eprintln!("cache-trace[linux]: cache_items err={e:?} root={root:?}"); }
                    None
                }
            }
        } else {
            None
        };
        // `build_node` numbers each child by its index among *all* of its parent's children on the bus,
        // including ones it then hides, so ids resolve by position even with gaps.
        let web = std::cell::Cell::new(false);
        match self.build_node(&root, String::new(), 0, &mut budget, Scope { clip: prune.then_some(None), relative: false, keep_header: false, web: &web }, cache.as_ref()) {
            Read::Node { node: mut n, .. } => {
                // R2.2: an app that shows a web document (Chromium's `<dialog>.showModal()` arrives as a top-level `dialog` with
                // MODAL, in the shape of a native one) has dialogs that belong to its page: they must not hide the application's own
                // menus and other windows, which stay usable. The price: a native dialog of such an app (WebKit, Gecko, Electron's
                // `showMessageBox`) is not scoped either; the full read has it and the page's own reader is the browser extension.
                if web.get() { clear_modal(&mut n); }
                Ok(n)
            }
            _ => Err(ErrorCode::NotFound),
        }
    }

    /// Whether the toolkit puts every element at 0,0 on screen but places it correctly inside its window. A window
    /// that is itself at 0,0 is asked; one that is anywhere else has screen positions that mean something. The window
    /// must answer window coordinates at all, and some element must have a screen position of 0,0 and a window
    /// position that is not: then every position below it is read in window coordinates (GTK4, seen in CI).
    fn positions_are_window_relative(&self, window: &El, window_bounds: Option<Bounds>, cache: Option<&TreeCache>) -> bool {
        if !window_bounds.is_some_and(|b| b.x == 0 && b.y == 0) {
            return false;
        }
        self.calls.inc();
        if self.a11y.window_extents(window).is_none() {
            return false;
        }
        // look at the first few elements below the window, breadth first: one of them proves it
        let mut queue = std::collections::VecDeque::from([window.clone()]);
        let mut seen = 0;
        while let Some(e) = queue.pop_front() {
            if seen >= 48 { break; }
            seen += 1;
            let kids = match cache.and_then(|c| c.children_if_trusted(&e)) {
                Some(k) => k,
                None => {
                    self.calls.inc();
                    self.a11y.children(&e).unwrap_or_default()
                }
            };
            for k in kids.into_iter().take(24) {
                self.calls.inc();
                let screen = self.a11y.bounds(&k);
                self.calls.inc();
                let win = self.a11y.window_extents(&k);
                if screen.is_some_and(|b| b.x == 0 && b.y == 0) && win.is_some_and(|b| b.x != 0 || b.y != 0) {
                    return true;
                }
                queue.push_back(k);
            }
        }
        false
    }

    /// Reads one element and what is below it, under `scope`.
    fn build_node(
        &self,
        el: &El,
        id: String,
        depth: usize,
        budget: &mut usize,
        scope: Scope,
        cache: Option<&TreeCache>,
    ) -> Read {
        let Scope { clip, relative, keep_header, web } = scope;
        let cached = cache.and_then(|c| c.by_el.get(el));
        let (states, role_name) = match cached {
            Some(it) => (it.states.clone(), it.role_name.clone()),
            None => {
                self.calls.inc();
                let s = self.a11y.states(el);
                self.calls.inc();
                (s, self.a11y.role_name(el).unwrap_or_default())
            }
        };
        let header_node = is_header(&role_name);
        // Anything not on screen (closed menus, hidden panes) is out of the agent's view. Some
        // toolkits report no state at all; then we cannot tell, and keep the element.
        // GTK3 switches SHOWING off for a viewport once its scroll area has been scrolled (and gives it no position),
        // while the rows inside it are in view: a viewport is only a frame around them, so it is looked through.
        let see_through = role_name == "viewport" && !visible(&role_name, &states);
        let mut forced = false;
        let mut child_clip_override = false;
        if !see_through && !visible(&role_name, &states) {
            if keep_header && header_node {
                forced = true;
                child_clip_override = true;
            } else {
                return Read::NotShowing { row: is_row(&role_name) };
            }
        }
        if role_name == "document web" { web.set(true); }
        // In window-relative mode (GTK4), screen bounds are always (0,0) and discarded; skip calling `bounds(el)`
        // below the window so we don't pay two `GetExtents` D-Bus calls per element.
        let bounds = if relative && depth > 1 {
            None
        } else {
            match cached {
                _ if see_through => None,
                Some(it) if it.bounds.is_some() => it.bounds.filter(Bounds::has_area),
                Some(it) if !it.interfaces.is_empty() && !it.interfaces.iter().any(|i| i == "Component") => None,
                _ => {
                    self.calls.inc();
                    self.a11y.bounds(el)
                }
            }
        };
        // In a window of a toolkit that cannot say where it is on screen (GTK4 answers 0,0 for everything), the
        // position inside the window is what pruning compares, and what is read is not offered as bounds: they
        // would send a click by position to the wrong place. `placed` is where the element is, for the walk only.
        let placed = if relative && depth > 1 {
            self.calls.inc();
            self.a11y.window_extents(el)
        } else {
            bounds
        };
        // the windows themselves are never skipped; below them, what is outside the visible area is. A modal dialog that a
        // toolkit lists below the window that owns it is a window of its own, wherever it is: beside its owner or on
        // another monitor it is still the thing the person has to answer (R2.2), so the owner's area does not judge it.
        let modal = is_modal_dialog(&role_name, &states, depth);
        if depth > 1 && !modal && clip.is_some_and(|c| off_screen(placed, c)) {
            if keep_header && header_node {
                forced = true;
                child_clip_override = true;
            } else {
                return Read::ScrolledOut { header: header_node };
            }
        }
        *budget = budget.saturating_sub(1);
        let role = ax_role(&role_name, has_state(&states, STATE_MULTI_LINE));
        // What hangs directly under an application is a top-level window, whatever the toolkit calls it: a Qt
        // `QWidget` with no `QMainWindow` around it is a `filler`, which would otherwise be a plain group.
        let role = if depth == 1 && role == "AXGroup" { "AXWindow" } else { role };
        let child_clip = if child_clip_override { None } else { clip.map(|c| clip_for_children(depth, role, placed, c)) };
        let child_relative = relative || (depth == 1 && self.positions_are_window_relative(el, bounds, cache));
        // only text fields need to know whether they implement `Text`: one call fewer for every other node
        let owned_ifaces;
        let ifaces: &[String] = match cached {
            Some(it) => &it.interfaces,
            None if matches!(role, "AXTextField" | "AXTextArea") => {
                self.calls.inc();
                owned_ifaces = self.a11y.interfaces(el);
                &owned_ifaces
            }
            None => &[],
        };
        let mut node = Node::new(id.clone(), role);
        node.modal = modal;
        node.bounds = if relative || child_relative { None } else { bounds };
        node.title = match cached {
            Some(it) => it.name.clone(),
            None => {
                self.calls.inc();
                self.a11y.name(el).unwrap_or_default()
            }
        };
        node.value = match role_name.as_str() {
            "check box" | "radio button" | "toggle button" | "check menu item" | "radio menu item" => {
                Some(has_state(&states, STATE_CHECKED).to_string())
            }
            _ => readable_text(&*self.a11y, el, &node.title, &role_name, role, ifaces, Some(&self.calls)),
        };
        if depth >= MAX_DEPTH {
            node.collapsed = match cache.and_then(|c| c.child_count_if_trusted(el)) {
                Some(n) => n,
                None => {
                    self.calls.inc();
                    self.a11y.children(el).unwrap_or_default().len() // at least this many: what is below was not read
                }
            };
        } else {
            let kids = match cache.and_then(|c| c.children_if_trusted(el)) {
                Some(k) => k,
                None => {
                    self.calls.inc();
                    self.a11y.children(el).unwrap_or_default()
                }
            };
            // R2.11: for a long list or table in the compact view, keep only the visible rows and header
            // (same rule as macOS `AXVisibleRows` / `AXHeader`), mapping each back to its real child index.
            let is_long_rows = clip.is_some() && is_rows_container(&role_name) && kids.len() > VISIBLE_ROW_THRESHOLD;
            let only = if is_long_rows {
                cache.and_then(|c| cached_visible_row_indexes(&kids, c, child_clip.flatten()))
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
                        let is_hdr = cache.and_then(|c| c.by_el.get(&kids[i])).is_some_and(|it| is_header(&it.role_name));
                        let cscope = Scope { clip: if is_hdr { None } else { child_clip }, relative: child_relative, keep_header: is_hdr, web };
                        match self.build_node(&kids[i], child_id(&id, i), depth + 1, budget, cscope, cache) {
                            Read::Node { node: child, .. } => node.children.push(child),
                            Read::ScrolledOut { .. } => node.collapsed += 1,
                            Read::NotShowing { .. } => node.collapsed += 1,
                        }
                    }
                }
                None => {
                    let before_collapsed = node.collapsed;
                    let mut kept_non_header = 0usize;
                    let mut hidden_rows = 0usize;
                    let mut forced_positions: Vec<usize> = Vec::new();
                    for (i, c) in kids.iter().enumerate() {
                        if *budget == 0 {
                            node.collapsed += kids.len() - i; // siblings cut by the node budget
                            break;
                        }
                        let cscope = Scope { clip: child_clip, relative: child_relative, keep_header: is_long_rows, web };
                        match self.build_node(c, child_id(&id, i), depth + 1, budget, cscope, cache) {
                            Read::Node { node: n, forced: child_forced } => {
                                if child_forced {
                                    forced_positions.push(node.children.len());
                                } else if is_long_rows {
                                    kept_non_header += 1;
                                }
                                node.children.push(n);
                            }
                            Read::ScrolledOut { .. } => {
                                node.collapsed += 1;
                                hidden_rows += 1;
                            }
                            // A row of a list, table or tree that is not showing has been scrolled out of view (GTK3 and Qt
                            // switch the state off for it instead of leaving it showing at a position outside the viewport),
                            // so in the compact view it is counted like one at such a position. Elsewhere not showing means
                            // closed or hidden, and is left out silently as before.
                            Read::NotShowing { row } if clip.is_some() && (row || is_rows_container(&role_name)) => {
                                node.collapsed += 1;
                                if row { hidden_rows += 1; }
                            }
                            Read::NotShowing { .. } => {}
                        }
                    }
                    // Same rule as macOS `visible_children`: when no non-header row is visible, don't keep a lone forced header.
                    if is_long_rows && kept_non_header == 0 && !forced_positions.is_empty() {
                        for idx in forced_positions.into_iter().rev() {
                            node.children.remove(idx);
                            node.collapsed += 1;
                        }
                    }
                    // Attach the visible-rows note on long row containers AND on row-group wrappers (e.g. Electron `<tbody>` panel)
                    // that skipped scrolled-out rows so the note sits right beside `(+N hidden)`.
                    let is_long_row_group = clip.is_some() && kids.len() > VISIBLE_ROW_THRESHOLD && hidden_rows > 0;
                    if (is_long_rows && node.collapsed > before_collapsed) || is_long_row_group {
                        node.note = Some(deskhand_core::VISIBLE_ROWS_NOTE.into());
                    }
                }
            }
        }
        Read::Node { node, forced }
    }
}

/// Indexed view of `Cache.GetItems` for one application. A parent whose cached children match
/// its `child_count` with contiguous `0..n` indices is served from memory; any mismatch falls
/// back to `A11y::children` for that parent.
struct TreeCache {
    by_el: std::collections::HashMap<El, CachedItem>,
    by_parent: std::collections::HashMap<El, Vec<El>>,
    inconsistent: std::collections::HashSet<El>,
}

impl TreeCache {
    fn new(items: Vec<CachedItem>) -> Self {
        use std::collections::{HashMap, HashSet};
        let mut by_el = HashMap::with_capacity(items.len());
        let mut grouped: HashMap<El, Vec<(i32, El)>> = HashMap::new();
        for it in items {
            grouped.entry(it.parent.clone()).or_default().push((it.index_in_parent, it.el.clone()));
            by_el.insert(it.el.clone(), it);
        }
        let mut by_parent = HashMap::new();
        let mut inconsistent = HashSet::new();
        for (parent, mut kids) in grouped {
            let expected = by_el.get(&parent).map(|p| p.child_count);
            if let Some(count) = expected.filter(|&c| c >= 0 && kids.len() == c as usize) {
                kids.sort_by_key(|(idx, _)| *idx);
                if kids.iter().enumerate().all(|(i, (idx, _))| *idx == i as i32) {
                    let _ = count;
                    by_parent.insert(parent, kids.into_iter().map(|(_, el)| el).collect());
                    continue;
                }
            }
            inconsistent.insert(parent);
        }
        Self { by_el, by_parent, inconsistent }
    }

    fn child_count_if_trusted(&self, el: &El) -> Option<usize> {
        let it = self.by_el.get(el)?;
        if it.child_count < 0 || self.inconsistent.contains(el) {
            return None;
        }
        if it.child_count == 0 {
            return Some(0);
        }
        self.by_parent.get(el).map(Vec::len)
    }

    fn children_if_trusted(&self, el: &El) -> Option<Vec<El>> {
        let it = self.by_el.get(el)?;
        if it.child_count < 0 || self.inconsistent.contains(el) {
            return None;
        }
        if it.child_count == 0 {
            return Some(Vec::new());
        }
        self.by_parent.get(el).cloned()
    }
}

/// What a subtree is read under. `clip`: `None` reads everything; `Some(area)` skips what lies outside `area` (itself
/// `None` until a window sets it). `relative`: positions below are read in window coordinates (see
/// `positions_are_window_relative`). `keep_header`: direct child of a long list/table where a header is kept even if scrolled out.
#[derive(Clone, Copy)]
struct Scope<'a> {
    clip: Option<Option<Bounds>>,
    relative: bool,
    keep_header: bool,
    /// Set when the read meets a web page's document (`document web`) anywhere in the app (R2.2: see `read`).
    web: &'a std::cell::Cell<bool>,
}

/// Take the modal mark off every node of the tree.
fn clear_modal(n: &mut Node) {
    n.modal = false;
    n.children.iter_mut().for_each(clear_modal);
}

/// What reading one element came to.
enum Read {
    Node { node: Node, forced: bool },
    /// Not on screen at all (closed menus, hidden panes): out of the agent's view, not counted.
    NotShowing {
        /// It is a row or a cell: not showing means scrolled out of view, whatever holds it (Chromium puts a row group between
        /// a table and its rows).
        row: bool,
    },
    /// Showing, but outside the window or scrolled out of its scroll area, in the compact view: counted.
    ScrolledOut {
        #[allow(dead_code)]
        header: bool,
    },
}

/// Whether the tree would show this element. Anything not on screen is out of the agent's view;
/// some toolkits report no state at all, and then we cannot tell and keep it. One rule for the tree
/// and for events, so an event can never say more than a read would.
/// Roles whose children are rows or cells that a toolkit shows only while they are in view.
fn is_rows_container(role_name: &str) -> bool {
    matches!(role_name, "list" | "list box" | "table" | "tree table" | "tree")
}

/// Roles that are one row or cell of something long.
fn is_row(role_name: &str) -> bool {
    matches!(role_name, "list item" | "table row" | "table cell" | "tree item")
}

/// Roles that label columns of a list or table (kept even when scrolled out, matching macOS `AXHeader`).
/// Row headers are intentionally excluded because toolkits like Qt 6 emit one per row (200+ off-screen headers).
fn is_header(role_name: &str) -> bool {
    matches!(role_name, "header" | "column header" | "table column header")
}

/// Same rule as macOS `visible_children` (R2.11): keep only the visible rows and header(s), by their real
/// child index, and report how many were left out. Returns `None` when nothing is visible, all non-header
/// items are visible, or nothing would be skipped.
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

/// Use the bulk `Cache.GetItems` snapshot to pick the visible rows and header(s) of a long list/table
/// with zero extra bus calls. Returns `None` if any child is missing from the cache so the caller falls
/// back cleanly.
fn cached_visible_row_indexes(kids: &[El], cache: &TreeCache, clip: Option<Bounds>) -> Option<(Vec<usize>, usize)> {
    let mut visible_rows = Vec::new();
    let mut headers = Vec::new();
    for (i, k) in kids.iter().enumerate() {
        let it = cache.by_el.get(k)?;
        if is_header(&it.role_name) {
            headers.push(i);
        } else if visible(&it.role_name, &it.states) && !off_screen(it.bounds.filter(Bounds::has_area), clip) {
            visible_rows.push(i);
        }
    }
    visible_children(kids.len(), &visible_rows, &headers)
}

/// Text that is nothing but mask characters. GTK4 and Qt do not give a password field its own role in every path
/// (GTK4 says plain `text`; Qt's cache can say so too), but what their `Text` interface returns for one is the
/// bullets on screen, never the secret; a field that reads like that is treated as the password it is.
fn is_masked(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| matches!(c, '\u{2022}' | '\u{25cf}' | '\u{2219}' | '\u{00b7}' | '\u{2217}' | '*'))
}

/// A text field whose label names a secret (a password, passcode, PIN, one-time code: `deskhand_core::name_looks_secret`)
/// holds one whatever its role and its text say: no value, no writes, no text in its events. GTK 4.18 (Debian trixie, the
/// `linux-atspi-toolkits` job) gives a `Gtk.Entry` with its visibility off the role `text`, and its `Text` interface returns
/// the secret itself, not bullets (GTK 4.14 and 4.22 return bullets), so the label is the only sign left. A hidden entry
/// with no such label (unlabelled, or in a language the list does not have) is not caught on such a GTK. A field with no
/// name at all is not treated as secret: that would blank every unlabelled entry of every app.
fn labelled_secret(name: &str) -> bool { deskhand_core::name_looks_secret(name) }

fn visible(role_name: &str, states: &[u32]) -> bool {
    states.is_empty() || role_name == "application" || has_state(states, STATE_SHOWING)
}

/// The text of an element the tree would show the text of: a text field or area that implements
/// `Text`, and never a password. One rule for the tree and for events.
fn readable_text<B: A11y>(a11y: &B, el: &El, name: &str, role_name: &str, role: &str, ifaces: &[String], calls: Option<&deskhand_core::CallCounter>) -> Option<String> {
    let texty = matches!(role, "AXTextField" | "AXTextArea") && ifaces.iter().any(|i| i == "Text");
    if !texty || role_name == "password text" || labelled_secret(name) {
        return None;
    }
    if let Some(c) = calls { c.inc(); }
    a11y.text(el).filter(|t| role != "AXTextField" || !is_masked(t))
}

/// Find `target` below `root` and name it the way `tree` would, so an event's id matches the id an
/// agent saw in the last read. Bounded like `build`; `None` when it is out of reach.
fn id_of<B: A11y>(a11y: &B, root: &El, target: &El) -> Option<String> {
    fn go<B: A11y>(a: &B, el: &El, target: &El, id: String, depth: usize, budget: &mut usize) -> Option<String> {
        if el == target {
            return Some(id);
        }
        if depth >= MAX_DEPTH {
            return None;
        }
        for (i, c) in a.children(el).unwrap_or_default().iter().enumerate() {
            if *budget == 0 {
                return None;
            }
            *budget -= 1;
            if let Some(found) = go(a, c, target, child_id(&id, i), depth + 1, budget) {
                return Some(found);
            }
        }
        None
    }
    let mut budget = MAX_NODES;
    go(a11y, root, target, String::new(), 0, &mut budget)
}

/// Where each element that raised an event was last found in the tree (R5.5, F24), so the next event from it is named by checking that
/// one path instead of searching the whole tree from the application again. A burst of events (one per key typed) comes from a handful
/// of elements, and the search is up to `MAX_NODES` `children` calls per event.
///
/// A remembered path is *checked* before it is used: walk it down from the root and see that it ends at the element. That is exact, with
/// no clock and no guess about whether the tree changed: a path that no longer leads to the element is a miss, and the full search runs
/// as it always did. An element is on exactly one path, so a path that checks out is the id a fresh search would give.
pub(crate) struct IdCache {
    paths: std::collections::HashMap<El, String>,
    counters: Arc<deskhand_core::CacheCounters>,
}

/// The most elements remembered; past it the table starts over (an event burst names a handful).
const ID_CACHE_MAX: usize = 256;

impl IdCache {
    pub(crate) fn new(counters: Arc<deskhand_core::CacheCounters>) -> Self { Self { paths: Default::default(), counters } }

    /// The id of `target` below `root`: from a checked remembered path, else by the full search (remembered when it finds one).
    fn id_of<B: A11y>(&mut self, a11y: &B, root: &El, target: &El) -> Option<String> {
        if let Some(id) = self.paths.get(target) {
            if path_leads_to(a11y, root, id, target) {
                self.counters.hit();
                return Some(id.clone());
            }
        }
        self.counters.miss();
        let id = id_of(a11y, root, target);
        match &id {
            Some(found) if !found.is_empty() => {
                if self.paths.len() >= ID_CACHE_MAX { self.paths.clear(); }
                self.paths.insert(target.clone(), found.clone());
            }
            _ => { self.paths.remove(target); }
        }
        id
    }
}

/// Whether walking `id` down from `root` ends at `target`: `depth` `children` calls, not a search.
fn path_leads_to<B: A11y>(a11y: &B, root: &El, id: &str, target: &El) -> bool {
    let Some(path) = parse_path(id) else { return false };
    if path.len() > MAX_DEPTH { return false; }
    let mut cur = root.clone();
    for i in path {
        match a11y.children(&cur).ok().and_then(|kids| kids.into_iter().nth(i)) {
            Some(next) => cur = next,
            None => return false,
        }
    }
    cur == *target
}

/// Turn one raw AT-SPI event into ours, or `None` for the many kinds we do not report. Reads the
/// source element *now*, so a value is whatever the field holds when we got around to asking.
fn translate<B: A11y>(a11y: &B, root: &El, app: &str, raw: &RawEvent, ids: &mut IdCache) -> Option<Event> {
    let kind = match raw.kind.as_str() {
        "window:create" => EventKind::WindowCreated,
        "object:state-changed:focused" if raw.detail1 == 1 => EventKind::FocusChanged,
        "object:text-changed:insert" | "object:text-changed:delete" => EventKind::ValueChanged,
        "object:property-change:accessible-name" => EventKind::TitleChanged,
        // the element is gone, so there is nothing left to name or find
        "window:destroy" => return Some(Event::new(app, EventKind::ElementDestroyed)),
        "object:state-changed:defunct" if raw.detail1 == 1 => return Some(Event::new(app, EventKind::ElementDestroyed)),
        _ => return None,
    };
    let states = a11y.states(&raw.source);
    let role_name = a11y.role_name(&raw.source).unwrap_or_default();
    if kind != EventKind::WindowCreated && !visible(&role_name, &states) {
        return None; // a read would not show it, so neither does an event
    }
    let role = ax_role(&role_name, has_state(&states, STATE_MULTI_LINE));
    let mut e = Event::new(app, kind).with_role(role);
    if let Some(id) = ids.id_of(a11y, root, &raw.source) {
        e = e.with_id(id);
    }
    let name = a11y.name(&raw.source).unwrap_or_default();
    if !name.is_empty() {
        e = e.with_title(name.clone());
    }
    // a password field is an `AXTextField` here, like any entry, and often not labelled "password": say so (R7.9)
    let mut secure = role_name == "password text";
    if kind == EventKind::ValueChanged {
        let ifaces = a11y.interfaces(&raw.source);
        if let Some(text) = readable_text(a11y, &raw.source, &name, &role_name, role, &ifaces, None) {
            e = e.with_value(snippet(&text, 200));
        } else if !secure && role == "AXTextField" && ifaces.iter().any(|i| i == "Text") {
            // an entry that shows only bullets is a password field whatever its role name says
            secure = a11y.text(&raw.source).is_some_and(|t| is_masked(&t));
        }
    }
    Some(e.with_secure(secure))
}

impl<B: A11y + 'static> AtspiPlatform<B> {
    /// What the focus watch can do in this session, for `doctor` (R5.2, R5.4). Informational: a Wayland session or a
    /// missing window manager is a setup fact, not a failure of deskhand.
    fn focus_watch_check(&self) -> Check {
        match self.a11y.session() {
            Session::X11 => {
                const LOOKS: u32 = 50;
                let t = std::time::Instant::now();
                let readable = (0..LOOKS).filter(|_| self.a11y.active_window().is_some()).count();
                let per_look = t.elapsed().as_micros() as u64 / LOOKS as u64;
                if readable == 0 {
                    return Check::new("focus watch", true, "X11, but the active window cannot be read (no window manager that publishes _NET_ACTIVE_WINDOW, or no connection to the display): steals are not seen while an action runs and the front is never handed back")
                        .with_fix("run a window manager (any EWMH one: openbox, mutter, kwin, xfwm4) and run deskhand with DISPLAY set to the session's display");
                }
                let idle = if self.a11y.focus_idle().is_some() { "the person's idle time is read from the X server (MIT-SCREEN-SAVER)" } else { "the person's idle time cannot be read, so a steal is reported but the front is never handed back" };
                Check::new("focus watch", true, format!(
                    "X11: _NET_ACTIVE_WINDOW is read every 15 ms while an action runs and for 1.5 s after (one read {per_look} us); {idle}; the front is handed back by asking the window manager as an application, which it may refuse (focus-stealing prevention), in which case the result says `could not hand the front back` and nothing else is tried; never while you are using the keyboard or mouse"))
            }
            Session::Wayland => Check::new("focus watch", true, "Wayland: not available, on purpose. A Wayland client cannot ask which window is in front and cannot take the front (the compositor decides), so there is no focus watch and no hand-back; only the comparison of the active window before and after an action remains, where the toolkit reports it"),
            Session::Unknown => Check::new("focus watch", true, "no X11 or Wayland session found in the environment (DISPLAY, WAYLAND_DISPLAY, XDG_SESSION_TYPE): no focus watch and no hand-back"),
        }
    }
}

/// What the hub may use without its lock (R5.5, F5): the same calls `AtspiPlatform` makes under it, made from the calling thread.
/// AT-SPI is D-Bus, which any thread may call, and each call has its own timeout, so a hung app holds up only the thread that asked.
///
/// What every app shares is not made concurrent: XTEST goes to whichever window is in front, so a key, typed text, a raise, an
/// activation or a launch uses the front, and the hub takes those one at a time across all apps (`uses_front`). A press, an append
/// or a read of one app's elements is its own. There is no quit, pointer, value write or typed secret on Linux (`unsupported`), so
/// those stay out of the way: refused at once under the lock.
struct AtspiLive<B: A11y + 'static>(AtspiPlatform<B>);

impl<B: A11y + 'static> deskhand_core::LiveSource for AtspiLive<B> {
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> { Platform::tree_view(&self.0, app, menus) }
    fn can_act(&self, _app: &str) -> bool { true }
    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { Platform::act(&self.0, app, action) }
    fn unavailable_detail(&self, app: &str) -> Option<String> { Platform::unavailable_detail(&self.0, app) }
    fn foreground(&self, app: &str, action: &Action) -> Foreground { Platform::foreground(&self.0, app, action) }
    fn uses_front(&self, _app: &str, action: &Action) -> bool { uses_front(action) }
    fn can_capability(&self, req: &deskhand_core::Capability) -> bool { matches!(req, deskhand_core::Capability::Windows { .. }) }
    fn capability(&self, req: &deskhand_core::Capability) -> Result<deskhand_core::CapResult, ErrorCode> { Platform::capability(&self.0, req) }
    /// Listing the apps asks every application on the bus for its name (3 s each for a hung one): D-Bus calls, safe from any thread.
    fn can_list_apps(&self) -> bool { true }
    fn apps(&self) -> Result<Vec<String>, ErrorCode> { Platform::apps(&self.0) }
    fn app_infos(&self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> { Platform::app_infos(&self.0) }
    /// Starting a watch finds the app's root (a bus call) and opens the watch's own connection.
    fn can_subscribe(&self, _app: &str) -> bool { true }
    fn subscribe(&self, app: &str, sink: deskhand_core::EventSink) -> Result<deskhand_core::Subscription, ErrorCode> { Platform::subscribe(&self.0, app, sink) }
}

/// Whether an action goes to whichever window is in front or changes what is: see `AtspiLive`.
fn uses_front(action: &Action) -> bool {
    match action {
        Action::Key(_) | Action::TypeText(_) | Action::TypeSecret { .. } | Action::Pointer(_) | Action::Launch { .. } | Action::Activate | Action::Window { .. } | Action::Quit => true,
        // giving an element the keyboard focus can bring its window forward
        Action::Perform(_, deskhand_core::Verb::Focus) => true,
        Action::Click(_) | Action::AppendText(..) | Action::SetValue(..) | Action::Perform(..) | Action::Menu { .. } | Action::Undo => false,
    }
}

impl<B: A11y + 'static> Platform for AtspiPlatform<B> {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.read(app, false) }

    fn pixel_provider(&self) -> Option<Box<dyn deskhand_core::PixelProvider>> { self.ocr_provider() }

    /// The compact view also leaves out what is scrolled out of view (counted in `collapsed`); with
    /// `menus` everything that is showing is read.
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        let t = self.read(app, !menus)?;
        Ok(if menus { t } else { t.compact() })
    }

    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        match action {
            Action::Click(ElementId(id)) => {
                let el = self.resolve(app, id)?;
                if !self.a11y.interfaces(&el).iter().any(|i| i == "Action") {
                    return Err(ErrorCode::Unsupported);
                }
                if self.a11y.do_action(&el, 0)? {
                    // like AXPress: the toolkit accepted it; there is no generic read-back of its effect
                    Ok(Outcome::new(format!("pressed {id}; effect not read back"), false))
                } else {
                    Err(ErrorCode::Unsupported)
                }
            }
            // AT-SPI's EditableText has no verified replace here (it would be delete-then-insert, which can
            // leave half a value behind): say so instead of approximating.
            Action::Perform(ElementId(id), verb) => self.perform(app, id, verb),
            Action::TypeText(text) => self.type_text(app, text),
            Action::Key(spec) => self.press_key(app, spec),
            Action::Launch { activate } => self.launch(app, *activate),
            Action::Activate => self.activate(app),
            Action::Window { id, title, op } => self.manage_window(app, id, title.as_deref(), op), // R3.6, `window.rs`
            Action::SetValue(..) | Action::Menu { .. } | Action::Undo | Action::Pointer(_) | Action::TypeSecret { .. } | Action::Quit => Err(ErrorCode::Unsupported), // TypeSecret: r4.5, macOS only; Quit: macOS only for now
            Action::AppendText(ElementId(id), text) => {
                let el = self.resolve(app, id)?;
                let ifaces = self.a11y.interfaces(&el);
                let states = self.a11y.states(&el);
                let editable = ifaces.iter().any(|i| i == "EditableText") && ifaces.iter().any(|i| i == "Text") && has_state(&states, STATE_EDITABLE);
                if !editable || self.a11y.role_name(&el).as_deref() == Some("password text") || labelled_secret(&self.a11y.name(&el).unwrap_or_default()) {
                    return Err(ErrorCode::Unsupported); // passwords are for the human, not the model
                }
                let before = self.a11y.text(&el).unwrap_or_default();
                if !has_state(&states, STATE_MULTI_LINE) && is_masked(&before) {
                    return Err(ErrorCode::Unsupported); // a field that shows only bullets is a password with no role to say so
                }
                let at = self.a11y.char_count(&el).unwrap_or_else(|| before.chars().count() as i32);
                if !self.a11y.insert_text(&el, at, text)? {
                    return Err(ErrorCode::Unsupported);
                }
                let after = self.a11y.text(&el).unwrap_or_default();
                if after == format!("{before}{text}") {
                    Ok(Outcome::new(format!("appended to {id}; verified"), true).with_diff(snippet(&before, 200), snippet(&after, 200)))
                } else {
                    Err(ErrorCode::VerifyFailed)
                }
            }
        }
    }

    /// Every key chord needs its app in front, as on Windows: the focused window gets what XTEST sends.
    /// On Wayland (or with no display session) keys are unsupported anyway, so no foreground is needed.
    fn foreground(&self, app: &str, action: &Action) -> Foreground {
        if self.a11y.session() != Session::X11 { return Foreground::NotNeeded; }
        // a raise puts the window above other apps' windows, which changes what the person sees: the same rule
        if let Some(f) = self.window_foreground(app, action) { return f; }
        match action {
            Action::Key(spec) if deskhand_core::parse_chord(spec).is_some_and(|c| !deskhand_core::is_system_chord(&c)) => {
                // `Name#pid` is in front only if the application with the active window is that process
                let (name, pid) = deskhand_core::split_instance(app);
                match self.frontmost() {
                    Some(f) if f == name => match pid {
                        None => Foreground::InFront,
                        Some(want) => match active_app_el(&*self.a11y).and_then(|el| self.a11y.app_pid(&el)) {
                            Some(have) if have == want => Foreground::InFront,
                            Some(_) => Foreground::NotInFront,
                            None => Foreground::Unknown,
                        },
                    },
                    Some(_) => Foreground::NotInFront,
                    None => Foreground::Unknown,
                }
            }
            _ => Foreground::NotNeeded,
        }
    }

    fn capability(&self, req: &deskhand_core::Capability) -> Result<deskhand_core::CapResult, ErrorCode> {
        match req {
            deskhand_core::Capability::Windows { app } => self.list_windows(app).map(|windows| deskhand_core::CapResult::Windows { windows }),
            deskhand_core::Capability::Screenshot { app, max_side } => self.screenshot(app, *max_side).map(deskhand_core::CapResult::Image),
            _ => Err(ErrorCode::Unsupported),
        }
    }

    fn unsupported_detail(&self, action: &Action) -> Option<String> {
        session_refusal_detail(self.a11y.session(), action)
    }

    /// Every name a person sees for an app, so a deny written for any of them stops it: for a desktop entry its
    /// id with and without `.desktop` and the reverse-DNS prefix and its `Name=`; and for an app that is running,
    /// the name of the process behind it (so an entry that started some other program is judged by what runs
    /// once it runs). What an entry's `Exec=` says is not used for this: it cannot be proved.
    fn aliases(&self, app: &str) -> Vec<String> {
        let full = app;
        // `Name#pid` goes by the names `Name` does (the instance is found through `full` below)
        let app = deskhand_core::split_instance(app).0;
        let mut v: Vec<String> = match self.entry(app) {
            Some((_, info)) => entry_names(app, &info),
            None => desktop_alias(app).into_iter().collect(),
        };
        // the spelling with the suffix is the same entry (`notes` and `notes.desktop`)
        if desktop_id(app).is_some() && desktop_alias(app).is_none() { v.push(format!("{app}.desktop")); }
        let stem = desktop_alias(app).unwrap_or_else(|| app.to_string());
        // the process behind the application: that of the instance asked for, or of the name's only one
        let looked = if full != app { full.to_string() } else { stem };
        if let Some(p) = self.app_root(&looked).ok().and_then(|root| self.a11y.process_name(&root)) {
            if p != app && !v.contains(&p) { v.push(p); }
        }
        v
    }

    /// The identity an allow-list compares an app with: the desktop id it was asked for, in its other spelling
    /// (`gedit` and `gedit.desktop`). Never `Name=` (an entry names itself) and never what it runs.
    fn own_name(&self, app: &str) -> Option<String> {
        let app = deskhand_core::split_instance(app).0;
        desktop_id(app)?;
        Some(desktop_alias(app).unwrap_or_else(|| format!("{app}.desktop")))
    }

    /// A desktop entry runs whatever its command says, so a launch cannot be checked against a deny list.
    fn launch_needs_allow(&self) -> bool { true }

    fn apps(&self) -> Result<Vec<String>, ErrorCode> {
        let mut names: Vec<String> = self.a11y.applications()?.iter().filter_map(|el| self.a11y.name(el)).filter(|n| !n.is_empty()).collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// The apps with a pid each (one entry per application, so a program running twice is two entries) and whether each is the
    /// one with the active window. Nothing is said about the front when no window is active (no window manager, or nothing
    /// focused): that is not the same as "not in front".
    fn app_infos(&self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> {
        let apps = self.a11y.applications()?;
        let active: Vec<bool> = apps.iter().map(|app| self.a11y.children(app).unwrap_or_default().iter().any(|w| has_state(&self.a11y.states(w), STATE_ACTIVE))).collect();
        let tell = active.iter().any(|a| *a);
        let procs = apps.iter().zip(&active).filter_map(|(el, active)| {
            let name = self.a11y.name(el).filter(|n| !n.is_empty())?;
            Some(deskhand_core::Proc { name, pid: self.a11y.app_pid(el), frontmost: tell.then_some(*active) })
        }).collect();
        Ok(deskhand_core::from_processes(procs))
    }

    fn user_idle_secs(&self) -> Option<f64> { self.a11y.idle_secs() }

    /// The app that owns the window the toolkit calls active. Needs a window manager (or compositor)
    /// that gives windows focus; without one no window is active and this is `None`.
    fn frontmost(&self) -> Option<String> {
        let app = active_app(&*self.a11y)?;
        if self.focus_supported() { self.front.note_front(&app); } // which X window that is, for a later hand-back
        Some(app)
    }

    // ---- R5.2: the focus watch (X11 only). The rules are `deskhand_core::FocusWatch`'s; the thread is `FocusMonitor`'s.
    fn focus_begin(&self, app: &str, seq: u64, before: Option<&str>) {
        if !self.focus_supported() { return; }
        self.front.note_before(before);
        self.monitor().begin(app, seq, before);
    }
    fn focus_end(&self) { if let Some(m) = self.focus.get() { m.end(); } }
    /// Each action has a window of its own (actions on different apps overlap, F5): one that returns closes its own and not another's.
    fn focus_end_for(&self, seq: u64) { if let Some(m) = self.focus.get() { m.end_seq(seq); } }
    fn focus_events(&self) -> Vec<deskhand_core::FocusEvent> { self.focus.get().map(|m| m.take_events()).unwrap_or_default() }
    fn set_focus_restore(&self, on: bool) { if self.focus_supported() { self.monitor().set_restore(on); } }
    /// The same hand-back the focus watch does on X11; elsewhere the backend's own activate (which a Wayland session refuses).
    fn hand_front_back(&self, identity: &str) -> bool {
        if self.focus_supported() { return self.front.hand_back(identity); }
        let name = identity.split_once(" [").map_or(identity, |(n, _)| n);
        self.act(name, &Action::Activate).is_ok()
    }

    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        let root = self.app_root(app)?;
        let (a11y, name, r) = (Arc::clone(&self.a11y), app.to_string(), root.clone());
        let ids = std::sync::Mutex::new(IdCache::new(Arc::clone(&self.cache_counters)));
        let cancel = self.a11y.watch(
            &root,
            Box::new(move |raw| {
                if let Some(e) = translate(&*a11y, &r, &name, &raw, &mut ids.lock().unwrap_or_else(|p| p.into_inner())) {
                    sink(e);
                }
            }),
        )?;
        Ok(Subscription::new(cancel))
    }

    fn cache_stats(&self) -> deskhand_core::CacheStats { self.cache_counters.stats() }
    fn platform_calls(&self) -> Option<u64> { Some(self.calls.count()) }

    // ---- R5.5 and F5: the calls the hub makes without its lock, when the transport can be used from several threads
    fn live_source(&self) -> Option<Arc<dyn deskhand_core::LiveSource>> {
        self.a11y.concurrent().then(|| Arc::new(AtspiLive(self.handle())) as Arc<dyn deskhand_core::LiveSource>)
    }

    fn diagnostics(&self) -> Vec<Check> {
        let mut d = self.a11y.diagnostics();
        d.push(match self.frontmost() {
            // informational either way: a missing window manager is a setup fact, not a failure
            Some(app) => Check::new("focus detection", true, format!("active window belongs to {app}")),
            None => Check::new(
                "focus detection",
                true,
                "no window is active (a window manager is needed): focus_steals reads 0 (blind) until one is",
            ),
        });
        d.push(self.focus_watch_check());
        d
    }

    fn unavailable_detail(&self, app: &str) -> Option<String> { self.a11y.unavailable_detail(app).or_else(|| deskhand_core::take_ambiguous(app)) }

    fn empty_tree_cause(&self, app: &str) -> Option<deskhand_core::EmptyTreeCause> {
        if let Some(c) = self.a11y.empty_tree_cause(app) {
            return Some(c);
        }
        if deskhand_core::looks_like_chromium_app(app) {
            return Some(deskhand_core::EmptyTreeCause::ElectronOptIn);
        }
        if let Ok(root) = self.app_root(app) {
            let kids = self.a11y.children(&root).unwrap_or_default();
            let wins: Vec<_> = kids.into_iter().filter(|k| {
                matches!(self.a11y.role_name(k).as_deref(), Some("frame" | "window" | "dialog" | "alert"))
            }).collect();
            if !wins.is_empty() && wins.iter().all(|w| !has_state(&self.a11y.states(w), STATE_SHOWING)) {
                return Some(deskhand_core::EmptyTreeCause::WindowMinimized);
            }
        }
        None
    }
}

/// An in-memory accessibility tree for tests: this crate's own, and the conformance suite's (feature `testing`).
#[cfg(any(test, feature = "testing"))]
pub mod mock {
    use super::*;
    use crate::roles::{STATE_ACTIVE, STATE_FOCUSED};
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    pub struct Item {
        pub name: String,
        pub role: String,
        pub states: Vec<u32>,
        pub ifaces: Vec<String>,
        pub text: Option<String>,
        pub children: Vec<usize>,
        /// What `GetExtents` answers (screen coordinates); `None` for an element with no `Component`.
        pub extents: Option<Bounds>,
        /// What `GetExtents` answers in window coordinates; `None`: the toolkit has no such thing.
        pub window_extents: Option<Bounds>,
        /// `ScrollTo` works: it moves the extents to the top of the window.
        pub scrolls: bool,
        /// `GrabFocus` works: it gives this element the FOCUSED state and takes it from every other.
        pub focusable: bool,
        /// Names of the `Action` interface's actions.
        pub actions: Vec<String>,
        /// The `Value` interface.
        pub value: Option<ValueRange>,
        /// `Text.CaretOffset`, in characters.
        pub caret: i32,
        /// The first selection, `(start, end)` in characters.
        pub selection: Option<(i32, i32)>,
        /// The process id behind an application's bus connection.
        pub pid: Option<u32>,
        /// The X window this item stands for: its ACTIVE state then follows the window manager (`Mock::x`), as a toolkit's does.
        pub x_window: Option<u32>,
    }

    /// A text the canned recogniser finds: `(text, confidence, x, y, w, h)`.
    pub type ScreenText = (String, f32, i32, i32, i32, i32);

    pub struct Mock {
        pub items: Mutex<Vec<Item>>,
        pub apps: Vec<usize>,
        /// Make `insert_text` pretend to work but change nothing.
        pub swallow_inserts: bool,
        pub actions: Mutex<HashMap<usize, u32>>,
        /// Sinks handed to `watch`, so a test can fire raw events. `None` once cancelled.
        pub watchers: Arc<Mutex<Vec<Option<RawSink>>>>,
        /// Make `watch` fail, like a bus that refuses the subscription.
        pub refuse_watch: bool,
        /// How many times `bounds` was asked, so a test can pin the cost of geometry.
        pub extents_calls: std::sync::atomic::AtomicUsize,
        /// Total D-Bus-equivalent calls made to this mock (`applications`, `cache_items`, `name`,
        /// `role_name`, `states`, `interfaces`, `children`, `text`, `char_count`, `bounds`).
        pub bus_calls: std::sync::atomic::AtomicUsize,
        /// How many times an element's children were listed (`children`): what searching the tree for an event's element costs.
        pub child_lists: std::sync::atomic::AtomicUsize,
        /// Make `cache_items` fail (as for an app with no `org.a11y.atspi.Cache` interface).
        pub fail_cache: bool,
        /// Truncate `cache_items` to at most this many entries (simulates a partial/mid-way failure).
        pub partial_cache_limit: Option<usize>,
        /// Report every cached item after this many as belonging to another bus name (a lying cache).
        pub foreign_cache_after: Option<usize>,
        pub session: Session,
        /// The program each process id runs.
        pub processes: Vec<(u32, String)>,
        /// Installed desktop entries by id.
        pub infos: Vec<(String, EntryInfo)>,
        /// `Text.CaretOffset` cannot be read.
        pub blind_caret: bool,
        pub swallow_focus: bool,
        pub swallow_value: bool,
        pub swallow_select: bool,
        /// How long the person has been idle: the next answers in order, then `idle`.
        pub idle_script: Mutex<std::collections::VecDeque<Option<f64>>>,
        pub idle: Mutex<Option<f64>>,
        /// Every chord sent, as the `xdotool key` spec.
        pub chords: Mutex<Vec<String>>,
        /// `send_chord` has no tool to run (`xdotool` is not installed).
        pub no_xdotool: bool,
        /// Desktop entries that can be launched: (id, index of the application that then appears).
        pub entries: Vec<(String, usize)>,
        pub launched: Mutex<Vec<String>>,
        /// Applications that have appeared because of a launch.
        pub started: Mutex<Vec<usize>>,
        /// `activate_pid` does nothing, like a window manager that will not.
        pub refuse_activate: bool,
        pub activated: Mutex<Vec<u32>>,
        pub slept: Mutex<Duration>,
        /// A callback run on every `idle_secs` call, for a test that changes the world during a wait.
        #[allow(clippy::type_complexity)]
        pub on_idle: Mutex<Option<Box<dyn FnMut(&Mock) + Send>>>,
        /// The X server and window manager, for the focus watch (R5.2).
        pub x: XDesk,
        /// `ocr_recognizer` says the `tesseract` program is installed; when false it is `unavailable` with the install hint.
        pub tesseract_installed: bool,
        /// What the canned recogniser finds in a window picture: `(text, confidence, x, y, w, h)`, the box in the picture's
        /// pixels (which `x_capture` makes one to a point, so they are also points from the window's corner).
        pub screen: Arc<Mutex<Vec<ScreenText>>>,
        /// Every window and area `x_capture` was asked for.
        pub captured: Mutex<Vec<(u32, Bounds)>>,
        /// When set, `x_capture` is refused (`Unsupported`) with this reason, as the real one is under a compositing manager.
        pub capture_refusal: Mutex<Option<String>>,
    }

    /// The X11 side of the mock: which window is active, what the accessibility tree calls each window's app, the idle
    /// counter, and every `_NET_ACTIVE_WINDOW` request. Windows 0x10, 0x20 and 0x30 are Gedit, Calc and Mail.
    pub struct XDesk {
        active: Mutex<u32>,
        names: Mutex<HashMap<u32, String>>,
        closed: Mutex<Vec<u32>>,
        idle: Mutex<Option<Duration>>,
        last_name: Mutex<Option<String>>,
        lookups: std::sync::atomic::AtomicUsize,
        /// Every window `request_active_window` was asked for.
        pub requests: Mutex<Vec<u32>>,
        /// The window manager accepts a request and does nothing (focus-stealing prevention).
        pub ignore_requests: std::sync::atomic::AtomicBool,
        /// `_NET_ACTIVE_WINDOW` cannot be read (no window manager that publishes it).
        pub unreadable: std::sync::atomic::AtomicBool,
        /// The accessibility tree still names the app that was active before (it lags the window manager).
        pub stale_names: std::sync::atomic::AtomicBool,
        /// The managed windows (`_NET_CLIENT_LIST`), for window management (R3.6): put some here with `add_window`.
        pub wins: Mutex<Vec<MockXWindow>>,
        /// `_NET_CLIENT_LIST_STACKING`, bottom to top.
        pub stack: Mutex<Vec<u32>>,
        /// The window manager accepts a window request and does nothing (a window that keeps its size, will not close).
        pub ignore_window_writes: std::sync::atomic::AtomicBool,
        /// No window manager publishes `_NET_CLIENT_LIST`.
        pub no_client_list: std::sync::atomic::AtomicBool,
        /// Every `x_window_write`, in order, as (window, operation).
        pub window_writes: Mutex<Vec<(u32, deskhand_core::WindowOp)>>,
    }

    /// One window the mock window manager manages.
    #[derive(Debug, Clone)]
    pub struct MockXWindow {
        pub id: u32,
        pub pid: u32,
        pub title: String,
        pub bounds: Bounds,
        pub minimized: bool,
        pub fullscreen: bool,
    }

    impl Default for XDesk {
        fn default() -> Self {
            Self {
                active: Mutex::new(0),
                names: Mutex::new([(0x10, "Gedit"), (0x20, "Calc"), (0x30, "Mail")].into_iter().map(|(w, n)| (w, n.to_string())).collect()),
                closed: Default::default(),
                idle: Mutex::new(Some(Duration::from_secs(60))),
                last_name: Default::default(),
                lookups: Default::default(),
                requests: Default::default(),
                ignore_requests: Default::default(),
                unreadable: Default::default(),
                stale_names: Default::default(),
                wins: Default::default(),
                stack: Default::default(),
                ignore_window_writes: Default::default(),
                no_client_list: Default::default(),
                window_writes: Default::default(),
            }
        }
    }

    impl XDesk {
        pub fn set_active(&self, w: u32) { *self.active.lock().unwrap() = w; }
        /// A managed window of process `pid`, on top of the stack.
        pub fn add_window(&self, id: u32, pid: u32, title: &str, bounds: Bounds) {
            self.wins.lock().unwrap().push(MockXWindow { id, pid, title: title.into(), bounds, minimized: false, fullscreen: false });
            self.stack.lock().unwrap().push(id);
        }
        /// Say which app the accessibility tree has for a window.
        pub fn name_window(&self, w: u32, app: &str) { self.names.lock().unwrap().insert(w, app.to_string()); }
        pub fn active(&self) -> u32 { *self.active.lock().unwrap() }
        pub fn set_idle(&self, i: Option<Duration>) { *self.idle.lock().unwrap() = i; }
        pub fn close(&self, w: u32) { self.closed.lock().unwrap().push(w); }
        /// How many times the accessibility tree was asked who is in front.
        pub fn lookups(&self) -> usize { self.lookups.load(std::sync::atomic::Ordering::SeqCst) }
        /// The accessibility tree's answer for the app in front: what `active_app` finds.
        pub fn name_of_active(&self) -> Option<String> {
            self.lookups.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.stale_names.load(std::sync::atomic::Ordering::SeqCst) { return self.last_name.lock().unwrap().clone(); }
            let n = self.names.lock().unwrap().get(&self.active()).cloned();
            *self.last_name.lock().unwrap() = n.clone();
            n
        }
    }

    impl Mock {
        pub fn new(items: Vec<Item>, apps: Vec<usize>) -> Self {
            Mock {
                items: Mutex::new(items),
                apps,
                swallow_inserts: false,
                actions: Mutex::new(HashMap::new()),
                watchers: Default::default(),
                refuse_watch: false,
                extents_calls: Default::default(),
                bus_calls: Default::default(),
                child_lists: Default::default(),
                fail_cache: false,
                partial_cache_limit: None,
                foreign_cache_after: None,
                session: Session::X11,
                infos: vec![],
                processes: vec![],
                blind_caret: false,
                swallow_focus: false,
                swallow_value: false,
                swallow_select: false,
                idle_script: Default::default(),
                idle: Mutex::new(Some(60.0)),
                chords: Default::default(),
                no_xdotool: false,
                entries: vec![],
                launched: Default::default(),
                started: Default::default(),
                refuse_activate: false,
                activated: Default::default(),
                slept: Mutex::new(Duration::ZERO),
                on_idle: Mutex::new(None),
                x: XDesk::default(),
                tesseract_installed: true,
                screen: Default::default(),
                captured: Default::default(),
                capture_refusal: Default::default(),
            }
        }
        /// Deliver a raw event to every live watcher.
        pub fn fire(&self, kind: &str, detail1: i32, source: usize) {
            for w in self.watchers.lock().unwrap().iter().flatten() {
                w(RawEvent { kind: kind.into(), detail1, source: el(source) });
            }
        }
        pub fn live_watchers(&self) -> usize { self.watchers.lock().unwrap().iter().flatten().count() }
    }

    fn idx(el: &El) -> usize { el.1.trim_start_matches('/').parse().unwrap_or(usize::MAX) }
    fn el(i: usize) -> El { ("bus".into(), format!("/{i}")) }
    pub fn set_bit(words: &[u32], bit: u32) -> Vec<u32> {
        let mut w = words.to_vec();
        if w.len() <= (bit / 32) as usize { w.resize(bit as usize / 32 + 1, 0); }
        w[(bit / 32) as usize] |= 1 << (bit % 32);
        w
    }
    pub fn clear_bit(words: &[u32], bit: u32) -> Vec<u32> {
        let mut w = words.to_vec();
        if let Some(x) = w.get_mut((bit / 32) as usize) { *x &= !(1 << (bit % 32)); }
        w
    }
    pub fn bits(b: &[u32]) -> Vec<u32> {
        let mut w = vec![0u32; 2];
        for &x in b { w[(x / 32) as usize] |= 1 << (x % 32); }
        w
    }

    impl Mock {
        pub fn item(&self, el: &El) -> Option<Item> { self.items.lock().unwrap().get(idx(el)).cloned() }
        pub fn calls(&self) -> usize { self.bus_calls.load(std::sync::atomic::Ordering::Relaxed) }
        pub fn reset_calls(&self) {
            self.bus_calls.store(0, std::sync::atomic::Ordering::Relaxed);
            self.extents_calls.store(0, std::sync::atomic::Ordering::Relaxed);
        }
        fn count(&self) { self.bus_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }
    }

    impl A11y for Mock {
        fn concurrent(&self) -> bool { true }
        fn applications(&self) -> Result<Vec<El>, ErrorCode> {
            self.count();
            Ok(self.apps.iter().copied().chain(self.started.lock().unwrap().iter().copied()).map(el).collect())
        }
        fn cache_items(&self, root: &El) -> Result<Vec<CachedItem>, ErrorCode> {
            self.count();
            if self.fail_cache {
                return Err(ErrorCode::Unsupported);
            }
            let items = self.items.lock().unwrap();
            let root_idx = idx(root);
            if items.get(root_idx).is_none() {
                return Err(ErrorCode::NotFound);
            }
            let mut out = Vec::new();
            let mut visited = std::collections::HashSet::new();
            fn walk(
                items: &[Item],
                cur: usize,
                parent: El,
                index_in_parent: i32,
                out: &mut Vec<CachedItem>,
                visited: &mut std::collections::HashSet<usize>,
            ) {
                if !visited.insert(cur) {
                    return;
                }
                let Some(it) = items.get(cur) else { return };
                let cur_el = el(cur);
                out.push(CachedItem {
                    el: cur_el.clone(),
                    parent,
                    index_in_parent,
                    child_count: it.children.len() as i32,
                    interfaces: it.ifaces.clone(),
                    name: it.name.clone(),
                    role_name: it.role.clone(),
                    states: it.states.clone(),
                    bounds: None,
                });
                for (i, &kid) in it.children.iter().enumerate() {
                    walk(items, kid, cur_el.clone(), i as i32, out, visited);
                }
            }
            walk(&items, root_idx, ("bus".into(), "/org/a11y/atspi/null".into()), 0, &mut out, &mut visited);
            if let Some(after) = self.foreign_cache_after {
                for it in out.iter_mut().skip(after) { it.el.0 = "another.app.bus".into(); }
            }
            if let Some(limit) = self.partial_cache_limit {
                out.truncate(limit);
            }
            Ok(out)
        }
        fn name(&self, e: &El) -> Option<String> { self.count(); self.item(e).map(|i| i.name) }
        fn role_name(&self, e: &El) -> Option<String> { self.count(); self.item(e).map(|i| i.role) }
        fn states(&self, e: &El) -> Vec<u32> {
            self.count();
            let Some(it) = self.item(e) else { return vec![] };
            match it.x_window {
                Some(w) if self.x.active() == w => set_bit(&it.states, STATE_ACTIVE),
                Some(_) => clear_bit(&it.states, STATE_ACTIVE),
                None => it.states,
            }
        }
        fn interfaces(&self, e: &El) -> Vec<String> { self.count(); self.item(e).map(|i| i.ifaces).unwrap_or_default() }
        fn children(&self, e: &El) -> Result<Vec<El>, ErrorCode> { self.count(); self.child_lists.fetch_add(1, std::sync::atomic::Ordering::Relaxed); Ok(self.item(e).ok_or(ErrorCode::NotFound)?.children.into_iter().map(el).collect()) }
        fn text(&self, e: &El) -> Option<String> { self.count(); self.item(e).and_then(|i| i.text) }
        fn char_count(&self, e: &El) -> Option<i32> { self.count(); self.item(e).and_then(|i| i.text).map(|t| t.chars().count() as i32) }
        fn insert_text(&self, e: &El, at: i32, text: &str) -> Result<bool, ErrorCode> {
            if self.swallow_inserts { return Ok(true); }
            let mut items = self.items.lock().unwrap();
            let it = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?;
            let cur = it.text.clone().unwrap_or_default();
            let split = cur.char_indices().nth(at as usize).map(|(b, _)| b).unwrap_or(cur.len());
            it.text = Some(format!("{}{text}{}", &cur[..split], &cur[split..]));
            Ok(true)
        }
        fn do_action(&self, e: &El, _i: i32) -> Result<bool, ErrorCode> {
            *self.actions.lock().unwrap().entry(idx(e)).or_default() += 1;
            Ok(true)
        }
        fn bounds(&self, e: &El) -> Option<Bounds> {
            self.count();
            self.extents_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // like the real bus: no area (or no `Component`) is "not known"
            self.item(e).and_then(|i| i.extents).filter(Bounds::has_area)
        }
        fn window_extents(&self, e: &El) -> Option<Bounds> {
            self.count();
            self.item(e).and_then(|i| i.window_extents).filter(Bounds::has_area)
        }
        fn diagnostics(&self) -> Vec<Check> { vec![Check::new("mock bus", true, "in-memory")] }
        fn grab_focus(&self, e: &El) -> Result<bool, ErrorCode> {
            if !self.item(e).is_some_and(|i| i.focusable) { return Ok(false); }
            if !self.swallow_focus {
                for it in self.items.lock().unwrap().iter_mut() { it.states = clear_bit(&it.states, STATE_FOCUSED); }
                let mut items = self.items.lock().unwrap();
                let it = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?;
                it.states = set_bit(&it.states, STATE_FOCUSED);
            }
            Ok(true)
        }
        fn scroll_to(&self, e: &El) -> Result<bool, ErrorCode> {
            let mut items = self.items.lock().unwrap();
            let it = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?;
            if !it.scrolls { return Ok(false); }
            if let Some(b) = it.extents.as_mut() { b.y = 0; }
            Ok(true)
        }
        fn action_names(&self, e: &El) -> Vec<String> { self.item(e).map(|i| i.actions).unwrap_or_default() }
        fn value_range(&self, e: &El) -> Option<ValueRange> { self.item(e).and_then(|i| i.value) }
        fn set_current_value(&self, e: &El, v: f64) -> Result<bool, ErrorCode> {
            let mut items = self.items.lock().unwrap();
            let r = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?.value.as_mut().ok_or(ErrorCode::Unsupported)?;
            if !self.swallow_value { r.value = v; }
            Ok(true)
        }
        fn caret(&self, e: &El) -> Option<i32> { if self.blind_caret { return None; } self.item(e).filter(|i| i.ifaces.iter().any(|x| x == "Text")).map(|i| i.caret) }
        fn set_caret(&self, e: &El, off: i32) -> Result<bool, ErrorCode> {
            let mut items = self.items.lock().unwrap();
            items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?.caret = off;
            Ok(true)
        }
        fn selection(&self, e: &El) -> Option<(i32, i32)> { self.item(e).and_then(|i| i.selection) }
        fn select_range(&self, e: &El, s: i32, end: i32) -> Result<bool, ErrorCode> {
            if !self.swallow_select {
                self.items.lock().unwrap().get_mut(idx(e)).ok_or(ErrorCode::NotFound)?.selection = Some((s, end));
            }
            Ok(true)
        }
        fn text_range(&self, e: &El, s: i32, end: i32) -> Option<String> {
            let t = self.item(e)?.text?;
            Some(t.chars().skip(usize::try_from(s).ok()?).take(usize::try_from(end - s).ok()?).collect())
        }
        fn session(&self) -> Session { self.session }
        fn active_window(&self) -> Option<u32> {
            if self.x.unreadable.load(std::sync::atomic::Ordering::SeqCst) { return None; }
            Some(self.x.active())
        }
        fn focus_idle(&self) -> Option<Duration> { *self.x.idle.lock().unwrap() }
        fn request_active_window(&self, window: u32) -> Result<(), ErrorCode> {
            self.x.requests.lock().unwrap().push(window);
            if !self.x.ignore_requests.load(std::sync::atomic::Ordering::SeqCst) { self.x.set_active(window); }
            Ok(())
        }
        fn window_viewable(&self, window: u32) -> bool { self.x.names.lock().unwrap().contains_key(&window) && !self.x.closed.lock().unwrap().contains(&window) }
        fn x_windows(&self, pid: u32) -> Result<Vec<XWindow>, ErrorCode> {
            if self.session != Session::X11 { return Err(ErrorCode::Unsupported); }
            if self.x.no_client_list.load(std::sync::atomic::Ordering::SeqCst) { return Err(ErrorCode::Unavailable); }
            let wins = self.x.wins.lock().unwrap();
            let stack = self.x.stack.lock().unwrap();
            let top = stack.iter().rev().find(|w| wins.iter().any(|x| x.id == **w && x.pid == pid)).copied();
            let mut out: Vec<XWindow> = wins.iter().filter(|w| w.pid == pid).map(|w| XWindow {
                id: w.id,
                title: w.title.clone(),
                bounds: if w.minimized { None } else { Some(w.bounds) },
                minimized: w.minimized,
                fullscreen: w.fullscreen,
                active: self.x.active() == w.id,
                on_top: top == Some(w.id),
            }).collect();
            out.sort_by_key(|w| w.id);
            Ok(out)
        }
        fn x_window_write(&self, window: u32, op: &deskhand_core::WindowOp) -> Result<(), ErrorCode> {
            use deskhand_core::WindowOp as W;
            if self.session != Session::X11 { return Err(ErrorCode::Unsupported); }
            self.x.window_writes.lock().unwrap().push((window, *op));
            if self.x.ignore_window_writes.load(std::sync::atomic::Ordering::SeqCst) { return Ok(()); }
            let mut wins = self.x.wins.lock().unwrap();
            let i = wins.iter().position(|w| w.id == window).ok_or(ErrorCode::NotFound)?;
            match *op {
                W::Move { x, y } => { wins[i].bounds.x = x; wins[i].bounds.y = y; }
                W::Resize { w, h } => { wins[i].bounds.w = w; wins[i].bounds.h = h; }
                W::Minimize => wins[i].minimized = true,
                W::Restore => wins[i].minimized = false,
                W::Fullscreen => wins[i].fullscreen = true,
                W::ExitFullscreen => wins[i].fullscreen = false,
                W::Close => { wins.remove(i); self.x.stack.lock().unwrap().retain(|w| *w != window); }
                W::Raise => { let mut st = self.x.stack.lock().unwrap(); st.retain(|w| *w != window); st.push(window); }
            }
            Ok(())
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
        fn send_chord(&self, spec: &str) -> Result<(), ErrorCode> {
            if self.session != Session::X11 || self.no_xdotool { return Err(ErrorCode::Unsupported); }
            self.chords.lock().unwrap().push(spec.to_string());
            Ok(())
        }
        fn app_pid(&self, app: &El) -> Option<u32> { self.item(app).and_then(|i| i.pid) }
        fn activate_pid(&self, pid: u32) -> Result<(), ErrorCode> {
            self.activated.lock().unwrap().push(pid);
            if self.refuse_activate { return Ok(()); }
            let mut items = self.items.lock().unwrap();
            // the window manager makes that process's first window the active one and every other inactive
            let apps: Vec<usize> = self.apps.iter().copied().chain(self.started.lock().unwrap().iter().copied()).collect();
            for a in apps {
                let mine = items[a].pid == Some(pid);
                if let Some(&w) = items[a].children.first() {
                    items[w].states = if mine { set_bit(&items[w].states, STATE_ACTIVE) } else { clear_bit(&items[w].states, STATE_ACTIVE) };
                    // a window that stands for an X window is active because the window manager made it so
                    if let (true, Some(x)) = (mine, items[w].x_window) { self.x.set_active(x); }
                }
            }
            Ok(())
        }
        fn launch_entry(&self, id: &str) -> Result<(), ErrorCode> {
            self.launched.lock().unwrap().push(id.to_string());
            let id = id.strip_suffix(".desktop").unwrap_or(id);
            let (_, app) = self.entries.iter().find(|(e, _)| e == id).ok_or(ErrorCode::NotFound)?;
            self.started.lock().unwrap().push(*app);
            Ok(())
        }
        fn process_name(&self, app: &El) -> Option<String> {
            let pid = self.item(app)?.pid?;
            self.processes.iter().find(|(p, _)| *p == pid).map(|(_, n)| n.clone())
        }
        fn entry_info(&self, id: &str) -> Option<EntryInfo> { self.infos.iter().find(|(i, _)| i == id).map(|(_, e)| e.clone()) }
        fn sleep(&self, d: Duration) { *self.slept.lock().unwrap() += d; }
        /// A picture of the area, white, one pixel to a point, on an X11 session (as the real one, `Unsupported` elsewhere).
        fn x_capture(&self, window: u32, area: Bounds) -> Result<crate::model::Picture, ErrorCode> {
            if self.session != Session::X11 { return Err(ErrorCode::Unsupported); }
            if self.capture_refusal.lock().unwrap().is_some() { return Err(ErrorCode::Unsupported); }
            self.captured.lock().unwrap().push((window, area));
            let (w, h) = (area.w.max(0) as u32, area.h.max(0) as u32);
            Ok(crate::model::Picture { bounds: area, width: w, height: h, bgra: vec![255; (w * h * 4) as usize] })
        }
        fn capture_detail(&self) -> Option<String> { self.capture_refusal.lock().unwrap().clone() }
        fn ocr_recognizer(&self) -> Option<Arc<dyn deskhand_core::ocr::shot::Recognizer>> {
            use deskhand_core::ocr::shot::{Failure, Recognizer, Shot};
            use deskhand_core::ocr::Observation;
            struct Stub(bool, Arc<Mutex<Vec<ScreenText>>>);
            impl Recognizer for Stub {
                fn check(&self) -> Result<(), Failure> { if self.0 { Ok(()) } else { Err(Failure::new(ErrorCode::Unavailable, crate::ocr::INSTALL_HINT)) } }
                fn recognize(&self, shot: &Shot) -> Result<Vec<Observation>, Failure> {
                    Ok(self.1.lock().unwrap().iter().filter_map(|(t, c, x, y, w, h)| Observation::from_pixels(t.clone(), *c, [f64::from(*x), f64::from(*y), f64::from(*w), f64::from(*h)], (shot.width, shot.height))).collect())
                }
            }
            Some(Arc::new(Stub(self.tesseract_installed, Arc::clone(&self.screen))))
        }
        fn watch(&self, app: &El, sink: RawSink) -> Result<Box<dyn FnOnce() + Send>, ErrorCode> {
            if self.refuse_watch || self.item(app).is_none() {
                return Err(ErrorCode::Unavailable);
            }
            let slot = { let mut w = self.watchers.lock().unwrap(); w.push(Some(sink)); w.len() - 1 };
            let all = Arc::clone(&self.watchers);
            Ok(Box::new(move || all.lock().unwrap()[slot] = None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::*;
    use super::*;
    use crate::roles::{STATE_ACTIVE, STATE_EDITABLE, STATE_MULTI_LINE, STATE_SHOWING};
    use std::sync::Mutex;

    fn item(name: &str, role: &str, kids: &[usize]) -> Item {
        Item { name: name.into(), role: role.into(), states: bits(&[STATE_SHOWING]), children: kids.to_vec(), ..Default::default() }
    }

    /// 0 app "Gedit" -> 1 frame "Doc" -> [2 push button "Save", 3 hidden button "Ghost", 4 text(multi-line, editable) "", 5 password, 6 label]
    fn app() -> Mock {
        let mut items = vec![
            Item { name: "Gedit".into(), role: "application".into(), children: vec![1], ..Default::default() },
            item("Doc", "frame", &[2, 3, 4, 5, 6]),
            Item { ifaces: vec!["Action".into()], ..item("Save", "push button", &[]) },
            Item { states: bits(&[]), ..item("Ghost", "push button", &[]) }, // a state set without SHOWING
            Item { states: bits(&[STATE_SHOWING, STATE_EDITABLE, STATE_MULTI_LINE]), ifaces: vec!["Text".into(), "EditableText".into()], text: Some("héllo".into()), ..item("Body", "text", &[]) },
            Item { states: bits(&[STATE_SHOWING, STATE_EDITABLE]), ifaces: vec!["Text".into(), "EditableText".into()], text: Some("s3cret".into()), ..item("Password", "password text", &[]) },
            item("Status", "label", &[]),
        ];
        // an unrelated second app
        items.push(Item { name: "Other".into(), role: "application".into(), ..Default::default() });
        Mock::new(items, vec![0, 7])
    }

    fn platform() -> AtspiPlatform<Mock> { AtspiPlatform::new(app()) }

    #[test]
    fn the_tree_uses_shared_roles_hides_what_is_not_showing_and_never_reads_passwords() {
        let t = platform().tree("Gedit").unwrap();
        assert_eq!((t.role.as_str(), t.title.as_str()), ("AXApplication", "Gedit"));
        let win = &t.children[0];
        assert_eq!((win.id.as_str(), win.role.as_str()), ("0", "AXWindow"));
        let titles: Vec<_> = win.children.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Save", "Body", "Password", "Status"], "Ghost is not showing");
        let body = t.find("AXTextArea", Some("Body")).unwrap();
        assert_eq!(body.value.as_deref(), Some("héllo"));
        let pw = t.find("AXTextField", Some("Password")).unwrap();
        assert_eq!(pw.value, None);
        assert!(!format!("{t:?}").contains("s3cret"));
    }

    #[test]
    fn ids_follow_the_source_positions_even_when_a_sibling_is_hidden() {
        let t = platform().tree("Gedit").unwrap();
        // Ghost (source index 1 under the frame) is pruned, so Body is source index 2, not 1
        assert_eq!(t.find("AXButton", Some("Save")).unwrap().id, "0.0");
        assert_eq!(t.find("AXTextArea", Some("Body")).unwrap().id, "0.2");
        assert_eq!(t.find("AXStaticText", Some("Status")).unwrap().id, "0.4");
        // and those ids resolve to the right elements when acting
        let p = platform();
        let o = p.act("Gedit", &Action::AppendText(ElementId("0.2".into()), " world".into())).unwrap();
        assert!(o.verified);
        assert_eq!(p.a11y.item(&("bus".into(), "/4".into())).unwrap().text.as_deref(), Some("héllo world"));
    }

    #[test]
    fn append_is_verified_by_reading_back_and_counts_characters_not_bytes() {
        let p = platform();
        let o = p.act("Gedit", &Action::AppendText(ElementId("0.2".into()), "!".into())).unwrap();
        assert_eq!((o.before.as_deref(), o.after.as_deref()), (Some("héllo"), Some("héllo!")), "é is one character");
        assert!(o.verified);
    }

    #[test]
    fn a_write_that_does_not_stick_is_a_verify_failure() {
        let mut m = app();
        m.swallow_inserts = true;
        let p = AtspiPlatform::new(m);
        assert_eq!(p.act("Gedit", &Action::AppendText(ElementId("0.2".into()), "x".into())).unwrap_err(), ErrorCode::VerifyFailed);
    }

    #[test]
    fn passwords_non_editable_things_and_missing_elements_are_refused() {
        let p = platform();
        let append = |id: &str| p.act("Gedit", &Action::AppendText(ElementId(id.into()), "x".into()));
        assert_eq!(append("0.3").unwrap_err(), ErrorCode::Unsupported, "password field");
        assert_eq!(append("0.0").unwrap_err(), ErrorCode::Unsupported, "a button is not text");
        assert_eq!(append("0.4").unwrap_err(), ErrorCode::Unsupported, "a label is not editable");
        assert_eq!(append("9.9").unwrap_err(), ErrorCode::NotFound);
        assert_eq!(append("a.b").unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(p.a11y.item(&("bus".into(), "/5".into())).unwrap().text.as_deref(), Some("s3cret"), "unchanged");
    }

    #[test]
    fn click_uses_the_action_interface_and_reports_unverified() {
        let p = platform();
        let o = p.act("Gedit", &Action::Click(ElementId("0.0".into()))).unwrap();
        assert!(!o.verified);
        assert_eq!(p.a11y.actions.lock().unwrap().get(&2), Some(&1));
        assert_eq!(p.act("Gedit", &Action::Click(ElementId("0.4".into()))).unwrap_err(), ErrorCode::Unsupported, "a label has no action");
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


    // ---- R3.5: frontmost and several processes of one program
    /// Two Gedits (processes 100 and 200, each with a window) and an Other (300).
    fn two_gedits() -> AtspiPlatform<Mock> { two_gedits_with(|_| {}) }
    fn two_gedits_with(set_up: impl FnOnce(&mut Mock)) -> AtspiPlatform<Mock> {
        let items = vec![
            Item { name: "Gedit".into(), role: "application".into(), children: vec![1], pid: Some(100), ..Default::default() },
            item("Doc A", "frame", &[]),
            Item { name: "Gedit".into(), role: "application".into(), children: vec![3], pid: Some(200), ..Default::default() },
            item("Doc B", "frame", &[]),
            Item { name: "Other".into(), role: "application".into(), pid: Some(300), ..Default::default() },
        ];
        let mut m = Mock::new(items, vec![0, 2, 4]);
        set_up(&mut m);
        AtspiPlatform::new(m)
    }

    #[test]
    fn each_application_of_a_program_is_an_entry_and_the_one_with_the_active_window_is_flagged() {
        let p = two_gedits();
        // nothing is active (no window manager): nothing is said about the front
        let lines: Vec<String> = p.app_infos().unwrap().iter().map(deskhand_core::AppInfo::line).collect();
        assert_eq!(lines, ["Gedit#100  (pid 100, instance 1)", "Gedit#200  (pid 200, instance 2)", "Other  (pid 300)"]);
        assert!(p.app_infos().unwrap().iter().all(|i| i.frontmost.is_none()));
        // the second Gedit's window becomes the active one
        p.a11y.items.lock().unwrap()[3].states = bits(&[STATE_SHOWING, STATE_ACTIVE]);
        let infos = p.app_infos().unwrap();
        assert_eq!(infos.iter().map(|i| (i.pid, i.frontmost)).collect::<Vec<_>>(), [(Some(100), Some(false)), (Some(200), Some(true)), (Some(300), Some(false))]);
        assert_eq!(infos[1].line(), "Gedit#200  (pid 200, instance 2, frontmost)");
        // the plain list is the names, once each
        assert_eq!(p.apps().unwrap(), ["Gedit", "Other"]);
    }

    #[test]
    fn a_name_two_applications_go_by_is_refused_with_their_pids_and_name_hash_pid_reaches_one() {
        let p = two_gedits();
        assert_eq!(p.tree("Gedit").unwrap_err(), ErrorCode::NotFound);
        let why = p.unavailable_detail("Gedit").expect("why");
        assert!(why.contains("ambiguous_app") && why.contains("100") && why.contains("200") && why.contains("Gedit#100"), "{why}");
        assert_eq!(p.act("Gedit", &Action::Click(ElementId("0.0".into()))).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(p.tree("Gedit#200").unwrap().children[0].title, "Doc B");
        assert_eq!(p.tree("Gedit#100").unwrap().children[0].title, "Doc A");
        // a pid that is not a Gedit's reaches nothing, whatever else has it
        assert_eq!(p.tree("Gedit#300").unwrap_err(), ErrorCode::NotFound);
        assert_eq!(p.tree("Gedit#999").unwrap_err(), ErrorCode::NotFound);
        assert!(p.tree("Other").is_ok());
        assert!(p.tree("Other#300").is_ok());
    }

    #[test]
    fn two_applications_whose_pids_are_unknown_cannot_be_told_apart_and_say_so() {
        let p = two_gedits_with(|m| for i in [0usize, 2] { m.items.lock().unwrap()[i].pid = None; });
        assert_eq!(p.tree("Gedit").unwrap_err(), ErrorCode::NotFound);
        let why = p.unavailable_detail("Gedit").expect("why");
        assert!(why.contains("ambiguous_app") && !why.contains('#'), "no selector is offered when there is no pid to select by: {why}");
        // two registrations of one process are one app, as before
        let q = two_gedits();
        q.a11y.items.lock().unwrap()[2].pid = Some(100);
        assert!(q.tree("Gedit").is_ok());
    }

    #[test]
    fn an_instance_is_in_front_only_if_it_is_the_one_with_the_active_window() {
        let p = two_gedits_with(|m| m.session = Session::X11);
        p.a11y.items.lock().unwrap()[3].states = bits(&[STATE_SHOWING, STATE_ACTIVE]);
        let key = Action::Key("ctrl+a".into());
        assert_eq!(p.foreground("Gedit#200", &key), Foreground::InFront);
        assert_eq!(p.foreground("Gedit#100", &key), Foreground::NotInFront, "the other Gedit has no active window");
        assert_eq!(p.foreground("Other#300", &key), Foreground::NotInFront);
    }

    #[test]
    fn a_deny_written_for_a_program_covers_an_instance_of_it() {
        let p = two_gedits();
        // the aliases of `Gedit#200` are those of `Gedit` (the engine adds the plain name itself)
        assert_eq!(p.aliases("Gedit#200"), p.aliases("Gedit"));
        assert_eq!(p.own_name("Gedit#200"), p.own_name("Gedit"));
    }

    #[test]
    fn apps_are_found_by_exact_name_only() {
        let p = platform();
        assert!(p.tree("Other").is_ok());
        for bad in ["gedit", "Ged", "Ged.t", ".*", "", "Gedit "] {
            assert_eq!(p.tree(bad).unwrap_err(), ErrorCode::NotFound, "{bad:?}");
        }
    }

    #[test]
    fn diagnostics_say_plainly_when_focus_is_blind() {
        let d = platform().diagnostics();
        assert!(d.iter().any(|c| c.name == "focus detection" && c.detail.contains("blind")));
        assert!(d.iter().all(|c| c.ok), "limitations are reported, not failures");
    }

    #[test]
    fn frontmost_is_the_app_with_an_active_window() {
        let p = platform();
        assert_eq!(p.frontmost(), None, "no window is active, so we cannot tell");
        p.a11y.items.lock().unwrap()[1].states = bits(&[STATE_SHOWING, STATE_ACTIVE]);
        assert_eq!(p.frontmost().as_deref(), Some("Gedit"));
        let d = p.diagnostics();
        assert!(d.iter().any(|c| c.name == "focus detection" && c.detail.contains("Gedit")));
        // a focused widget inside a window is not an active window; only top-level windows count
        p.a11y.items.lock().unwrap()[1].states = bits(&[STATE_SHOWING]);
        p.a11y.items.lock().unwrap()[2].states = bits(&[STATE_SHOWING, STATE_ACTIVE]);
        assert_eq!(p.frontmost(), None);
    }

    fn collect(p: &AtspiPlatform<Mock>) -> (Subscription, Arc<Mutex<Vec<Event>>>) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = Arc::clone(&got);
        (p.subscribe("Gedit", Arc::new(move |e| g.lock().unwrap().push(e))).unwrap(), got)
    }

    #[test]
    fn raw_events_become_ours_with_the_same_ids_the_tree_uses() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.a11y.fire("object:text-changed:insert", 5, 4);
        p.a11y.fire("object:state-changed:focused", 1, 2);
        p.a11y.fire("object:property-change:accessible-name", 0, 6);
        p.a11y.fire("window:create", 0, 1);
        let got = got.lock().unwrap();
        let kinds: Vec<_> = got.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [EventKind::ValueChanged, EventKind::FocusChanged, EventKind::TitleChanged, EventKind::WindowCreated]);
        assert!(got.iter().all(|e| !e.secure), "no password field here: {got:?}");
        let tree = p.tree("Gedit").unwrap();
        let body = tree.find("AXTextArea", Some("Body")).unwrap();
        assert_eq!((got[0].id.as_deref(), got[0].value.as_deref()), (Some(body.id.as_str()), Some("héllo")));
        assert_eq!(got[0].role.as_deref(), Some("AXTextArea"), "same role the tree gives it");
        assert_eq!(got[1].id.as_deref(), Some("0.0"), "the Save button");
        assert_eq!(got[1].title.as_deref(), Some("Save"));
        assert!(got.iter().all(|e| e.app == "Gedit"));
    }

    #[test]
    fn passwords_never_leak_through_events_and_uninteresting_kinds_are_dropped() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.a11y.fire("object:text-changed:insert", 6, 5); // the password field
        p.a11y.fire("object:state-changed:focused", 0, 2); // focus *lost*: not a focus change to report
        p.a11y.fire("object:bounds-changed", 0, 2);
        p.a11y.fire("object:children-changed:add", 0, 1);
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 1, "only the password edit is reported, and without its text: {got:?}");
        assert_eq!(got[0].kind, EventKind::ValueChanged);
        assert_eq!(got[0].value, None);
        assert!(!format!("{got:?}").contains("s3cret"));
        assert!(got[0].secure, "the event says it came from a password field, so a recorder can leave it out (R7.9)");
    }

    // ---- R5.5 (F24): an element that raised an event is found by checking where it was last, not by searching the tree again
    fn child_lists(p: &AtspiPlatform<Mock>) -> usize { p.a11y.child_lists.load(std::sync::atomic::Ordering::Relaxed) }

    #[test]
    fn a_burst_of_events_from_the_same_elements_searches_the_tree_once_and_then_only_checks_a_path() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.a11y.fire("object:text-changed:insert", 1, 4); // Body: found by the full search, and remembered
        p.a11y.fire("object:text-changed:insert", 1, 6); // Status: the same
        let search = child_lists(&p);
        assert!(search >= 4, "the full search lists children all through the tree ({search})");
        for i in 0..40 {
            p.a11y.fire("object:text-changed:insert", 1, if i % 2 == 0 { 4 } else { 6 });
        }
        assert_eq!(child_lists(&p) - search, 40 * 2, "each later event lists the two levels of its path (it was the whole search each time)");
        let stats = p.cache_stats();
        assert_eq!((stats.hits, stats.misses), (40, 2), "{stats:?}");
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 42);
        assert!(got.iter().all(|e| matches!(e.id.as_deref(), Some("0.2") | Some("0.4"))), "the ids a read gives: {got:?}");
        assert_eq!((got[40].id.as_deref(), got[41].id.as_deref()), (Some("0.2"), Some("0.4")));
    }

    #[test]
    fn a_remembered_path_that_no_longer_leads_to_the_element_is_not_used() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.a11y.fire("object:text-changed:insert", 1, 4);
        assert_eq!(got.lock().unwrap()[0].id.as_deref(), Some("0.2"));
        // the frame's children are reordered with no event to say so: Body (4) is now second, where Ghost (3) used to be
        p.a11y.items.lock().unwrap()[1].children = vec![2, 4, 3, 5, 6];
        p.a11y.fire("object:text-changed:insert", 1, 4);
        let got = got.lock().unwrap();
        assert_eq!(got[1].id.as_deref(), Some("0.1"), "the checked path failed, so the search ran and found where it is now");
        let tree = p.tree("Gedit").unwrap();
        assert_eq!(tree.find("AXTextArea", Some("Body")).unwrap().id, "0.1", "the id a read gives");
        let stats = p.cache_stats();
        assert_eq!((stats.hits, stats.misses), (0, 2), "a path that does not check out is a miss: {stats:?}");
    }

    #[test]
    fn events_never_say_more_than_a_read_would() {
        let p = platform();
        {
            // a text field that is not showing, holding text, and a label whose text is not a "value"
            let mut items = p.a11y.items.lock().unwrap();
            items[3] = Item { states: bits(&[STATE_EDITABLE]), ifaces: vec!["Text".into(), "EditableText".into()], text: Some("hidden secret".into()), ..item("Ghost", "text", &[]) };
            items[6].text = Some("label text".into());
            items[6].ifaces = vec!["Text".into()];
        }
        let (_sub, got) = collect(&p);
        p.a11y.fire("object:text-changed:insert", 5, 3); // hidden field
        p.a11y.fire("object:text-changed:insert", 5, 6); // a label: not a field
        let got = got.lock().unwrap();
        assert!(!format!("{got:?}").contains("hidden secret"), "{got:?}");
        assert!(!format!("{got:?}").contains("Ghost"), "an element the tree hides is not announced: {got:?}");
        assert!(!format!("{got:?}").contains("label text"), "{got:?}");
        assert_eq!(got.len(), 1, "the label's change is reported, but without any text");
        assert_eq!(got[0].value, None);
    }

    #[test]
    fn destruction_is_reported_without_an_id_and_unsubscribing_stops_delivery() {
        let p = platform();
        let (sub, got) = collect(&p);
        p.a11y.fire("object:state-changed:defunct", 1, 2);
        p.a11y.fire("object:state-changed:defunct", 0, 2); // cleared: not destroyed
        p.a11y.fire("window:destroy", 0, 1);
        assert_eq!(got.lock().unwrap().iter().map(|e| (e.kind, e.id.clone())).collect::<Vec<_>>(), vec![(EventKind::ElementDestroyed, None), (EventKind::ElementDestroyed, None)]);
        assert_eq!(p.a11y.live_watchers(), 1);
        drop(sub);
        assert_eq!(p.a11y.live_watchers(), 0, "dropping the subscription cancels the watch");
        p.a11y.fire("window:create", 0, 1);
        assert_eq!(got.lock().unwrap().len(), 2, "nothing after unsubscribe");
    }

    #[test]
    fn subscribing_needs_a_real_app_and_a_bus_that_agrees() {
        let p = platform();
        assert_eq!(p.subscribe("Nope", Arc::new(|_| {})).err(), Some(ErrorCode::NotFound));
        let mut m = app();
        m.refuse_watch = true;
        assert_eq!(AtspiPlatform::new(m).subscribe("Gedit", Arc::new(|_| {})).err(), Some(ErrorCode::Unavailable));
    }

    fn at(mut it: Item, x: i32, y: i32, w: i32, h: i32) -> Item { it.extents = Some(Bounds::new(x, y, w, h)); it }

    /// 0 app "Geo" -> 1 frame "Win" (0,0 800x600) -> [2 scroll pane "Files" (0,100 400x200) -> [3 list (0,-1000 400x5000) -> [4 "in view" (y 110), 5 "in view too" (y 250), 6 "below" (y 400), 7 "above" (y -500)]], 8 label "Footer" (y 560), 9 label "Beyond" (y 900), 10 label "Unplaced" (no extents)]; 11 second frame far away
    fn geo() -> AtspiPlatform<Mock> {
        let label = |name: &str, y: i32| at(item(name, "label", &[]), 10, y, 100, 20);
        let items = vec![
            Item { name: "Geo".into(), role: "application".into(), children: vec![1, 11], ..Default::default() },
            at(item("Win", "frame", &[2, 8, 9, 10]), 0, 0, 800, 600),
            at(item("Files", "scroll pane", &[3]), 0, 100, 400, 200),
            at(item("List", "list", &[4, 5, 6, 7]), 0, -1000, 400, 5000),
            label("in view", 110),
            label("in view too", 250),
            label("below", 400),
            label("above", -500),
            label("Footer", 560),
            label("Beyond", 900),
            item("Unplaced", "label", &[]),
            at(item("Far", "frame", &[]), 5000, 5000, 300, 300),
        ];
        AtspiPlatform::new(Mock::new(items, vec![0]))
    }

    fn titles(n: &Node) -> Vec<String> {
        let mut out = vec![];
        fn go(n: &Node, out: &mut Vec<String>) { out.push(n.title.clone()); n.children.iter().for_each(|c| go(c, out)); }
        go(n, &mut out);
        out
    }

    #[test]
    fn bounds_are_filled_from_the_extents_and_unknown_ones_stay_empty() {
        let t = geo().tree("Geo").unwrap();
        assert_eq!(t.find("AXWindow", Some("Win")).unwrap().bounds, Some(Bounds::new(0, 0, 800, 600)));
        assert_eq!(t.find("AXStaticText", Some("Footer")).unwrap().bounds, Some(Bounds::new(10, 560, 100, 20)));
        assert_eq!(t.find("AXStaticText", Some("Unplaced")).unwrap().bounds, None);
        assert_eq!(t.bounds, None, "the application has no Component");
        // an extent with no area is not a position
        let p = geo();
        p.a11y.items.lock().unwrap()[8].extents = Some(Bounds::new(0, 0, 0, 0));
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
        // the list lost the two rows outside the scroll pane's viewport; the window lost "Beyond"
        assert_eq!(t.find("AXList", None).unwrap().collapsed, 2);
        assert_eq!(t.find("AXWindow", Some("Win")).unwrap().collapsed, 1);
        assert!(t.render().contains("AXWindow \"Win\" (+1 hidden)"), "{}", t.render());
        // ids name the real positions: "in view too" is still child 1 of the list
        assert_eq!(t.find("AXStaticText", Some("in view too")).unwrap().id, "0.0.0.1");
        assert_eq!(t.find("AXStaticText", Some("Footer")).unwrap().id, "0.1");
    }

    #[test]
    fn a_window_is_never_pruned_and_a_tall_list_does_not_widen_its_scroll_area() {
        let t = geo().tree_view("Geo", false).unwrap();
        assert!(t.find("AXWindow", Some("Far")).is_some(), "a window far off screen is still a window");
        // "below" sits inside the list's own (huge) rectangle but outside the scroll pane
        assert!(t.find("AXStaticText", Some("below")).is_none());
    }

    #[test]
    fn an_element_whose_extents_are_not_known_is_kept_in_the_compact_view() {
        let p = geo();
        p.a11y.items.lock().unwrap()[1].extents = None; // the window itself says nothing: nothing to compare with
        let all = titles(&p.tree_view("Geo", false).unwrap());
        assert!(all.iter().any(|x| x == "Beyond"), "no window area, no verdict: {all:?}");
    }

    /// What GTK3 (`list box`) and Qt (`list`, `table`) do with rows scrolled out of view: the state set loses SHOWING, so the
    /// row is not "outside the viewport" by its extents but not showing at all (R2.10, seen in CI on both toolkits).
    #[test]
    fn rows_a_toolkit_marks_not_showing_are_counted_in_the_compact_view_not_dropped_without_a_word() {
        let not_showing = |name: &str| Item { states: bits(&[STATE_ACTIVE]), ..at(item(name, "list item", &[]), 0, 5000, 400, 20) };
        let items = vec![
            Item { name: "Rows".into(), role: "application".into(), children: vec![1], ..Default::default() },
            at(item("Win", "frame", &[2, 7, 8]), 0, 0, 800, 600),
            at(item("Items", "list box", &[3, 4, 5, 6]), 0, 100, 400, 40),
            at(item("Row 0", "list item", &[]), 0, 100, 400, 20),
            at(item("Row 1", "list item", &[]), 0, 120, 400, 20),
            not_showing("Row 2"),
            not_showing("Row 3"),
            Item { states: bits(&[STATE_ACTIVE]), ..item("File", "menu", &[]) }, // a closed menu: not a row
            Item { states: bits(&[STATE_ACTIVE]), ..item("Ghost", "push button", &[]) },
        ];
        let p = AtspiPlatform::new(Mock::new(items, vec![0]));
        let compact = p.tree_view("Rows", false).unwrap();
        assert_eq!(titles(&compact).iter().filter(|t| t.starts_with("Row ")).count(), 2, "{}", compact.render());
        assert_eq!(compact.find("AXList", Some("Items")).unwrap().collapsed, 2, "the two rows that are not showing are counted: {}", compact.render());
        assert_eq!(compact.find("AXWindow", Some("Win")).unwrap().collapsed, 0, "a closed menu and a hidden button stay out without a count");
        // the full view is the "everything showing" view: not showing is out of it, with no count, as before
        let full = p.tree("Rows").unwrap();
        assert_eq!(full.find("AXList", Some("Items")).unwrap().collapsed, 0);
        assert!(!full.render().contains("hidden"), "{}", full.render());
        // ids are still the real positions
        assert_eq!(compact.find("AXGroup", Some("Row 1")).unwrap().id, "0.0.1");
    }

    /// A Qt `QWidget` with no `QMainWindow` is exposed as a `filler` directly under the application (seen in CI on Qt 6).
    #[test]
    fn what_hangs_directly_under_an_application_is_a_window_whatever_its_role() {
        let items = vec![
            Item { name: "Qt".into(), role: "application".into(), children: vec![1], ..Default::default() },
            at(item("Plain", "filler", &[2]), 0, 0, 300, 200),
            at(item("Inner", "filler", &[]), 10, 10, 100, 100),
        ];
        let t = AtspiPlatform::new(Mock::new(items, vec![0])).tree("Qt").unwrap();
        assert_eq!(t.find("AXWindow", Some("Plain")).unwrap().bounds, Some(Bounds::new(0, 0, 300, 200)));
        assert!(t.find("AXGroup", Some("Inner")).is_some(), "only the top level is a window: {}", t.render());
    }

    /// GTK4 says plain `text` for a password entry and Qt's cache can too; what both return from `Text` is the bullets.
    #[test]
    fn a_field_that_reads_as_nothing_but_bullets_is_a_password_with_no_role_to_say_so() {
        let field = |name: &str, text: &str| Item {
            states: bits(&[STATE_SHOWING, STATE_EDITABLE]),
            ifaces: vec!["Text".into(), "EditableText".into()],
            text: Some(text.into()),
            ..at(item(name, "text", &[]), 0, 0, 100, 20)
        };
        let items = vec![
            Item { name: "Login".into(), role: "application".into(), children: vec![1], ..Default::default() },
            at(item("Win", "frame", &[2, 3, 4]), 0, 0, 300, 200),
            field("Name", "Ada"),
            field("Password", "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}"),
            field("Stars", "***"),
        ];
        let p = AtspiPlatform::new(Mock::new(items, vec![0]));
        let t = p.tree("Login").unwrap();
        assert_eq!(t.find("AXTextField", Some("Name")).unwrap().value.as_deref(), Some("Ada"));
        assert_eq!(t.find("AXTextField", Some("Password")).unwrap().value, None, "the bullets are not read");
        assert_eq!(t.find("AXTextField", Some("Stars")).unwrap().value, None);
        let append = |id: &str| p.act("Login", &Action::AppendText(ElementId(id.into()), "x".into()));
        assert_eq!(append("0.1").unwrap_err(), ErrorCode::Unsupported, "no typing into it");
        assert_eq!(p.a11y.item(&("bus".into(), "/3".into())).unwrap().text.as_deref(), Some("\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}"), "unchanged");
        assert!(append("0.0").unwrap().verified, "an ordinary field still takes text");
    }

    /// R7.9: an event from an entry that reads as bullets says `secure`, though its role is `AXTextField` and its name
    /// says nothing of a password; `deskhand record` leaves it out on that word alone.
    #[test]
    fn an_edit_in_a_bullets_only_entry_is_reported_as_secure_without_its_text() {
        let field = |name: &str, text: &str| Item {
            states: bits(&[STATE_SHOWING, STATE_EDITABLE]),
            ifaces: vec!["Text".into(), "EditableText".into()],
            text: Some(text.into()),
            ..at(item(name, "text", &[]), 0, 0, 100, 20)
        };
        let items = vec![
            Item { name: "Login".into(), role: "application".into(), children: vec![1], ..Default::default() },
            at(item("Win", "frame", &[2, 3]), 0, 0, 300, 200),
            field("Name", "Ada"),
            field("PIN", "\u{2022}\u{2022}\u{2022}\u{2022}"),
        ];
        let p = AtspiPlatform::new(Mock::new(items, vec![0]));
        let (_sub, got) = {
            let got = Arc::new(Mutex::new(Vec::new()));
            let g = Arc::clone(&got);
            (p.subscribe("Login", Arc::new(move |e| g.lock().unwrap().push(e))).unwrap(), got)
        };
        p.a11y.fire("object:text-changed:insert", 1, 2);
        p.a11y.fire("object:text-changed:insert", 1, 3);
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!((got[0].title.as_deref(), got[0].secure, got[0].value.as_deref()), (Some("Name"), false, Some("Ada")));
        assert_eq!((got[1].title.as_deref(), got[1].role.as_deref(), got[1].secure, got[1].value.as_deref()), (Some("PIN"), Some("AXTextField"), true, None));
    }

    /// GTK 4.18 (CI, Debian trixie): a `Gtk.Entry` with its visibility off is plain `text` and its `Text` returns the
    /// secret itself. Its label is the only sign: it is neither read nor written, here or in an event.
    #[test]
    fn a_field_labelled_password_that_reads_as_plain_text_is_still_a_password() {
        let field = |name: &str, text: &str| Item {
            states: bits(&[STATE_SHOWING, STATE_EDITABLE]),
            ifaces: vec!["Text".into(), "EditableText".into()],
            text: Some(text.into()),
            ..at(item(name, "text", &[]), 0, 0, 100, 20)
        };
        let items = vec![
            Item { name: "Login".into(), role: "application".into(), children: vec![1], ..Default::default() },
            at(item("Win", "frame", &[2, 3, 4, 5]), 0, 0, 300, 200),
            field("Name", "Ada"),
            field("Password", "hunter2"),
            field("Account passcode", "1234"),
            field("PIN", "0000"),
        ];
        let p = AtspiPlatform::new(Mock::new(items, vec![0]));
        let t = p.tree("Login").unwrap();
        assert_eq!(t.find("AXTextField", Some("Name")).unwrap().value.as_deref(), Some("Ada"));
        assert_eq!(t.find("AXTextField", Some("Password")).unwrap().value, None, "the secret is not read");
        assert_eq!(t.find("AXTextField", Some("Account passcode")).unwrap().value, None);
        assert_eq!(t.find("AXTextField", Some("PIN")).unwrap().value, None);
        assert!(!format!("{t:?}").contains("hunter2"));
        let append = |id: &str| p.act("Login", &Action::AppendText(ElementId(id.into()), "x".into()));
        assert_eq!(append("0.1").unwrap_err(), ErrorCode::Unsupported, "no typing into it");
        assert_eq!(append("0.2").unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(p.a11y.item(&("bus".into(), "/3".into())).unwrap().text.as_deref(), Some("hunter2"), "unchanged");
        assert!(append("0.0").unwrap().verified, "an ordinary field still takes text");
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = Arc::clone(&got);
        let _sub = p.subscribe("Login", Arc::new(move |e| g.lock().unwrap().push(e))).unwrap();
        p.a11y.fire("object:text-changed:insert", 0, 3); // the password field
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].value, None, "an edit of it is reported without its text");
        assert!(!format!("{got:?}").contains("hunter2"));
    }

    /// GTK3 after a scroll: the viewport loses SHOWING and its position while the rows inside it are in view.
    #[test]
    fn a_scrolled_gtk3_viewport_that_is_not_showing_is_looked_through() {
        let mut items = vec![
            Item { name: "G3".into(), role: "application".into(), children: vec![1], ..Default::default() },
            at(item("Win", "frame", &[2]), 0, 0, 800, 600),
            at(item("Pane", "scroll pane", &[3]), 0, 100, 400, 100),
            Item { states: bits(&[STATE_ACTIVE]), ..item("", "viewport", &[4]) }, // not showing, no position
            at(item("Items", "list box", &[]), 0, -4000, 400, 6000),
        ];
        let rows: Vec<usize> = (5..5 + 12).collect();
        items[4].children = rows.clone();
        for (n, _) in rows.iter().enumerate() {
            // rows 0..2 above the pane, 3 and 4 in it, the rest below
            let y = 100 + (n as i32 - 3) * 25;
            let mut r = at(item(&format!("Row {n}"), "list item", &[]), 0, y, 400, 20);
            if !(3..=4).contains(&n) { r.states = bits(&[STATE_ACTIVE]); } // GTK3 also unmaps the ones out of view
            items.push(r);
        }
        let p = AtspiPlatform::new(Mock::new(items, vec![0]));
        let t = p.tree_view("G3", false).unwrap();
        let all = titles(&t);
        assert!(all.iter().any(|x| x == "Row 3") && all.iter().any(|x| x == "Row 4"), "the rows in view survive a viewport that is not showing: {}", t.render());
        assert!(!all.iter().any(|x| x == "Row 0" || x == "Row 9"), "{all:?}");
        assert_eq!(t.find("AXList", Some("Items")).unwrap().collapsed, 10, "the other ten are counted: {}", t.render());
        // an ordinary hidden group is still hidden
        let mut items = vec![
            Item { name: "G3".into(), role: "application".into(), children: vec![1], ..Default::default() },
            at(item("Win", "frame", &[2]), 0, 0, 800, 600),
            Item { states: bits(&[STATE_ACTIVE]), ..item("Hidden", "panel", &[]) },
        ];
        items.truncate(3);
        assert!(titles(&AtspiPlatform::new(Mock::new(items, vec![0])).tree_view("G3", false).unwrap()).iter().all(|x| x != "Hidden"));
    }

    /// GTK4 answers screen coordinates with 0,0 for every element and window coordinates correctly (seen in CI).
    fn gtk4_like(screen_is_real: bool) -> AtspiPlatform<Mock> {
        let both = |mut it: Item, win: Bounds| {
            it.window_extents = Some(win);
            // screen: 0,0 for all (GTK4), or the window's own place plus the window position (a window at the corner of the screen)
            it.extents = Some(if screen_is_real { Bounds::new(win.x, win.y, win.w, win.h) } else { Bounds::new(0, 0, win.w, win.h) });
            it
        };
        let mut items = vec![
            Item { name: "G4".into(), role: "application".into(), children: vec![1], ..Default::default() },
            both(item("Win", "frame", &[2, 3, 4]), Bounds::new(0, 0, 560, 760)),
            both(item("Name", "text", &[]), Bounds::new(0, 0, 560, 34)),
            both(item("Save", "button", &[]), Bounds::new(0, 40, 560, 34)),
            both(item("Pane", "scroll pane", &[5]), Bounds::new(0, 222, 560, 150)),
            both(item("Items", "list", &[]), Bounds::new(0, 222, 560, 6000)),
        ];
        let rows: Vec<usize> = (6..6 + 30).collect();
        items[5].children = rows.clone();
        for n in 0..30 {
            items.push(both(item(&format!("Row {n}"), "list item", &[]), Bounds::new(0, 222 + 20 * n, 560, 20)));
        }
        AtspiPlatform::new(Mock::new(items, vec![0]))
    }

    #[test]
    fn in_a_toolkit_that_puts_everything_at_0_0_on_screen_rows_fold_by_their_place_in_the_window_and_no_bounds_are_offered() {
        let p = gtk4_like(false);
        let t = p.tree_view("G4", false).unwrap();
        let all = titles(&t);
        // the pane shows y 222..372: rows 0 to 7 (row 7 starts at 362); the other 22 are counted
        for n in 0..=7 { assert!(all.iter().any(|x| *x == format!("Row {n}")), "Row {n}: {}", t.render()); }
        assert!(!all.iter().any(|x| x == "Row 8" || x == "Row 29"), "{}", t.render());
        assert_eq!(t.find("AXList", Some("Items")).unwrap().collapsed, 22);
        // a bounds of 0,0 would send a click by position to the corner of the screen
        for n in [&t, t.find("AXWindow", Some("Win")).unwrap(), t.find("AXButton", Some("Save")).unwrap(), t.find("AXGroup", Some("Row 0")).unwrap()] {
            assert_eq!(n.bounds, None, "{}", n.title);
        }
        // ids are the real positions
        assert_eq!(t.find("AXGroup", Some("Row 1")).unwrap().id, "0.2.0.1");
        // the full view has them all and the same missing bounds
        let full = p.tree("G4").unwrap();
        assert_eq!(titles(&full).iter().filter(|x| x.starts_with("Row ")).count(), 30);
        assert_eq!(full.find("AXButton", Some("Save")).unwrap().bounds, None);
    }

    #[test]
    fn a_window_in_the_corner_of_the_screen_with_real_positions_keeps_its_bounds() {
        let t = gtk4_like(true).tree_view("G4", false).unwrap();
        assert_eq!(t.find("AXButton", Some("Save")).unwrap().bounds, Some(Bounds::new(0, 40, 560, 34)));
        assert_eq!(t.find("AXWindow", Some("Win")).unwrap().bounds, Some(Bounds::new(0, 0, 560, 760)));
        assert_eq!(t.find("AXList", Some("Items")).unwrap().collapsed, 22, "folds the same way");
    }

    #[test]
    fn pruning_saves_the_node_budget_and_the_budget_still_cuts_what_is_in_view() {
        // a window holding MAX_NODES + 100 labels below the screen, then 5 in view
        let mut items = vec![Item { name: "Big".into(), role: "application".into(), children: vec![1], ..Default::default() }];
        let n = MAX_NODES + 100;
        let kids: Vec<usize> = (2..2 + n + 5).collect();
        items.push(at(item("Win", "frame", &kids), 0, 0, 800, 600));
        for i in 0..n { items.push(at(item(&format!("off{i}"), "label", &[]), 0, 1000 + i as i32, 50, 10)); }
        for i in 0..5 { items.push(at(item(&format!("on{i}"), "label", &[]), 0, 10 * i, 50, 10)); }
        let p = AtspiPlatform::new(Mock::new(items, vec![0]));
        let compact = p.tree_view("Big", false).unwrap();
        let win = &compact.children[0];
        assert_eq!(win.children.len(), 5, "the five in view were all read: off-screen nodes cost no budget");
        assert_eq!(win.collapsed, n);
        // the full view has no pruning, so the budget cuts it as it always did
        let full = p.tree("Big").unwrap();
        assert_eq!(full.count(), MAX_NODES, "budget unchanged");
        assert!(full.children[0].collapsed > 0, "and the cut is not silent");
    }

    #[test]
    fn geometry_costs_one_extents_call_per_element_read_and_none_for_what_is_not_showing() {
        let p = geo();
        p.a11y.items.lock().unwrap()[10].states = bits(&[STATE_ACTIVE]); // "Unplaced": a known state set, without SHOWING
        let calls = || p.a11y.extents_calls.load(std::sync::atomic::Ordering::Relaxed);
        let t = p.tree("Geo").unwrap();
        // every node that was read (the application included), exactly once; the hidden one never asked
        assert_eq!(calls(), t.count());
        assert!(t.find("AXStaticText", Some("Unplaced")).is_none());
        // the compact view also asks about each node it then skips as scrolled out, and about nothing below it
        let before = calls();
        let c = p.tree_view("Geo", false).unwrap();
        let skipped = c.find("AXWindow", Some("Win")).unwrap().collapsed + c.find("AXList", None).unwrap().collapsed;
        assert_eq!(calls() - before, c.count() + skipped);
    }

    #[test]
    fn a_deep_or_huge_tree_is_cut_off_safely() {
        // a chain 30 deep: only MAX_DEPTH levels are read
        let mut items = vec![Item { name: "Deep".into(), role: "application".into(), children: vec![1], ..Default::default() }];
        for i in 1..=30 { items.push(item(&format!("n{i}"), "panel", &[])); }
        for i in 1..30 { items.get_mut(i).unwrap().children = vec![i + 1]; }
        let p = AtspiPlatform::new(Mock::new(items, vec![0]));
        let t = p.tree("Deep").unwrap();
        let mut depth = 0;
        let mut n = &t;
        while let Some(c) = n.children.first() { n = c; depth += 1; }
        assert_eq!(depth, MAX_DEPTH + 1 - 1, "stopped at the depth limit");
        assert_eq!(n.collapsed, 1, "and the last node says something is below it, so the cut is not silent");
        assert_eq!(t.collapsed, 0, "nodes that were fully read say nothing");
    }

    /// Electron (seen in CI): window -> ten panels -> document -> table -> row -> cells put the cells at depth 15.
    #[test]
    fn the_cells_of_a_table_under_chromiums_wrapper_panels_are_read() {
        let mut items = vec![Item { name: "Web".into(), role: "application".into(), children: vec![1], ..Default::default() }];
        items.push(item("fixture", "frame", &[2]));
        for i in 2..=11 { items.push(item("", "panel", &[i + 1])); } // ten wrappers: items 2..=11
        items.push(item("page", "document web", &[13]));
        items.push(item("Table", "table", &[14]));
        items.push(item("", "table row", &[15, 16]));
        items.push(item("Row 0", "table cell", &[]));
        items.push(item("Value 0", "table cell", &[]));
        let t = AtspiPlatform::new(Mock::new(items, vec![0])).tree("Web").unwrap();
        assert!(t.find("AXGroup", Some("Value 0")).is_some(), "{}", t.render());
        assert_eq!(t.render().matches("hidden").count(), 0, "{}", t.render());
    }

    /// Chromium puts an unnamed `panel` between a table and its rows; a row there that is not showing is still a row out of view.
    #[test]
    fn rows_under_a_row_group_that_are_not_showing_are_counted_too() {
        let hidden = |name: &str| Item { states: bits(&[STATE_ACTIVE]), ..item(name, "table row", &[]) };
        let items = vec![
            Item { name: "Web".into(), role: "application".into(), children: vec![1], ..Default::default() },
            item("fixture", "frame", &[2]),
            item("Table", "table", &[3]),
            item("", "panel", &[4, 5, 6, 7]),
            item("r0", "table row", &[]),
            item("r1", "table row", &[]),
            hidden("r2"),
            hidden("r3"),
        ];
        let p = AtspiPlatform::new(Mock::new(items, vec![0]));
        let t = p.tree_view("Web", false).unwrap();
        assert_eq!(t.find("AXGroup", None).map(|_| ()), Some(()));
        let group = t.find("AXTable", Some("Table")).unwrap().children.first().unwrap();
        assert_eq!((group.children.len(), group.collapsed), (2, 2), "{}", t.render());
        assert_eq!(p.tree("Web").unwrap().render().matches("hidden").count(), 0, "the full view says nothing");
    }

    fn tree_with_n_elements(total: usize) -> Mock {
        assert!(total >= 5);
        let child_count = total - 2;
        let kids: Vec<usize> = (2..2 + child_count).collect();
        let acc = vec!["Accessible".to_string()];
        let mut items = vec![
            Item { name: "Big".into(), role: "application".into(), ifaces: acc.clone(), children: vec![1], ..Default::default() },
            Item { ifaces: acc.clone(), ..item("Win", "frame", &kids) },
        ];
        for i in 0..child_count {
            let it = match i % 5 {
                0 => Item {
                    states: bits(&[STATE_SHOWING, STATE_CHECKED]),
                    ifaces: acc.clone(),
                    ..item(&format!("chk{i}"), "check box", &[])
                },
                1 => Item {
                    states: bits(&[STATE_SHOWING, STATE_EDITABLE]),
                    ifaces: vec!["Accessible".into(), "Text".into()],
                    text: Some("not-a-secret".into()),
                    ..item(&format!("pw{i}"), "password text", &[])
                },
                2 if i % 10 == 2 => Item {
                    states: bits(&[]),
                    ifaces: acc.clone(),
                    ..item(&format!("hidden{i}"), "label", &[])
                },
                _ => Item { ifaces: acc.clone(), ..item(&format!("btn{i}"), "push button", &[]) },
            };
            items.push(it);
        }
        Mock::new(items, vec![0])
    }

    #[test]
    fn cached_tree_read_uses_constant_bus_calls_for_300_elements() {
        let small = AtspiPlatform::new(tree_with_n_elements(30));
        let small_tree = small.tree("Big").unwrap();
        let small_calls = small.a11y.calls();

        let big = AtspiPlatform::new(tree_with_n_elements(300));
        let big_tree = big.tree("Big").unwrap();
        let big_calls = big.a11y.calls();

        assert!(big_calls <= 10, "expected <= 10 bus calls for 300 elements, got {big_calls}");
        assert_eq!(small_calls, big_calls, "call count must not grow with node count");
        assert_eq!(big.platform_calls(), Some(big_calls as u64), "Platform::platform_calls reflects bus calls");
        assert_eq!(small.platform_calls(), Some(small_calls as u64));
        assert!(big_tree.count() > 250);
        assert!(big_tree.find("AXTextField", Some("pw1")).unwrap().value.is_none());
        assert!(small_tree.find("AXTextField", Some("pw1")).unwrap().value.is_none());

        let mut uncached_mock = tree_with_n_elements(300);
        uncached_mock.fail_cache = true;
        let uncached = AtspiPlatform::new(uncached_mock);
        let fallback_tree = uncached.tree("Big").unwrap();
        let uncached_calls = uncached.a11y.calls();
        assert!(uncached_calls > 1000, "uncached path makes O(nodes) calls ({uncached_calls})");
        assert_eq!(big_tree, fallback_tree, "cached and uncached trees must match");
    }

    #[test]
    fn a_cache_that_names_another_bus_is_not_believed_and_a_huge_one_is_refused() {
        // items from another bus name are dropped, the cache is then incomplete and the per-node path reads the tree
        let mut foreign = tree_with_n_elements(60);
        foreign.foreign_cache_after = Some(5);
        let p = AtspiPlatform::new(foreign);
        let t = p.tree("Big").unwrap();
        let plain = AtspiPlatform::new({ let mut m = tree_with_n_elements(60); m.fail_cache = true; m }).tree("Big").unwrap();
        assert_eq!(t, plain, "the same tree as the uncached read");
        assert!(t.find("AXTextField", Some("pw1")).unwrap().value.is_none());
        assert!(p.a11y.calls() > 100, "it fell back to reading node by node ({})", p.a11y.calls());
        // a cache larger than the limit is refused outright
        let big = AtspiPlatform::new(tree_with_n_elements(MAX_CACHE_ITEMS + 50));
        let calls_before = big.a11y.calls();
        let tree = big.tree("Big").unwrap();
        assert!(big.a11y.calls() - calls_before > 1000, "past the limit the per-node path is used");
        assert!(tree.count() <= MAX_NODES + 1);
    }

    fn assert_equivalent_trees(make: impl Fn() -> Mock, app_name: &str) {
        let cached = AtspiPlatform::new(make());
        let mut no_cache = make();
        no_cache.fail_cache = true;
        let uncached = AtspiPlatform::new(no_cache);
        let mut partial_cache = make();
        partial_cache.partial_cache_limit = Some(4);
        let partial = AtspiPlatform::new(partial_cache);

        for menus in [false, true] {
            let tc = cached.tree_view(app_name, menus).unwrap();
            let tu = uncached.tree_view(app_name, menus).unwrap();
            let tp = partial.tree_view(app_name, menus).unwrap();
            assert_eq!(tc, tu, "cached vs uncached (menus={menus})");
            assert_eq!(tp, tu, "partial cache fallback vs uncached (menus={menus})");
            assert!(tc.find("AXTextField", Some("Password")).is_none_or(|n| n.value.is_none()));
            assert!(tp.find("AXTextField", Some("Password")).is_none_or(|n| n.value.is_none()));
        }
        assert_eq!(cached.tree(app_name).unwrap(), uncached.tree(app_name).unwrap());
        assert_eq!(partial.tree(app_name).unwrap(), uncached.tree(app_name).unwrap());
    }

    #[test]
    fn cached_and_fallback_paths_produce_identical_trees() {
        assert_equivalent_trees(app, "Gedit");
        assert_equivalent_trees(|| {
            let label = |name: &str, y: i32| at(item(name, "label", &[]), 10, y, 100, 20);
            let items = vec![
                Item { name: "Geo".into(), role: "application".into(), children: vec![1, 11], ..Default::default() },
                at(item("Win", "frame", &[2, 8, 9, 10]), 0, 0, 800, 600),
                at(item("Files", "scroll pane", &[3]), 0, 100, 400, 200),
                at(item("List", "list", &[4, 5, 6, 7]), 0, -1000, 400, 5000),
                label("in view", 110),
                label("in view too", 250),
                label("below", 400),
                label("above", -500),
                label("Footer", 560),
                label("Beyond", 900),
                item("Unplaced", "label", &[]),
                at(item("Far", "frame", &[]), 5000, 5000, 300, 300),
            ];
            Mock::new(items, vec![0])
        }, "Geo");
        assert_equivalent_trees(|| {
            let mut items = vec![Item { name: "Deep".into(), role: "application".into(), children: vec![1], ..Default::default() }];
            for i in 1..=30 { items.push(item(&format!("n{i}"), "panel", &[])); }
            for i in 1..30 { items.get_mut(i).unwrap().children = vec![i + 1]; }
            Mock::new(items, vec![0])
        }, "Deep");
        assert_equivalent_trees(|| {
            let mut items = vec![
                Item { name: "Rich".into(), role: "application".into(), children: vec![1], ..Default::default() },
                item("Main", "frame", &[2, 3, 4, 5, 6]),
                Item { states: bits(&[STATE_SHOWING, STATE_CHECKED]), ..item("Agree", "check box", &[]) },
                Item { states: bits(&[STATE_SHOWING, STATE_EDITABLE]), ifaces: vec!["Text".into()], text: Some("hello".into()), ..item("Input", "entry", &[]) },
                Item { states: bits(&[STATE_SHOWING, STATE_EDITABLE]), ifaces: vec!["Text".into()], text: Some("visible-text-1".into()), ..item("Hidden", "password text", &[]) },
                Item { states: bits(&[]), children: vec![7], ..item("HiddenPanel", "panel", &[7]) },
                item("VisibleLeaf", "label", &[]),
                item("HiddenChild", "label", &[]),
            ];
            // also include a checkbox unchecked
            items[1].children.push(8);
            items.push(item("OptOut", "toggle button", &[]));
            Mock::new(items, vec![0])
        }, "Rich");
        assert_equivalent_trees(|| tree_with_n_elements(MAX_NODES + 50), "Big");
    }

    // ---- F5: what the hub may call without its lock

    #[test]
    fn a_bus_that_may_be_called_from_several_threads_gives_the_hub_a_handle_that_answers_as_the_platform_does() {
        use deskhand_core::Capability;
        let p = platform();
        let live = p.live_source().expect("a handle for a bus that says it is safe");
        assert_eq!(format!("{:?}", live.tree_view("Gedit", false).unwrap()), format!("{:?}", p.tree_view("Gedit", false).unwrap()));
        assert!(live.can_act("Gedit") && !live.can_quit("Gedit") && !live.can_type_secret("Gedit"), "no quit and no typed secret here: those stay under the lock, refused at once");
        assert!(live.can_capability(&Capability::Windows { app: "Gedit".into() }) && !live.can_capability(&Capability::ClipboardRead));
        let before = p.platform_calls().unwrap();
        live.tree_view("Gedit", false).unwrap();
        assert!(p.platform_calls().unwrap() > before, "the call made through the handle is the platform's call");
    }

    #[test]
    fn what_goes_to_the_window_in_front_uses_the_front_and_what_is_an_elements_own_does_not() {
        use deskhand_core::{ElementId, Verb, WindowOp};
        let live = platform().live_source().unwrap();
        let el = || ElementId("1".into());
        for a in [Action::Key("return".into()), Action::TypeText("x".into()), Action::Activate, Action::Launch { activate: true }, Action::Quit, Action::Perform(el(), Verb::Focus), Action::Window { id: String::new(), title: None, op: WindowOp::Raise }] {
            assert!(live.uses_front("Gedit", &a), "{a:?} goes to whatever is in front");
        }
        for a in [Action::Click(el()), Action::AppendText(el(), "x".into()), Action::SetValue(el(), "x".into()), Action::Perform(el(), Verb::Increment), Action::Undo] {
            assert!(!live.uses_front("Gedit", &a), "{a:?} is the element's own");
        }
    }

    #[test]
    fn an_action_that_returns_closes_its_own_focus_window_and_not_another_actions() {
        // actions on different apps are in the platform together (F5): the one that returns first must not end the other's window
        let p = platform();
        assert!(p.focus_supported(), "the mock is an X11 session");
        p.focus_begin("Gedit", 1, Some("Other"));
        p.focus_begin("Other", 2, Some("Gedit"));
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
            Item { name: "BigList".into(), role: "application".into(), ifaces: vec!["Accessible".into()], children: vec![1], ..Default::default() },
            at(Item { ifaces: vec!["Accessible".into(), "Component".into()], ..item("Win", "frame", &[2]) }, 0, 0, 800, 600),
            at(Item { ifaces: vec!["Accessible".into(), "Component".into()], ..item("Pane", "scroll pane", &[3]) }, pane.x, pane.y, pane.w, pane.h),
            at(Item { ifaces: vec!["Accessible".into(), "Component".into()], ..item("Items", "list box", &[]) }, 0, 100, 400, (total as i32) * 20),
        ];
        let header_idx = 4;
        items.push(Item {
            states: bits(&[STATE_ACTIVE]), // scrolled out, yet still kept because it is the header
            ifaces: vec!["Accessible".into(), "Component".into()],
            ..at(item("Header", "header", &[]), 0, -40, 400, 20)
        });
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
            let st = if in_view { bits(&[STATE_SHOWING, STATE_ACTIVE]) } else { bits(&[STATE_ACTIVE]) };
            let idx = items.len();
            items.push(Item {
                states: st,
                ifaces: vec!["Accessible".into(), "Component".into()],
                ..at(item(&format!("Row {i}"), "list item", &[]), 0, y, 400, 20)
            });
            kids.push(idx);
        }
        if header_at_end {
            kids.push(header_idx);
        }
        items[3].children = kids;
        Mock::new(items, vec![0])
    }

    #[test]
    fn visible_children_rule_matches_macos_semantics() {
        assert_eq!(visible_children(500, &[], &[0]), None, "empty visible falls back");
        assert_eq!(visible_children(30, &(0..30).collect::<Vec<_>>(), &[]), None, "all visible falls back");
        let vis: Vec<usize> = (100..140).collect();
        let (keep, hidden) = visible_children(5_003, &vis, &[5_002]).unwrap();
        assert_eq!(keep.len(), 41);
        assert_eq!((keep.first(), keep.last()), (Some(&100), Some(&5_002)));
        assert_eq!(hidden, 5_003 - 41);
        // out-of-range indices are ignored and duplicates deduped
        let (keep, hidden) = visible_children(50, &[3, 4, 4, 99], &[3, 60]).unwrap();
        assert_eq!((keep, hidden), (vec![3, 4], 48));
        // header + visible covering everything skips nothing -> None
        assert_eq!(visible_children(25, &(1..25).collect::<Vec<_>>(), &[0]), None);
    }

    #[test]
    fn visible_rows_and_header_are_kept_with_real_ids_and_hidden_count_on_linux() {
        for header_at_end in [false, true] {
            let cached_p = AtspiPlatform::new(long_list_mock(300, 100, 10, header_at_end));
            let mut no_cache = long_list_mock(300, 100, 10, header_at_end);
            no_cache.fail_cache = true;
            let uncached_p = AtspiPlatform::new(no_cache);

            let compact = cached_p.tree_view("BigList", false).unwrap();
            let fallback = uncached_p.tree_view("BigList", false).unwrap();
            assert_eq!(compact, fallback, "cached and uncached folded trees must match (header_at_end={header_at_end})");

            let list = compact.find("AXList", Some("Items")).unwrap();
            assert_eq!(list.children.len(), 11, "10 visible rows + header");
            assert_eq!(list.collapsed, 290, "300 rows + 1 header - 11 kept");
            assert_eq!(list.note.as_deref(), Some(deskhand_core::VISIBLE_ROWS_NOTE));

            let row_offset = if header_at_end { 0 } else { 1 };
            let header_pos = if header_at_end { 300 } else { 0 };
            assert_eq!(list.find("AXStaticText", Some("Header")).unwrap().id, format!("0.0.0.{header_pos}"));
            assert_eq!(list.find("AXGroup", Some("Row 100")).unwrap().id, format!("0.0.0.{}", 100 + row_offset));
            assert_eq!(list.find("AXGroup", Some("Row 109")).unwrap().id, format!("0.0.0.{}", 109 + row_offset));
            assert!(list.find("AXGroup", Some("Row 0")).is_none());
            assert!(list.find("AXGroup", Some("Row 299")).is_none());
            assert!(compact.find_by_id(&format!("0.0.0.{}", 105 + row_offset)).unwrap().title == "Row 105");
        }

        // Scrolled to the end of a 5,000-row list
        let end_p = AtspiPlatform::new(long_list_mock(5_000, 4_990, 10, false));
        let end_tree = end_p.tree_view("BigList", false).unwrap();
        let list = end_tree.find("AXList", Some("Items")).unwrap();
        assert_eq!(list.children.len(), 11);
        assert_eq!(list.collapsed, 4_990);
        assert_eq!(list.note.as_deref(), Some(deskhand_core::VISIBLE_ROWS_NOTE));
        assert_eq!(list.find("AXStaticText", Some("Header")).unwrap().id, "0.0.0.0");
        assert_eq!(list.find("AXGroup", Some("Row 4999")).unwrap().id, "0.0.0.5000");

        // Short list (<= 20 rows) does not attach VISIBLE_ROWS_NOTE even if scrolled out
        let short_p = AtspiPlatform::new(long_list_mock(15, 0, 15, false));
        let short_list = short_p.tree_view("BigList", false).unwrap();
        assert_eq!(short_list.find("AXList", Some("Items")).unwrap().collapsed, 6, "5 rows + header outside the 200px pane");
        assert!(short_list.find("AXList", Some("Items")).unwrap().note.is_none());

        // When no non-header row is visible, a lone header is not kept (matches macOS visible_children)
        let none_vis = AtspiPlatform::new(long_list_mock(50, 100, 0, false));
        let mut none_uncached_m = long_list_mock(50, 100, 0, false);
        none_uncached_m.fail_cache = true;
        let none_uncached = AtspiPlatform::new(none_uncached_m);
        assert_eq!(none_vis.tree_view("BigList", false).unwrap(), none_uncached.tree_view("BigList", false).unwrap());
    }

    #[test]
    fn platform_calls_scale_sublinearly_for_300_1000_5000_row_lists() {
        let mut cached_counts = Vec::new();
        let mut uncached_counts = Vec::new();
        for n in [300, 1_000, 5_000] {
            let p = AtspiPlatform::new(long_list_mock(n, 0, 10, false));
            let t = p.tree_view("BigList", false).unwrap();
            let calls = p.platform_calls().unwrap();
            assert_eq!(calls, p.a11y.calls() as u64, "platform_calls tracks mock bus calls at n={n}");
            assert_eq!(t.find("AXList", Some("Items")).unwrap().children.len(), 11);
            assert_eq!(t.find("AXList", Some("Items")).unwrap().collapsed, n - 10);
            cached_counts.push(calls);

            let mut um = long_list_mock(n, 0, 10, false);
            um.fail_cache = true;
            let up = AtspiPlatform::new(um);
            let _ = up.tree_view("BigList", false).unwrap();
            uncached_counts.push(up.platform_calls().unwrap());
        }
        assert!(cached_counts[2] <= 30, "cached calls at 5,000 rows stayed tiny: {cached_counts:?}");
        assert_eq!(cached_counts[0], cached_counts[1], "300 vs 1,000 rows must be flat: {cached_counts:?}");
        assert_eq!(cached_counts[1], cached_counts[2], "1,000 vs 5,000 rows must be flat: {cached_counts:?}");
        assert!(uncached_counts[2] > uncached_counts[1] * 3, "uncached calls scale linearly: {uncached_counts:?}");
        assert!(cached_counts[2] * 100 < uncached_counts[2], "cache cuts 5,000-row calls by >100x: {cached_counts:?} vs {uncached_counts:?}");
    }

    #[test]
    fn use_cache_false_bypasses_cache_items() {
        struct NoCache(Mock);
        impl A11y for NoCache {
            fn use_cache(&self) -> bool { false }
            fn applications(&self) -> Result<Vec<El>, ErrorCode> { self.0.applications() }
            fn cache_items(&self, _: &El) -> Result<Vec<CachedItem>, ErrorCode> { panic!("cache_items must not be called when use_cache() is false") }
            fn name(&self, el: &El) -> Option<String> { self.0.name(el) }
            fn role_name(&self, el: &El) -> Option<String> { self.0.role_name(el) }
            fn states(&self, el: &El) -> Vec<u32> { self.0.states(el) }
            fn interfaces(&self, el: &El) -> Vec<String> { self.0.interfaces(el) }
            fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode> { self.0.children(el) }
            fn text(&self, el: &El) -> Option<String> { self.0.text(el) }
            fn char_count(&self, el: &El) -> Option<i32> { self.0.char_count(el) }
            fn insert_text(&self, el: &El, at: i32, text: &str) -> Result<bool, ErrorCode> { self.0.insert_text(el, at, text) }
            fn do_action(&self, el: &El, index: i32) -> Result<bool, ErrorCode> { self.0.do_action(el, index) }
            fn bounds(&self, el: &El) -> Option<Bounds> { self.0.bounds(el) }
            fn diagnostics(&self) -> Vec<Check> { vec![] }
        }
        let p = AtspiPlatform::new(NoCache(app()));
        assert!(p.tree_view("Gedit", false).is_ok());
    }

    #[test]
    fn row_headers_are_not_kept_when_scrolled_out() {
        let mut items = vec![
            Item { name: "QtTable".into(), role: "application".into(), ifaces: vec!["Accessible".into()], children: vec![1], ..Default::default() },
            at(Item { ifaces: vec!["Accessible".into(), "Component".into()], ..item("Win", "frame", &[2]) }, 0, 0, 800, 600),
            at(Item { ifaces: vec!["Accessible".into(), "Component".into()], ..item("Table", "table", &[]) }, 0, 100, 400, 200),
        ];
        let mut kids = Vec::new();
        // 1 column header (kept) + 25 rows + 25 row headers (off-screen, must be pruned)
        items.push(Item { states: bits(&[STATE_ACTIVE]), ifaces: vec!["Accessible".into(), "Component".into()], ..at(item("Col", "column header", &[]), 0, -40, 200, 20) });
        kids.push(3);
        for i in 0..25 {
            let in_view = i < 5;
            let st = if in_view { bits(&[STATE_SHOWING, STATE_ACTIVE]) } else { bits(&[STATE_ACTIVE]) };
            let y = if in_view { 120 + i * 20 } else { 2000 };
            let rh = items.len();
            items.push(Item { states: st.clone(), ifaces: vec!["Accessible".into(), "Component".into()], ..at(item(&format!("{i}"), "row header", &[]), 0, y, 40, 20) });
            kids.push(rh);
            let r = items.len();
            items.push(Item { states: st, ifaces: vec!["Accessible".into(), "Component".into()], ..at(item(&format!("Row {i}"), "table row", &[]), 40, y, 360, 20) });
            kids.push(r);
        }
        items[2].children = kids;
        let p = AtspiPlatform::new(Mock::new(items, vec![0]));
        let t = p.tree_view("QtTable", false).unwrap();
        let table = t.find("AXTable", Some("Table")).unwrap();
        assert!(table.find("AXGroup", Some("Col")).is_some(), "column header kept");
        assert!(table.find("AXGroup", Some("24")).is_none(), "off-screen row header pruned");
        assert_eq!(table.children.len(), 11, "1 column header + 5 visible row headers + 5 visible rows");
        assert_eq!(table.collapsed, 40, "20 hidden rows + 20 hidden row headers");
    }

    #[test]
    fn electron_row_group_attaches_visible_rows_note_and_gtk4_skips_screen_bounds() {
        // Electron <tbody> panel between AXTable and >20 rows gets VISIBLE_ROWS_NOTE when rows are hidden.
        let mut items = vec![
            Item { name: "Web".into(), role: "application".into(), children: vec![1], ..Default::default() },
            item("fixture", "frame", &[2]),
            item("Table", "table", &[3]),
            item("", "panel", &[]),
        ];
        for i in 0..25 {
            let idx = items.len();
            let st = if i < 3 { bits(&[STATE_SHOWING]) } else { bits(&[STATE_ACTIVE]) };
            items.push(Item { states: st, ..item(&format!("r{i}"), "table row", &[]) });
            items[3].children.push(idx);
        }
        let mut m = Mock::new(items, vec![0]);
        m.fail_cache = true;
        let t = AtspiPlatform::new(m).tree_view("Web", false).unwrap();
        let group = t.find("AXTable", Some("Table")).unwrap().children.first().unwrap();
        assert_eq!((group.children.len(), group.collapsed), (3, 22));
        assert_eq!(group.note.as_deref(), Some(deskhand_core::VISIBLE_ROWS_NOTE));

        // In window-relative mode (GTK4), bounds() is not called for elements below the window.
        let p = gtk4_like(false);
        let _ = p.tree_view("G4", false).unwrap();
        let ext = p.a11y.extents_calls.load(std::sync::atomic::Ordering::Relaxed);
        // Only the window itself + the initial probe in positions_are_window_relative (<= 3), never per-row.
        assert!(ext <= 5, "expected screen bounds() to be skipped in window-relative mode, got {ext}");
    }

    // ---- dialog scoping (R2.2): a modal dialog, alert or file chooser narrows the compact read to itself ----

    /// 0 app -> [1 frame "Doc" -> [2 "Bold", 3 group -> [4 "Italic"]], 5 <dialog role> "Confirm" -> [6 label, 7 "OK"]]
    fn with_dialog(role: &str, dialog_states: &[u32]) -> AtspiPlatform<Mock> {
        let items = vec![
            Item { name: "Gedit".into(), role: "application".into(), children: vec![1, 5], ..Default::default() },
            item("Doc", "frame", &[2, 3]),
            item("Bold", "push button", &[]),
            item("", "panel", &[4]),
            item("Italic", "push button", &[]),
            Item { states: bits(dialog_states), ..item("Confirm", role, &[6, 7]) },
            item("Discard changes?", "label", &[]),
            item("OK", "push button", &[]),
        ];
        AtspiPlatform::new(Mock::new(items, vec![0]))
    }
    const MODAL: u32 = crate::roles::STATE_MODAL;

    #[test]
    fn a_modal_dialog_alert_or_file_chooser_is_marked_modal_and_stays_a_window() {
        for role in ["dialog", "alert", "file chooser", "color chooser", "font chooser"] {
            let t = with_dialog(role, &[STATE_SHOWING, MODAL]).tree("Gedit").unwrap();
            let d = t.find("AXWindow", Some("Confirm")).unwrap_or_else(|| panic!("{role} is a window: {}", t.render()));
            assert!(d.modal, "{role}");
            assert!(!t.find("AXWindow", Some("Doc")).unwrap().modal, "the main window is not");
        }
    }

    #[test]
    fn a_dialog_that_is_not_modal_is_not_marked_and_nothing_is_scoped() {
        let p = with_dialog("dialog", &[STATE_SHOWING]);
        let t = p.tree("Gedit").unwrap();
        assert!(!t.find("AXWindow", Some("Confirm")).unwrap().modal);
        let compact = p.tree_view("Gedit", false).unwrap();
        assert!(compact.find("AXButton", Some("Bold")).is_some(), "the window under it can still be used, so it is listed");
        assert!(compact.dialog_scoped().is_none());
    }

    #[test]
    fn a_top_level_window_that_is_modal_is_scoped_even_when_the_toolkit_calls_it_a_window() {
        // GTK4's plain modal Gtk.Window is a "window", not a "dialog"
        for role in ["frame", "window"] {
            let t = with_dialog(role, &[STATE_SHOWING, MODAL]).tree("Gedit").unwrap();
            assert!(t.find("AXWindow", Some("Confirm")).unwrap().modal, "{role}");
            assert_eq!(t.dialog_scoped().unwrap().children[0].title, "Confirm");
        }
    }

    #[test]
    fn an_app_that_shows_a_web_page_does_not_scope_to_a_dialog_so_its_menus_and_windows_stay_listed() {
        // Electron as seen in CI: <dialog>.showModal() arrives as a top-level `dialog` with MODAL, beside the page window,
        // a native menu bar and another window; the page's document is in the first window
        let items = vec![
            Item { name: "Web".into(), role: "application".into(), children: vec![1, 2, 6, 7], ..Default::default() },
            item("fixture", "frame", &[3]),
            item("", "menu bar", &[]),
            item("", "panel", &[4]),
            item("page", "document web", &[5]),
            item("Save", "push button", &[]),
            Item { states: bits(&[STATE_SHOWING, MODAL]), ..item("Confirm", "dialog", &[8]) },
            item("Other", "frame", &[]),
            item("OK", "push button", &[]),
        ];
        let t = AtspiPlatform::new(Mock::new(items, vec![0])).tree("Web").unwrap();
        let d = t.find("AXWindow", Some("Confirm")).expect("the dialog is still read");
        assert!(!d.modal, "it is taken for the page's");
        assert!(t.dialog_scoped().is_none(), "so the compact read is not narrowed to it");
        assert!(t.find("AXButton", Some("Save")).is_some() && t.find("AXMenuBar", None).is_some() && t.find("AXWindow", Some("Other")).is_some());
    }

    #[test]
    fn an_app_with_no_web_page_scopes_as_before() {
        let items = vec![
            Item { name: "App".into(), role: "application".into(), children: vec![1, 3], ..Default::default() },
            item("fixture", "frame", &[2]),
            item("Save", "push button", &[]),
            Item { states: bits(&[STATE_SHOWING, MODAL]), ..item("Open file", "file chooser", &[]) },
        ];
        let t = AtspiPlatform::new(Mock::new(items, vec![0])).tree("App").unwrap();
        assert_eq!(t.dialog_scoped().unwrap().children[0].title, "Open file");
    }

    #[test]
    fn a_window_below_the_top_level_that_is_marked_modal_is_not_scoped() {
        // 0 app -> 1 frame -> 2 window (marked modal, but only a pane of the frame, not a window of the app)
        let items = vec![
            Item { name: "Gedit".into(), role: "application".into(), children: vec![1], ..Default::default() },
            item("Doc", "frame", &[2, 3]),
            Item { states: bits(&[STATE_SHOWING, MODAL]), ..item("Inner", "window", &[]) },
            item("Bold", "push button", &[]),
        ];
        let t = AtspiPlatform::new(Mock::new(items, vec![0])).tree("Gedit").unwrap();
        assert!(t.dialog_scoped().is_none());
    }

    #[test]
    fn the_compact_read_lists_only_the_modal_dialog_and_counts_the_rest() {
        let p = with_dialog("dialog", &[STATE_SHOWING, MODAL]);
        let full = p.tree_view("Gedit", true).unwrap();
        assert!(full.find("AXButton", Some("Bold")).is_some() && full.find("AXButton", Some("OK")).is_some(), "the full read shows everything:\n{}", full.render());
        let scoped = p.tree_view("Gedit", false).unwrap().dialog_scoped().expect("a modal dialog is open");
        assert!(scoped.find("AXButton", Some("OK")).is_some());
        assert!(scoped.find("AXStaticText", Some("Discard changes?")).is_some());
        assert!(scoped.find("AXButton", Some("Bold")).is_none() && scoped.find("AXButton", Some("Italic")).is_none());
        assert_eq!(scoped.collapsed, 4, "the main window, its two buttons and the group");
        assert_eq!(scoped.find("AXButton", Some("OK")).unwrap().id, full.find("AXButton", Some("OK")).unwrap().id, "ids are the full tree's");
        assert!(scoped.render().contains("-- dialog open"), "{}", scoped.render());
    }

    #[test]
    fn a_modal_dialog_that_is_not_showing_does_not_scope() {
        // a dialog that was closed but is still in the tree (hidden, state set without SHOWING)
        let p = with_dialog("dialog", &[STATE_ACTIVE, MODAL]);
        let t = p.tree("Gedit").unwrap();
        assert!(t.find("AXWindow", Some("Confirm")).is_none());
        assert!(t.dialog_scoped().is_none());
    }

    /// 0 app -> 1 frame "Doc" (0,0 400x300) -> [2 "Bold", 3 `role` "Confirm" (`rect`) below the frame, MODAL or not -> [4 "OK" (`ok`)]]
    fn owned_dialog_at(role: &str, rect: Bounds, ok: Bounds, modal: bool) -> AtspiPlatform<Mock> {
        let at = |mut it: Item, b: Bounds| { it.extents = Some(b); it };
        let states = if modal { bits(&[STATE_SHOWING, MODAL]) } else { bits(&[STATE_SHOWING]) };
        let items = vec![
            Item { name: "Gedit".into(), role: "application".into(), children: vec![1], ..Default::default() },
            at(item("Doc", "frame", &[2, 3]), Bounds::new(0, 0, 400, 300)),
            at(item("Bold", "push button", &[]), Bounds::new(10, 10, 60, 20)),
            Item { states, ..at(item("Confirm", role, &[4]), rect) },
            at(item("OK", "push button", &[]), ok),
        ];
        AtspiPlatform::new(Mock::new(items, vec![0]))
    }

    #[test]
    fn a_modal_dialog_outside_or_half_outside_the_window_that_lists_it_keeps_its_controls_in_the_compact_read() {
        for (name, rect, ok) in [
            ("beside", Bounds::new(2000, 100, 300, 200), Bounds::new(2100, 250, 80, 30)),
            ("half out", Bounds::new(300, 200, 400, 300), Bounds::new(600, 450, 80, 30)),
        ] {
            let p = owned_dialog_at("dialog", rect, ok, true);
            let compact = p.tree_view("Gedit", false).unwrap();
            assert!(compact.find("AXWindow", Some("Confirm")).is_some_and(|d| d.modal), "{name}: the dialog is kept:\n{}", compact.render());
            assert!(compact.find("AXButton", Some("OK")).is_some(), "{name}: so is its OK button (judged against the dialog, not the window above it):\n{}", compact.render());
            let scoped = compact.dialog_scoped().unwrap_or_else(|| panic!("{name}: scoping must apply"));
            assert_eq!(scoped.find("AXButton", Some("OK")).unwrap().id, "0.1.0");
            assert!(scoped.find("AXButton", Some("Bold")).is_none(), "{name}: the window's controls are hidden");
        }
    }

    #[test]
    fn a_dialog_that_is_not_modal_outside_the_window_above_it_is_still_counted_and_left_out() {
        let p = owned_dialog_at("dialog", Bounds::new(2000, 100, 300, 200), Bounds::new(2100, 250, 80, 30), false);
        let compact = p.tree_view("Gedit", false).unwrap();
        assert!(compact.find("AXWindow", Some("Confirm")).is_none());
        assert_eq!(compact.find("AXWindow", Some("Doc")).unwrap().collapsed, 1, "counted, as before");
    }
}
