//! The real accessibility bus: AT-SPI over D-Bus, with zbus's blocking API.
use crate::input::{data_dirs, entry_paths, input_note, parse_desktop_entry, parse_xprintidle, session_from_env, EntryInfo, Session};
use crate::model::{A11y, AtspiPlatform, CachedItem, El, RawEvent, RawSink, ValueRange};
use crate::roles::role_name_from_id;
use deskhand_core::{Bounds, Check, ErrorCode};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use zbus::blocking::{connection::Builder, Connection, MessageIterator};
use zbus::proxy;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{MatchRule, Message};

#[proxy(interface = "org.a11y.Bus", default_service = "org.a11y.Bus", default_path = "/org/a11y/bus")]
trait A11yBus {
    fn get_address(&self) -> zbus::Result<String>;
}

#[proxy(interface = "org.a11y.Status", default_service = "org.a11y.Bus", default_path = "/org/a11y/bus")]
trait A11yStatus {
    #[zbus(property)]
    fn is_enabled(&self) -> zbus::Result<bool>;
}

#[proxy(interface = "org.a11y.atspi.Accessible", assume_defaults = false)]
trait Accessible {
    fn get_children(&self) -> zbus::Result<Vec<(String, OwnedObjectPath)>>;
    fn get_role_name(&self) -> zbus::Result<String>;
    fn get_role(&self) -> zbus::Result<u32>;
    fn get_state(&self) -> zbus::Result<Vec<u32>>;
    fn get_interfaces(&self) -> zbus::Result<Vec<String>>;
    #[zbus(property)]
    fn name(&self) -> zbus::Result<String>;
}

/// One entry returned by `org.a11y.atspi.Cache.GetItems`:
/// `((so)(so)(so)iiassusau)` = (object, app, parent, index_in_parent, child_count, interfaces, name, role, description, states).
type RawCacheItem = (
    (String, OwnedObjectPath),
    (String, OwnedObjectPath),
    (String, OwnedObjectPath),
    i32,
    i32,
    Vec<String>,
    String,
    u32,
    String,
    Vec<u32>,
);

#[proxy(interface = "org.a11y.atspi.Cache", assume_defaults = false)]
trait Cache {
    fn get_items(&self) -> zbus::Result<Vec<RawCacheItem>>;
}

#[proxy(interface = "org.a11y.atspi.Text", assume_defaults = false)]
trait Text {
    fn get_text(&self, start: i32, end: i32) -> zbus::Result<String>;
    #[zbus(property)]
    fn character_count(&self) -> zbus::Result<i32>;
    #[zbus(property)]
    fn caret_offset(&self) -> zbus::Result<i32>;
    fn set_caret_offset(&self, offset: i32) -> zbus::Result<bool>;
    fn get_n_selections(&self) -> zbus::Result<i32>;
    fn get_selection(&self, selection_num: i32) -> zbus::Result<(i32, i32)>;
    fn add_selection(&self, start: i32, end: i32) -> zbus::Result<bool>;
    fn set_selection(&self, selection_num: i32, start: i32, end: i32) -> zbus::Result<bool>;
}

#[proxy(interface = "org.a11y.atspi.EditableText", assume_defaults = false)]
trait EditableText {
    fn insert_text(&self, position: i32, text: &str, length: i32) -> zbus::Result<bool>;
}

#[proxy(interface = "org.a11y.atspi.Action", assume_defaults = false)]
trait ActionIface {
    fn do_action(&self, index: i32) -> zbus::Result<bool>;
    fn get_name(&self, index: i32) -> zbus::Result<String>;
    #[zbus(property)]
    fn n_actions(&self) -> zbus::Result<i32>;
}

#[proxy(interface = "org.a11y.atspi.Value", assume_defaults = false)]
trait ValueIface {
    #[zbus(property)]
    fn minimum_value(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn maximum_value(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn minimum_increment(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn current_value(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn set_current_value(&self, value: f64) -> zbus::Result<()>;
}

#[proxy(interface = "org.a11y.atspi.Component", assume_defaults = false)]
trait Component {
    /// `coord_type` 0 is `ATSPI_COORD_TYPE_SCREEN`; the answer is (x, y, width, height).
    fn get_extents(&self, coord_type: u32) -> zbus::Result<(i32, i32, i32, i32)>;
    fn grab_focus(&self) -> zbus::Result<bool>;
    /// `scroll_type` 6 is `ATSPI_SCROLL_ANYWHERE`.
    fn scroll_to(&self, scroll_type: u32) -> zbus::Result<bool>;
}

/// `ATSPI_COORD_TYPE_SCREEN`: relative to the top-left of the screen, not to the window.
const COORD_SCREEN: u32 = 0;
/// `ATSPI_COORD_TYPE_WINDOW`: relative to the top-left of the element's top-level window.
const COORD_WINDOW: u32 = 1;
/// `ATSPI_SCROLL_ANYWHERE`: scroll the element into view wherever it ends up.
const SCROLL_ANYWHERE: u32 = 6;

/// Run a helper tool with no shell, no input and its output captured; `Unsupported` if it is not installed.
fn run_tool(program: &str, args: &[&str]) -> Result<std::process::Output, ErrorCode> {
    std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).output()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { ErrorCode::Unsupported } else { ErrorCode::Unavailable })
}

/// The installed desktop entry `id` (without `.desktop`), looked for in the data directories in order. Needs
/// no bus connection, so a launch can be judged by policy even when the accessibility bus is down.
fn read_entry(id: &str) -> Option<EntryInfo> {
    // only a valid id names a file inside an applications folder (no `/`, no `..`)
    crate::input::desktop_id(id)?;
    let var = |k: &str| std::env::var(k).ok();
    let dirs = data_dirs(var("HOME").as_deref(), var("XDG_DATA_HOME").as_deref(), var("XDG_DATA_DIRS").as_deref());
    // as GIO finds an id: `kde4-foo` may be `kde4-foo.desktop` or `kde4/foo.desktop`
    entry_paths(id, &dirs).into_iter().find_map(|path| std::fs::read_to_string(path).ok()).map(|text| parse_desktop_entry(&text))
}

fn has_tool(program: &str) -> bool {
    std::process::Command::new(program).arg("--version").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok()
}

const REGISTRY: (&str, &str) = ("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root");
const CACHE_PATH: &str = "/org/a11y/atspi/cache";

/// A live connection to the accessibility bus.
pub struct Bus {
    conn: Connection,
    address: String,
    /// `Cache.GetItems` only, made on first use: the same bus with `CACHE_CALL_TIMEOUT`.
    cache_conn: std::sync::OnceLock<Connection>,
}

/// A window id, the process the server says owns it, and where it is: `(x, y, w, h)`.
type SeenKey = (u32, Option<u32>, (i32, i32, i32, i32));

/// The X side of the focus watch (R5.2): one connection to the display, made on first use, and the time this process last sent
/// input of its own. Kept apart from the accessibility bus so reading the front does not depend on it.
#[derive(Default)]
pub struct XState {
    slot: Mutex<XSlot>,
    /// When this process last sent input of its own (XTEST, through `send_chord`): the X server's idle counter cannot tell it
    /// from the person's.
    own_input: Mutex<Option<std::time::Instant>>,
    /// When this process first saw each window it was asked to picture (see `capture`).
    /// Keyed by the window, the process the server says owns it and where it is, so a window id reused by another client, or a
    /// window moved or resized, starts its wait again.
    first_seen: Mutex<HashMap<SeenKey, std::time::Instant>>,
    /// Why the last capture was refused, beyond its code (taken by `take_capture_detail`).
    capture_detail: Mutex<Option<&'static str>>,
}

/// How long a window this process has not pictured before is given to paint itself first (see `XState::capture`).
pub const NEW_WINDOW_SETTLE: std::time::Duration = std::time::Duration::from_millis(400);
/// How long the app is given to answer the repaint request before its pixels are read.
pub const REPAINT_WAIT: std::time::Duration = std::time::Duration::from_millis(150);
/// How many windows' first sighting is remembered before the record starts over.
const FIRST_SEEN_MAX: usize = 4096;

/// How much longer to wait before picturing a window first seen `age` ago (nothing once it has had `NEW_WINDOW_SETTLE`).
pub(crate) fn settle_wait(age: std::time::Duration) -> std::time::Duration { NEW_WINDOW_SETTLE.saturating_sub(age) }

#[derive(Default)]
struct XSlot {
    conn: Option<crate::x11::X11>,
    /// When a connection was last tried and failed, so a machine without a reachable display is not retried every 15 ms.
    failed_at: Option<std::time::Instant>,
}

const X_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

impl XState {
    /// Run `f` on the X connection of an X11 session, connecting on first use. An `Err` from `f` is a broken connection:
    /// it is dropped and a new one is made after `X_RETRY`.
    fn with_x<T>(&self, f: impl FnOnce(&crate::x11::X11) -> Result<T, ()>) -> Option<T> {
        if Bus::session_from_env_vars() != Session::X11 { return None; }
        let mut slot = self.slot.lock().unwrap_or_else(|p| p.into_inner());
        if slot.conn.is_none() {
            if slot.failed_at.is_some_and(|t| t.elapsed() < X_RETRY) { return None; }
            slot.conn = crate::x11::X11::connect();
            slot.failed_at = if slot.conn.is_none() { Some(std::time::Instant::now()) } else { None };
        }
        match f(slot.conn.as_ref()?) {
            Ok(v) => Some(v),
            Err(()) => { slot.conn = None; slot.failed_at = Some(std::time::Instant::now()); None }
        }
    }

    pub fn active_window(&self) -> Option<u32> { self.with_x(|x| x.active_window()).flatten() }

    pub fn focus_idle(&self) -> Option<std::time::Duration> {
        let idle = self.with_x(|x| x.idle()).flatten()?;
        let since_own = self.own_input.lock().unwrap_or_else(|p| p.into_inner()).map(|t| t.elapsed().as_millis() as u64);
        crate::input::human_idle_ms(idle.as_millis() as u64, since_own).map(std::time::Duration::from_millis)
    }

    pub fn request_active_window(&self, window: u32) -> Result<(), ErrorCode> {
        self.with_x(|x| x.request_active(window)).ok_or(ErrorCode::Unavailable)
    }

    pub fn window_viewable(&self, window: u32) -> bool { self.with_x(|x| x.viewable(window)).unwrap_or(false) }

    // NOT verified outside CI: the EWMH window list and requests are exercised only by the `linux-atspi` job (`x11_live.rs`).
    pub fn x_windows(&self, pid: u32) -> Result<Vec<crate::model::XWindow>, ErrorCode> {
        match self.with_x(|x| x.client_windows(pid)) {
            Some(Some(windows)) => Ok(windows),
            Some(None) => {
                note_unavailable("window management needs a window manager that publishes _NET_CLIENT_LIST (any EWMH one: openbox, mutter, kwin, xfwm4); none is running on this display");
                Err(ErrorCode::Unavailable)
            }
            None => {
                note_unavailable("window management could not reach the X display (DISPLAY)");
                Err(ErrorCode::Unavailable)
            }
        }
    }

    pub fn x_window_write(&self, window: u32, op: &deskhand_core::WindowOp) -> Result<(), ErrorCode> {
        self.with_x(|x| x.window_op(window, op)).ok_or(ErrorCode::Unavailable)
    }

    /// The pixels of `area` on the screen (see `X11::capture`). A failed connection is dropped like any other.
    // NOT verified outside CI: exercised only by the `docker-sandbox` job's smoke test (docker/smoke.sh), on Xvfb.
    ///
    /// Pixels the window has not painted yet are whatever was on the screen there before (X keeps no picture of a window
    /// without a compositing manager, and a toolkit window has no background of its own): right after it is mapped, or right
    /// after another window over it went away, they can be another app's. Two things make that unlikely, neither makes it
    /// impossible: a window this process has not pictured before (by id, owner and place: one moved, resized or now another client's counts as new) is given `NEW_WINDOW_SETTLE` from its first sighting, and
    /// every capture first asks the window to paint itself again (`X11::request_repaint`) and waits `REPAINT_WAIT`. An app
    /// that does not paint in that time (hung, slow) can still show stale pixels.
    pub fn capture(&self, window: u32, area: Bounds) -> Result<crate::model::Picture, ErrorCode> {
        let owner = self.with_x(|x| x.client_pid(window)).flatten();
        let key = (window, owner, (area.x, area.y, area.w, area.h));
        let age = {
            let mut seen = self.first_seen.lock().unwrap_or_else(|p| p.into_inner());
            if seen.len() >= FIRST_SEEN_MAX && !seen.contains_key(&key) { seen.clear(); }
            seen.entry(key).or_insert_with(std::time::Instant::now).elapsed()
        };
        std::thread::sleep(settle_wait(age));
        if self.with_x(|x| x.request_repaint(window)).is_none() { return Err(ErrorCode::Unavailable); }
        std::thread::sleep(REPAINT_WAIT);
        let r = self.with_x(|x| {
            let r = x.capture(window, area);
            *self.capture_detail.lock().unwrap_or_else(|p| p.into_inner()) = x.take_refusal();
            match r { Err(ErrorCode::Unavailable) => Err(()), r => Ok(r) }
        });
        let (bounds, w, h, bgra) = r.unwrap_or(Err(ErrorCode::Unavailable))?;
        Ok(crate::model::Picture { bounds, width: u32::from(w), height: u32::from(h), bgra })
    }

    pub fn take_capture_detail(&self) -> Option<&'static str> { self.capture_detail.lock().unwrap_or_else(|p| p.into_inner()).take() }

    fn note_own_input(&self) { *self.own_input.lock().unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now()); }
}

/// Interface of the signal a cancelled watch sends itself to end its reader thread.
const WAKE_INTERFACE: &str = "dev.deskhand.Wake";

/// The events we ask applications to emit. Toolkits only send what a client has registered for.
const LISTENED: &[&str] = &[
    "object:text-changed:insert",
    "object:text-changed:delete",
    "object:state-changed:focused",
    "object:state-changed:defunct",
    "object:property-change:accessible-name",
    "window:create",
    "window:destroy",
];

/// AT-SPI's own spelling of an event: `("org.a11y.atspi.Event.Object", "TextChanged", "insert")`
/// is `object:text-changed:insert`.
pub fn event_kind(interface: &str, member: &str, detail: &str) -> String {
    let class = interface.rsplit('.').next().unwrap_or_default().to_lowercase();
    let mut m = String::new();
    for (i, c) in member.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            m.push('-');
        }
        m.extend(c.to_lowercase());
    }
    if detail.is_empty() { format!("{class}:{m}") } else { format!("{class}:{m}:{detail}") }
}

/// Read an AT-SPI event signal: body `(siiva{sv})` = (detail, detail1, detail2, data, properties).
fn raw_event(msg: &Message) -> Option<RawEvent> {
    let h = msg.header();
    let iface = h.interface()?.as_str();
    if !iface.starts_with("org.a11y.atspi.Event.") {
        return None;
    }
    let (detail, detail1, _detail2, _data, _props): (String, i32, i32, OwnedValue, HashMap<String, OwnedValue>) =
        msg.body().deserialize().ok()?;
    Some(RawEvent {
        kind: event_kind(iface, h.member()?.as_str(), &detail),
        detail1,
        source: (h.sender()?.to_string(), h.path()?.to_string()),
    })
}

/// Ask the registry to have applications emit `event`. The call grew arguments over the years
/// (`s` then `s as s`), so try the new form and fall back to the old one. Failure is not fatal: newer
/// stacks send everything a client has a match rule for.
fn register_event(conn: &Connection, event: &str) {
    let (dest, path) = ("org.a11y.atspi.Registry", "/org/a11y/atspi/registry");
    if conn.call_method(Some(dest), path, Some(dest), "RegisterEvent", &(event, Vec::<&str>::new(), "")).is_err() {
        let _ = conn.call_method(Some(dest), path, Some(dest), "RegisterEvent", &(event,));
    }
}

// The error itself is not put in the note: a D-Bus error can carry text the other side chose (an app, a service on the bus),
// and the note goes to the agent. Only fixed words go there.
fn unavailable<E: std::fmt::Display>(_e: E) -> ErrorCode {
    note_unavailable("AT-SPI accessibility bus call failed. Check that the app is running and at-spi2-core is active, or run deskhand doctor.");
    ErrorCode::Unavailable
}

std::thread_local! {
    static LAST_UNAVAILABLE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn note_unavailable(detail: impl Into<String>) {
    LAST_UNAVAILABLE.with(|l| *l.borrow_mut() = Some(detail.into()));
}

fn take_unavailable_detail() -> Option<String> {
    LAST_UNAVAILABLE.with(|l| l.borrow_mut().take())
}

/// How long one call to an application may take. zbus waits forever by default, so a hung app would
/// block the caller (and everything queued behind it) indefinitely.
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
/// How long the one `Cache.GetItems` call of a read may take: it stands for thousands of per-node calls. GTK4 takes 3 to
/// 3.7 s on CI for a 5,000-row list, so under `CALL_TIMEOUT` it timed out in some runs, after which the read paid
/// for the per-node walk as well (0.60x of uncached, runs 51440360212 and 51442273821).
const CACHE_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

impl Bus {
    /// Find the accessibility bus through the session bus, as AT-SPI clients do, and connect to it.
    pub fn connect() -> Result<Self, String> {
        let session = Connection::session().map_err(|e| format!("no D-Bus session bus: {e}"))?;
        let address = A11yBusProxyBlocking::new(&session)
            .and_then(|p| p.get_address())
            .map_err(|e| format!("no accessibility bus (is at-spi2-core running?): {e}"))?;
        let conn = Builder::address(address.as_str())
            .map_err(|e| format!("bad accessibility bus address: {e}"))?
            .method_timeout(CALL_TIMEOUT)
            .build()
            .map_err(|e| format!("cannot connect to the accessibility bus: {e}"))?;
        Ok(Self { conn, address, cache_conn: std::sync::OnceLock::new() })
    }

    /// The connection `Cache.GetItems` is asked on; the ordinary one if a second cannot be made.
    fn cache_conn(&self) -> &Connection {
        if let Some(c) = self.cache_conn.get() {
            return c;
        }
        match Builder::address(self.address.as_str()).and_then(|b| b.method_timeout(CACHE_CALL_TIMEOUT).build()) {
            Ok(c) => self.cache_conn.get_or_init(|| c),
            Err(_) => &self.conn,
        }
    }

    /// The session this process runs in, from its environment (which is the session's: the daemon is started in it).
    fn session_from_env_vars() -> Session {
        let var = |k: &str| std::env::var(k).ok();
        session_from_env(var("XDG_SESSION_TYPE").as_deref(), var("WAYLAND_DISPLAY").as_deref(), var("DISPLAY").as_deref())
    }

    fn accessible(&self, el: &El) -> Option<AccessibleProxyBlocking<'_>> {
        // Uncached: these proxies live for one call. A cached one first subscribes to property changes
        // and fetches every property, which is several round trips to read one.
        AccessibleProxyBlocking::builder(&self.conn).cache_properties(CacheProperties::No)
            .destination(el.0.clone()).ok()?.path(el.1.clone()).ok()?.build().ok()
    }
}

macro_rules! iface {
    ($self:ident, $el:ident, $proxy:ident) => {
        $proxy::builder(&$self.conn).cache_properties(CacheProperties::No)
            .destination($el.0.clone()).ok()?.path($el.1.clone()).ok()?.build().ok()?
    };
}

/// Environment switch that disables `Cache.GetItems` so benchmarks can compare cached vs uncached reads.
pub fn cache_disabled() -> bool {
    matches!(std::env::var("DESKHAND_NO_CACHE").as_deref(), Ok("1") | Ok("true") | Ok("TRUE"))
}

impl A11y for Bus {
    fn use_cache(&self) -> bool { !cache_disabled() }

    fn applications(&self) -> Result<Vec<El>, ErrorCode> {
        let root = (REGISTRY.0.to_string(), REGISTRY.1.to_string());
        self.children(&root)
    }

    // NOT verified outside CI: `org.a11y.atspi.Cache.GetItems` is exercised only by the
    // `linux-atspi` CI job against a real accessibility bus.
    fn cache_items(&self, root: &El) -> Result<Vec<CachedItem>, ErrorCode> {
        if cache_disabled() {
            return Err(ErrorCode::Unsupported);
        }
        let proxy = CacheProxyBlocking::builder(self.cache_conn())
            .cache_properties(CacheProperties::No)
            .destination(root.0.clone())
            .map_err(unavailable)?
            .path(CACHE_PATH)
            .map_err(unavailable)?
            .build()
            .map_err(unavailable)?;
        let raw = proxy.get_items().map_err(|e| {
            if std::env::var_os("DESKHAND_CACHE_TRACE").is_some() {
                eprintln!("cache-trace[linux]: GetItems D-Bus call failed: {e}");
            }
            unavailable(e)
        })?;
        // An app's cache can be huge or lie about other applications' objects. Refuse a cache past the limit (the
        // per-node path reads with its own budget) and keep only items on the app's own bus name, so a
        // cached role, state or interface list is never taken from somewhere else (the password guard relies on
        // the role of the element being the one the app reports for it).
        if raw.len() > crate::model::MAX_CACHE_ITEMS {
            if std::env::var_os("DESKHAND_CACHE_TRACE").is_some() {
                eprintln!("cache-trace[linux]: GetItems returned {} items > MAX_CACHE_ITEMS={}", raw.len(), crate::model::MAX_CACHE_ITEMS);
            }
            return Err(ErrorCode::Unavailable);
        }
        Ok(raw
            .into_iter()
            .map(|(obj, _app, parent, index_in_parent, child_count, ifaces, name, role, _desc, states)| {
                let bus = if obj.0.is_empty() { root.0.clone() } else { obj.0 };
                let pbus = if parent.0.is_empty() { root.0.clone() } else { parent.0 };
                CachedItem {
                    el: (bus, obj.1.to_string()),
                    parent: (pbus, parent.1.to_string()),
                    index_in_parent,
                    child_count,
                    interfaces: ifaces.into_iter().filter_map(|i| i.rsplit('.').next().map(String::from)).collect(),
                    name,
                    role_name: role_name_from_id(role).to_string(),
                    states,
                    bounds: None,
                }
            })
            .filter(|it| it.el.0 == root.0)
            .collect())
    }

    fn name(&self, el: &El) -> Option<String> { self.accessible(el)?.name().ok() }
    // The numeric role first, as libatspi reads it and as `Cache.GetItems` carries it, so a cached and a per-node read
    // name an element alike. GTK4's `GetRoleName` answers GTK's own names ("text box" for an entry, seen in CI), which
    // read as a group; an id the table does not know still asks for the name.
    fn role_name(&self, el: &El) -> Option<String> {
        let a = self.accessible(el)?;
        match a.get_role().ok().map(role_name_from_id) {
            Some(name) if !name.is_empty() => Some(name.to_string()),
            _ => a.get_role_name().ok(),
        }
    }
    fn states(&self, el: &El) -> Vec<u32> { self.accessible(el).and_then(|a| a.get_state().ok()).unwrap_or_default() }

    fn interfaces(&self, el: &El) -> Vec<String> {
        // "org.a11y.atspi.EditableText" -> "EditableText"
        self.accessible(el).and_then(|a| a.get_interfaces().ok()).unwrap_or_default()
            .into_iter().filter_map(|i| i.rsplit('.').next().map(String::from)).collect()
    }

    fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode> {
        let a = self.accessible(el).ok_or(ErrorCode::NotFound)?;
        Ok(a.get_children().map_err(unavailable)?.into_iter().map(|(n, p)| (n, p.to_string())).collect())
    }

    fn text(&self, el: &El) -> Option<String> {
        let t = iface!(self, el, TextProxyBlocking);
        let n = t.character_count().ok()?;
        t.get_text(0, n).ok()
    }

    fn char_count(&self, el: &El) -> Option<i32> { iface!(self, el, TextProxyBlocking).character_count().ok() }

    fn insert_text(&self, el: &El, at: i32, text: &str) -> Result<bool, ErrorCode> {
        let t = (|| Some(iface!(self, el, EditableTextProxyBlocking)))().ok_or(ErrorCode::NotFound)?;
        t.insert_text(at, text, text.chars().count() as i32).map_err(unavailable)
    }

    fn do_action(&self, el: &El, index: i32) -> Result<bool, ErrorCode> {
        let a = (|| Some(iface!(self, el, ActionIfaceProxyBlocking)))().ok_or(ErrorCode::NotFound)?;
        a.do_action(index).map_err(unavailable)
    }

    // NOT verified outside CI: the wire call below is the AT-SPI `Component.GetExtents(u) -> (iiii)` and is
    // exercised only by the `linux-atspi` job's real session.
    fn bounds(&self, el: &El) -> Option<Bounds> {
        let (x, y, w, h) = iface!(self, el, ComponentProxyBlocking).get_extents(COORD_SCREEN).ok()?;
        // 0x0 (a toolkit that cannot place it, or Wayland's lack of global coordinates) and the -1x-1 some
        // toolkits use for "unknown" say nothing about where it is
        (w > 0 && h > 0).then(|| Bounds::new(x, y, w, h))
    }

    // NOT verified outside CI: the same `Component.GetExtents`, asked in window coordinates (GTK4 answers screen
    // coordinates with 0,0 for everything and window coordinates correctly; the `linux-atspi-toolkits` job shows it).
    fn window_extents(&self, el: &El) -> Option<Bounds> {
        let (x, y, w, h) = iface!(self, el, ComponentProxyBlocking).get_extents(COORD_WINDOW).ok()?;
        (w > 0 && h > 0).then(|| Bounds::new(x, y, w, h))
    }

    // ---- input beyond the tree ----------------------------------------------------------------------
    // NOT verified outside CI: the wire calls below are the AT-SPI interfaces named in each proxy, and the
    // tools are the ones `input.rs` documents; only mocks exercise them here, and the `linux-atspi` job's
    // real session runs the ones it can without disturbing the runner (see ci/).

    fn grab_focus(&self, el: &El) -> Result<bool, ErrorCode> {
        let c = (|| Some(iface!(self, el, ComponentProxyBlocking)))().ok_or(ErrorCode::NotFound)?;
        c.grab_focus().map_err(|_| ErrorCode::Unsupported)
    }

    fn scroll_to(&self, el: &El) -> Result<bool, ErrorCode> {
        let c = (|| Some(iface!(self, el, ComponentProxyBlocking)))().ok_or(ErrorCode::NotFound)?;
        c.scroll_to(SCROLL_ANYWHERE).map_err(|_| ErrorCode::Unsupported)
    }

    fn action_names(&self, el: &El) -> Vec<String> {
        let Some(a) = (|| Some(iface!(self, el, ActionIfaceProxyBlocking)))() else { return vec![] };
        let n = a.n_actions().unwrap_or(0).clamp(0, 32);
        (0..n).filter_map(|i| a.get_name(i).ok()).collect()
    }

    fn value_range(&self, el: &El) -> Option<ValueRange> {
        let v = iface!(self, el, ValueIfaceProxyBlocking);
        Some(ValueRange { value: v.current_value().ok()?, min: v.minimum_value().ok()?, max: v.maximum_value().ok()?, step: v.minimum_increment().unwrap_or(0.0) })
    }

    fn set_current_value(&self, el: &El, value: f64) -> Result<bool, ErrorCode> {
        let v = (|| Some(iface!(self, el, ValueIfaceProxyBlocking)))().ok_or(ErrorCode::NotFound)?;
        v.set_current_value(value).map(|()| true).map_err(unavailable)
    }

    fn caret(&self, el: &El) -> Option<i32> { iface!(self, el, TextProxyBlocking).caret_offset().ok() }

    fn set_caret(&self, el: &El, offset: i32) -> Result<bool, ErrorCode> {
        let t = (|| Some(iface!(self, el, TextProxyBlocking)))().ok_or(ErrorCode::NotFound)?;
        t.set_caret_offset(offset).map_err(unavailable)
    }

    fn selection(&self, el: &El) -> Option<(i32, i32)> {
        let t = iface!(self, el, TextProxyBlocking);
        if t.get_n_selections().ok()? < 1 { return None; }
        t.get_selection(0).ok()
    }

    fn select_range(&self, el: &El, start: i32, end: i32) -> Result<bool, ErrorCode> {
        let t = (|| Some(iface!(self, el, TextProxyBlocking)))().ok_or(ErrorCode::NotFound)?;
        // `SetSelection` changes an existing selection; with none there is nothing to change, so add one
        if t.get_n_selections().map_err(unavailable)? > 0 { t.set_selection(0, start, end) } else { t.add_selection(start, end) }.map_err(unavailable)
    }

    fn text_range(&self, el: &El, start: i32, end: i32) -> Option<String> { iface!(self, el, TextProxyBlocking).get_text(start, end).ok() }

    fn session(&self) -> Session { Self::session_from_env_vars() }

    fn idle_secs(&self) -> Option<f64> {
        if self.session() != Session::X11 { return None; }
        let o = run_tool("xprintidle", &[]).ok().filter(|o| o.status.success())?;
        parse_xprintidle(&String::from_utf8_lossy(&o.stdout))
    }

    fn send_chord(&self, spec: &str) -> Result<(), ErrorCode> {
        // XTEST through xdotool: the focused window receives it. `--` ends options; the spec holds only key names.
        let o = run_tool("xdotool", &["key", "--", spec])?;
        if o.status.success() { Ok(()) } else { Err(ErrorCode::Unavailable) }
    }

    fn app_pid(&self, app: &El) -> Option<u32> {
        let name = zbus::names::BusName::try_from(app.0.as_str()).ok()?;
        zbus::blocking::fdo::DBusProxy::new(&self.conn).ok()?.get_connection_unix_process_id(name).ok()
    }

    fn activate_pid(&self, pid: u32) -> Result<(), ErrorCode> {
        // `_NET_ACTIVE_WINDOW` to the window manager, for the first visible window of the process
        let found = run_tool("xdotool", &["search", "--onlyvisible", "--pid", &pid.to_string()])?;
        let text = String::from_utf8_lossy(&found.stdout);
        let window = text.lines().find_map(|l| l.trim().parse::<u64>().ok()).ok_or(ErrorCode::NotFound)?;
        let o = run_tool("xdotool", &["windowactivate", &window.to_string()])?;
        if o.status.success() { Ok(()) } else { Err(ErrorCode::Unavailable) }
    }

    fn entry_info(&self, id: &str) -> Option<EntryInfo> { read_entry(id) }

    fn process_name(&self, app: &El) -> Option<String> {
        let pid = self.app_pid(app)?;
        // the executable's name; the kernel's short name when the executable cannot be read
        let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().trim_end_matches(" (deleted)").to_string()));
        exe.or_else(|| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|c| c.trim().to_string())).filter(|n| !n.is_empty())
    }

    fn launch_entry(&self, id: &str) -> Result<(), ErrorCode> {
        // the id was validated by `desktop_id` (no option, no path); `--` ends options all the same
        let o = run_tool("gtk-launch", &["--", id])?;
        if o.status.success() { Ok(()) } else { Err(ErrorCode::NotFound) }
    }

    fn watch(&self, app: &El, sink: RawSink) -> Result<Box<dyn FnOnce() + Send>, ErrorCode> {
        // Its own connection, so a flood of events never queues behind (or in front of) ordinary calls.
        let conn = Builder::address(self.address.as_str()).map_err(unavailable)?.method_timeout(CALL_TIMEOUT).build().map_err(unavailable)?;
        for e in LISTENED {
            register_event(&conn, e);
        }
        // Everything this connection receives, so that cancelling can wake the reader: a blocked read
        // cannot be interrupted, but it can be sent a message. The bus routes a connection's own
        // broadcasts back to it when it has a match rule for them.
        let waker = conn.clone();
        let events = MessageIterator::from(conn.clone());
        let dbus = zbus::blocking::fdo::DBusProxy::new(&conn).map_err(unavailable)?;
        let from_app = MatchRule::builder().msg_type(zbus::message::Type::Signal).sender(app.0.as_str()).map_err(unavailable)?.build();
        let wake = MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(WAKE_INTERFACE).map_err(unavailable)?.build();
        dbus.add_match_rule(from_app).map_err(unavailable)?;
        dbus.add_match_rule(wake).map_err(unavailable)?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let app_name = app.0.clone();
        std::thread::spawn(move || {
            let _keep_alive = conn;
            for msg in events {
                if flag.load(Ordering::Relaxed) {
                    break; // cancelled: drop the connection, which also withdraws the event registrations
                }
                let Ok(msg) = msg else { continue };
                // only the app's own signals (the catch-all stream also carries replies and others' traffic)
                if msg.header().sender().is_some_and(|s| s.as_str() == app_name) {
                    if let Some(raw) = raw_event(&msg) {
                        sink(raw);
                    }
                }
            }
        });
        Ok(Box::new(move || {
            stop.store(true, Ordering::Relaxed);
            let _ = waker.emit_signal(None::<&str>, "/dev/deskhand/wake", WAKE_INTERFACE, "Stop", &());
        }))
    }

    fn diagnostics(&self) -> Vec<Check> {
        let enabled = Connection::session().ok().and_then(|s| A11yStatusProxyBlocking::new(&s).ok()).and_then(|p| p.is_enabled().ok());
        let apps = self.applications().map(|a| {
            let names: Vec<String> = a.iter().map(|e| self.name(e).unwrap_or_else(|| "?".into())).collect();
            format!("{}: {}", names.len(), names.join(", "))
        });
        vec![
            Check::new("accessibility bus", true, "connected"),
            Check::new(
                "accessibility enabled",
                enabled != Some(false),
                match enabled { Some(true) => "yes".into(), Some(false) => "no: enable it in your desktop's accessibility settings".to_string(), None => "unknown".into() },
            )
            .with_fix("run `gsettings set org.gnome.desktop.interface toolkit-accessibility true` (GNOME), or turn on screen reader / accessibility support in your desktop's settings, then restart the apps you want to drive"),
            Check::new("applications visible", apps.is_ok(), match apps { Ok(n) => n, Err(e) => e.to_string() })
                .with_fix("start the app after accessibility is enabled; GTK apps need the `libatk-adaptor` (GTK_MODULES=gail:atk-bridge) bridge and Qt apps `QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1`"),
            Check::new("synthetic input", true, input_note(self.session(), has_tool("xdotool"))),
        ]
    }
}

/// Connects on first use (and again after a failure), so a daemon can start on a machine whose
/// accessibility bus is not up yet.
#[derive(Clone, Default)]
pub struct LazyBus {
    inner: Arc<Mutex<Option<Arc<Bus>>>>,
    x: Arc<XState>,
}

impl LazyBus {
    fn bus(&self) -> Result<Arc<Bus>, ErrorCode> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(b) = g.as_ref() {
            return Ok(Arc::clone(b));
        }
        let b = Arc::new(Bus::connect().map_err(|_e| {
            note_unavailable("AT-SPI accessibility bus is unavailable. Check $DBUS_SESSION_BUS_ADDRESS and at-spi2-core, or run deskhand doctor.");
            ErrorCode::Unavailable
        })?);
        *g = Some(Arc::clone(&b));
        Ok(b)
    }
}

impl A11y for LazyBus {
    fn concurrent(&self) -> bool { true }
    fn use_cache(&self) -> bool { !cache_disabled() }
    fn applications(&self) -> Result<Vec<El>, ErrorCode> { self.bus()?.applications() }
    fn cache_items(&self, root: &El) -> Result<Vec<CachedItem>, ErrorCode> { self.bus()?.cache_items(root) }
    fn name(&self, el: &El) -> Option<String> { self.bus().ok()?.name(el) }
    fn role_name(&self, el: &El) -> Option<String> { self.bus().ok()?.role_name(el) }
    fn states(&self, el: &El) -> Vec<u32> { self.bus().map(|b| b.states(el)).unwrap_or_default() }
    fn interfaces(&self, el: &El) -> Vec<String> { self.bus().map(|b| b.interfaces(el)).unwrap_or_default() }
    fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode> { self.bus()?.children(el) }
    fn text(&self, el: &El) -> Option<String> { self.bus().ok()?.text(el) }
    fn char_count(&self, el: &El) -> Option<i32> { self.bus().ok()?.char_count(el) }
    fn insert_text(&self, el: &El, at: i32, text: &str) -> Result<bool, ErrorCode> { self.bus()?.insert_text(el, at, text) }
    fn do_action(&self, el: &El, index: i32) -> Result<bool, ErrorCode> { self.bus()?.do_action(el, index) }
    fn bounds(&self, el: &El) -> Option<Bounds> { self.bus().ok()?.bounds(el) }
    fn window_extents(&self, el: &El) -> Option<Bounds> { self.bus().ok()?.window_extents(el) }
    fn watch(&self, app: &El, sink: RawSink) -> Result<Box<dyn FnOnce() + Send>, ErrorCode> { self.bus()?.watch(app, sink) }
    fn grab_focus(&self, el: &El) -> Result<bool, ErrorCode> { self.bus()?.grab_focus(el) }
    fn scroll_to(&self, el: &El) -> Result<bool, ErrorCode> { self.bus()?.scroll_to(el) }
    fn action_names(&self, el: &El) -> Vec<String> { self.bus().map(|b| b.action_names(el)).unwrap_or_default() }
    fn value_range(&self, el: &El) -> Option<ValueRange> { self.bus().ok()?.value_range(el) }
    fn set_current_value(&self, el: &El, value: f64) -> Result<bool, ErrorCode> { self.bus()?.set_current_value(el, value) }
    fn caret(&self, el: &El) -> Option<i32> { self.bus().ok()?.caret(el) }
    fn set_caret(&self, el: &El, offset: i32) -> Result<bool, ErrorCode> { self.bus()?.set_caret(el, offset) }
    fn selection(&self, el: &El) -> Option<(i32, i32)> { self.bus().ok()?.selection(el) }
    fn select_range(&self, el: &El, start: i32, end: i32) -> Result<bool, ErrorCode> { self.bus()?.select_range(el, start, end) }
    fn text_range(&self, el: &El, start: i32, end: i32) -> Option<String> { self.bus().ok()?.text_range(el, start, end) }
    fn session(&self) -> Session { Bus::session_from_env_vars() }
    fn active_window(&self) -> Option<u32> { self.x.active_window() }
    fn focus_idle(&self) -> Option<std::time::Duration> { self.x.focus_idle() }
    fn request_active_window(&self, window: u32) -> Result<(), ErrorCode> { self.x.request_active_window(window) }
    fn window_viewable(&self, window: u32) -> bool { self.x.window_viewable(window) }
    fn x_windows(&self, pid: u32) -> Result<Vec<crate::model::XWindow>, ErrorCode> {
        if self.session() != Session::X11 { return Err(ErrorCode::Unsupported); }
        self.x.x_windows(pid)
    }
    fn x_window_write(&self, window: u32, op: &deskhand_core::WindowOp) -> Result<(), ErrorCode> {
        if self.session() != Session::X11 { return Err(ErrorCode::Unsupported); }
        self.x.x_window_write(window, op)
    }
    fn idle_secs(&self) -> Option<f64> { self.bus().ok()?.idle_secs() }
    fn send_chord(&self, spec: &str) -> Result<(), ErrorCode> {
        // the X server counts what XTEST sends as input like the person's, so the time is kept: see `XState::focus_idle`
        self.x.note_own_input();
        self.bus()?.send_chord(spec)
    }
    fn app_pid(&self, app: &El) -> Option<u32> { self.bus().ok()?.app_pid(app) }
    fn activate_pid(&self, pid: u32) -> Result<(), ErrorCode> { self.bus()?.activate_pid(pid) }
    fn launch_entry(&self, id: &str) -> Result<(), ErrorCode> { self.bus()?.launch_entry(id) }
    fn process_name(&self, app: &El) -> Option<String> { self.bus().ok()?.process_name(app) }
    fn entry_info(&self, id: &str) -> Option<EntryInfo> { read_entry(id) }
    fn unavailable_detail(&self, _app: &str) -> Option<String> { take_unavailable_detail() }
    fn x_capture(&self, window: u32, area: Bounds) -> Result<crate::model::Picture, ErrorCode> {
        if self.session() != Session::X11 { return Err(ErrorCode::Unsupported); }
        self.x.capture(window, area)
    }
    fn capture_detail(&self) -> Option<String> { self.x.take_capture_detail().map(str::to_string) }
    fn ocr_recognizer(&self) -> Option<Arc<dyn deskhand_core::ocr::shot::Recognizer>> {
        // tesseract if it is installed (it says what to install if not), over the window picture `x_capture` takes: see `ocr`
        Some(Arc::new(crate::ocr::Tesseract::on_path()))
    }
    fn empty_tree_cause(&self, app: &str) -> Option<deskhand_core::EmptyTreeCause> {
        let enabled = Connection::session().ok().and_then(|s| A11yStatusProxyBlocking::new(&s).ok()).and_then(|p| p.is_enabled().ok());
        if enabled == Some(false) {
            return Some(deskhand_core::EmptyTreeCause::MissingAccessibility);
        }
        if deskhand_core::looks_like_chromium_app(app) {
            return Some(deskhand_core::EmptyTreeCause::ElectronOptIn);
        }
        None
    }
    fn diagnostics(&self) -> Vec<Check> {
        match Bus::connect() {
            Ok(b) => b.diagnostics(),
            Err(e) => vec![
                Check::new("accessibility bus", false, e)
                    .with_fix("deskhand needs a desktop session with the AT-SPI bus: install `at-spi2-core`, run deskhand inside the graphical session (check `echo $DBUS_SESSION_BUS_ADDRESS` is set), or start it under `dbus-run-session`"),
                Check::new("synthetic input", true, input_note(Bus::session_from_env_vars(), has_tool("xdotool"))),
            ],
        }
    }
}

/// The Linux desktop backend.
pub type LinuxPlatform = AtspiPlatform<LazyBus>;

impl LinuxPlatform {
    pub fn connect_lazily() -> Self { AtspiPlatform::new(LazyBus::default()) }
}

#[cfg(test)]
mod tests {
    use super::event_kind;

    #[test]
    fn event_names_follow_atspi_spelling() {
        let k = |i, m, d| event_kind(i, m, d);
        assert_eq!(k("org.a11y.atspi.Event.Object", "TextChanged", "insert"), "object:text-changed:insert");
        assert_eq!(k("org.a11y.atspi.Event.Object", "StateChanged", "focused"), "object:state-changed:focused");
        assert_eq!(k("org.a11y.atspi.Event.Object", "PropertyChange", "accessible-name"), "object:property-change:accessible-name");
        assert_eq!(k("org.a11y.atspi.Event.Window", "Create", ""), "window:create");
    }
}

#[cfg(test)]
mod capture_settle_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_window_seen_for_the_first_time_is_given_time_to_paint_and_an_old_one_none() {
        assert_eq!(settle_wait(Duration::ZERO), NEW_WINDOW_SETTLE);
        assert_eq!(settle_wait(Duration::from_millis(100)), NEW_WINDOW_SETTLE - Duration::from_millis(100));
        assert_eq!(settle_wait(NEW_WINDOW_SETTLE), Duration::ZERO);
        assert_eq!(settle_wait(Duration::from_secs(60)), Duration::ZERO);
    }
}
