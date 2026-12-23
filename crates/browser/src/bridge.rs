//! The daemon's end of the bridge: a socket that browser hosts connect to, and a per-browser
//! connection that turns "ask the extension" into a blocking call with a timeout.
use crate::liveness::{ago, Health, Liveness, Timing};
use crate::peer::{BridgeAuth, PeerFacts, Refusal, HANDSHAKE_TIMEOUT, MAX_AUTH_LINE, MAX_HELLO_LINE};
use crate::site::SitePolicy;
use crate::upload::UploadPolicy;
use deskhand_core::{Clock, ErrorCode, Event, EventKind, EventSink, Subscription, SystemClock, TabOwner};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use deskhand_rpc::{read_bounded_line, read_bounded_line_with_terminator, Listener, Stream};
use std::io::{BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::cell::RefCell;
use std::sync::mpsc::{channel, sync_channel, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a command waits for the extension before we call the browser unavailable.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// How long after a browser's connection went away its name is still served by the bridge (answering `unavailable`,
/// "reconnecting") instead of falling through to the desktop backend's view of the person's own browser window. The
/// extension's reconnect backoff tops out at 30 s; this is twice that.
pub const RECONNECT_GRACE_MS: u64 = 60_000;
/// After this long without a connection `doctor` stops saying the extension is reconnecting by itself.
pub const STALE_DETACHED_MS: u64 = 10 * 60_000;

/// Maximum concurrent connections accepted by the browser bridge (audit B5).
/// Bounds the threads spawned per connection (reader, writer, optional probe, handshake timer).
pub const MAX_BRIDGE_CONNECTIONS: usize = 16;

/// Parse the browser bridge `hello` line. Returns `(browser_name, supports_ping)`.
/// Names are a closed set so a host cannot shadow non-browser desktop apps.
pub fn parse_hello_line(line: &[u8]) -> Option<(&'static str, bool)> {
    if line.len() as u64 > MAX_HELLO_LINE {
        return None;
    }
    let hello: Value = serde_json::from_slice(line).ok()?;
    if hello.get("type").and_then(Value::as_str) != Some("hello") {
        return None;
    }
    let name = match hello.get("browser").and_then(Value::as_str) {
        Some("chrome") => "Chrome",
        Some("chromium") => "Chromium",
        Some("firefox") => "Firefox",
        _ => return None,
    };
    // R6.6: an extension that answers pings says so; one that does not is never pinged or judged by them
    let pings = hello.get("ping").and_then(Value::as_u64).is_some_and(|v| v >= 1);
    Some((name, pings))
}

/// Error returned when parsing a bridge message line from a native host.
#[derive(Debug)]
pub enum BridgeLineError {
    Oversize { max: usize },
    Json(serde_json::Error),
}

/// Parse one body line sent from the native host, rejecting oversize lines before JSON decoding.
pub fn parse_message_line(line: &[u8]) -> Result<Value, BridgeLineError> {
    if line.len() > crate::host::MAX_FROM_BROWSER {
        return Err(BridgeLineError::Oversize { max: crate::host::MAX_FROM_BROWSER });
    }
    serde_json::from_slice(line).map_err(BridgeLineError::Json)
}

/// RAII slot guarding `MAX_BRIDGE_CONNECTIONS` so early returns and panics always free the slot.
struct ConnSlot(Arc<AtomicUsize>);
impl ConnSlot {
    fn try_acquire(open: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        let mut cur = open.load(Ordering::SeqCst);
        loop {
            if cur >= max {
                return None;
            }
            match open.compare_exchange_weak(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return Some(Self(Arc::clone(open))),
                Err(next) => cur = next,
            }
        }
    }
}
impl Drop for ConnSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// How many lines may wait to be written to one browser. Commands are small and the extension is pinged every 2 s, so a
/// queue this long means the host is not reading at all: the connection is closed (the extension reconnects).
const OUTBOX: usize = 64;

thread_local! {
    /// Why the last call made on this thread to a browser failed `unavailable`, if the bridge can say more than the code
    /// does: the browser's name and the explanation (`None`: it failed, with nothing to claim about whether anything was
    /// sent). A call runs on one thread from the engine to the bridge and back, so the engine can ask right after.
    static LAST_UNAVAILABLE: RefCell<Option<(String, Option<String>)>> = const { RefCell::new(None) };
}

fn note_unavailable(app: &str, detail: Option<String>) { LAST_UNAVAILABLE.with(|l| *l.borrow_mut() = Some((app.to_string(), detail))); }
/// A call for `app` was refused because its connection ended a moment ago and the extension is reconnecting.
pub(crate) fn note_gap(app: &str) {
    note_unavailable(app, Some(format!("the deskhand extension in {app} disconnected a moment ago; it reconnects by itself{}, so try again shortly. Nothing was sent. `doctor` shows when it was last heard from",
        if matches!(app, "Chrome" | "Chromium") { ", usually within 30 s" } else { "" })));
}
/// An element action found no such element on its page (R6.10): the id is stale. The engine picks the note up like the other.
/// A call that already said why it failed (a write refused because the tab is not the session's) keeps its own words.
pub(crate) fn note_stale(app: &str, detail: String) {
    if LAST_UNAVAILABLE.with(|l| l.borrow().as_ref().is_some_and(|(a, d)| a == app && d.is_some())) { return; }
    note_unavailable(app, Some(detail));
}
/// An action was refused because its tab is not one this session opened or took over (audit B3). The words are the refusal's.
pub(crate) fn note_not_adopted(app: &str, detail: String) { note_unavailable(app, Some(detail)); }
pub(crate) fn forget_unavailable() { LAST_UNAVAILABLE.with(|l| *l.borrow_mut() = None); }

/// What the bridge can say about the browser call that just failed `unavailable` on this thread (and forgets it).
/// `None` when the last call on this thread did not go to the browser `app`, or the bridge has nothing to add.
pub(crate) fn take_unavailable_detail(app: &str) -> Option<String> {
    LAST_UNAVAILABLE.with(|l| l.borrow_mut().take()).filter(|(a, _)| a == app).and_then(|(_, d)| d)
}

/// Where a failed call stopped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Refused before anything was put on the wire.
    BeforeSend,
    /// The command was handed to the host: it may still run.
    AfterSend,
}

/// `$DESKHAND_BRIDGE`, else `deskhand-bridge.sock` in the daemon socket's default directory
/// (`deskhand_rpc::default_runtime_dir`: never the bare shared temp dir; see there). The daemon and the native
/// host both call this, so they agree. A host copied by `deskhand browser install` before this change looks in the
/// shared temp dir when `$XDG_RUNTIME_DIR` is unset and will not find a new daemon's socket until
/// `deskhand browser install` is run again; the extension reconnects once it is (see docs/trust.md).
pub fn bridge_path() -> PathBuf {
    if let Some(p) = std::env::var_os("DESKHAND_BRIDGE") {
        return PathBuf::from(p);
    }
    deskhand_rpc::default_runtime_dir().join("deskhand-bridge.sock")
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Tab {
    pub tab: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub active: bool,
    /// The tab is the one showing in its window (not necessarily the focused window): it can be photographed.
    /// `None` from an extension that predates it: then the tab's `active` stands in.
    #[serde(default)]
    pub showing: Option<bool>,
    /// The browser says the tab is still loading a page.
    #[serde(default)]
    pub loading: bool,
}

impl Tab {
    pub fn is_showing(&self) -> bool { self.showing.unwrap_or(self.active) }
}

type Pending = Result<Value, String>;

/// The tabs one session works in (wave2/browser). A tab it opened is `created`; a tab of the person's that it
/// took over with `select_tab` is `adopted`. `current` is the one `tree` reads and keys and navigation go to.
#[derive(Default)]
struct Agent {
    created: HashSet<i64>,
    adopted: HashSet<i64>,
    current: Option<i64>,
    /// Requests for credentials still open (see `BrowserOp::RequestCredentials`): the ticket the extension gave, and the ids the
    /// agent knows the fields by, in the order they were asked for, and the origin the person was shown. Kept here so a session can only ask about its own.
    tickets: HashMap<String, (Vec<String>, String)>,
}

/// One connected browser.
pub struct Conn {
    pub name: String,
    /// Lines for the host go through a queue to a thread that does the (possibly blocking) write, so a host that has
    /// stopped reading never holds a caller, the reader or any lock.
    out: SyncSender<String>,
    /// A handle on the socket, outside every lock, to close it with while a write is blocked.
    shutdown: Stream,
    pending: Mutex<HashMap<u64, Sender<Pending>>>,
    next: AtomicU64,
    sinks: Mutex<Vec<(u64, EventSink)>>,
    next_sink: AtomicU64,
    tabs: Mutex<Vec<Tab>>,
    alive: AtomicBool,
    sites: SitePolicy,
    uploads: UploadPolicy,
    agent: Mutex<HashMap<String, Agent>>,
    /// R6.2: for each tab, the frames of another origin its last read went into, and how many nodes the page itself had then (the
    /// frames are numbered after them): what an id past the page's own nodes refers to.
    xroutes: Mutex<HashMap<i64, (usize, Vec<crate::xframes::XFrame>)>>,
    /// R6.6: whether the extension still answers pings, and when it was last heard from.
    live: Mutex<Liveness>,
    clock: SharedClock,
}

/// The clock liveness is judged by: the system's monotonic clock, or a hand-moved one in tests.
pub type SharedClock = Arc<dyn Clock + Send + Sync>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> { m.lock().unwrap_or_else(|p| p.into_inner()) }

impl Conn {
    pub fn alive(&self) -> bool { self.alive.load(Ordering::SeqCst) }

    fn now(&self) -> u64 { self.clock.monotonic_ms() }

    /// R6.6: whether the extension answers pings right now (`Unprobed` for one that predates them).
    pub fn health(&self) -> Health { lock(&self.live).health(self.now()) }

    /// How long ago anything was heard from the extension, in milliseconds.
    pub fn heard_ago_ms(&self) -> u64 { lock(&self.live).heard_ago_ms(self.now()) }

    /// How many pings the extension has answered on this connection.
    pub fn pongs(&self) -> u64 { lock(&self.live).pongs() }

    /// When (on the bridge's clock) anything was last heard from the extension.
    fn last_heard_ms(&self) -> u64 { lock(&self.live).last_heard_ms() }

    /// What to tell an agent whose call failed `unavailable` at `phase`, if the extension stopped answering is why. A
    /// connection that closed, a write that failed or a timeout with the extension answering say nothing: what became of
    /// the command is not known, and nothing is claimed.
    fn detail_for(&self, phase: Phase) -> Option<String> {
        let Health::Silent { for_ms } = self.health() else { return None };
        if !self.alive() { return None; }
        let when = if matches!(self.name.as_str(), "Chrome" | "Chromium") { "usually within 30 s, " } else { "" };
        let sent = match phase {
            Phase::BeforeSend => "Nothing was sent.",
            Phase::AfterSend => "It was already sent and may still complete: check the page state before retrying anything that changes it.",
        };
        Some(format!(
            "the deskhand extension in {} has not answered for {}; it reconnects by itself, {when}so try again shortly. {sent} `doctor` shows when it was last heard from",
            self.name, ago(for_ms)
        ))
    }

    /// Queue a line for the host. False if it could not be (the connection is gone; or the host is not reading and the
    /// queue is full, which closes the connection). Never blocks.
    fn send_line(&self, line: String) -> bool {
        match self.out.try_send(line) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => { self.close(); false }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// One probe step: send a ping if one is due, and wake every waiting call once the extension has gone silent
    /// (so they say `unavailable` now rather than at the end of `CALL_TIMEOUT`). Returns false once the connection is closed.
    pub fn probe(&self) -> bool {
        if !self.alive() { return false; }
        let now = self.now();
        let (due, silent) = { let l = lock(&self.live); (l.ping_due(now), l.silent(now)) };
        if silent { lock(&self.pending).clear(); }
        if due {
            lock(&self.live).pinged(now);
            if !self.send_line(format!("{}\n", json!({"type": "ping"}))) { return false; }
        }
        true
    }

    /// Send a command and wait for its answer. `cmd` is an object; the request id is added here.
    pub fn call(&self, cmd: Value) -> Result<Value, ErrorCode> {
        forget_unavailable();
        self.exchange(cmd).map_err(|(code, phase)| {
            if code == ErrorCode::Unavailable { note_unavailable(&self.name, self.detail_for(phase)); }
            code
        })
    }

    /// `call` for cleanup whose failure nobody hears of: it leaves no note for the engine to pick up.
    pub(crate) fn call_quiet(&self, cmd: Value) { let _ = self.exchange(cmd); }

    fn exchange(&self, mut cmd: Value) -> Result<Value, (ErrorCode, Phase)> {
        let early = |code| (code, Phase::BeforeSend);
        if !self.alive() { return Err(early(ErrorCode::Unavailable)); }
        // R6.6: an extension that stopped answering pings is not sent anything: the call would only wait out the timeout
        if lock(&self.live).silent(self.now()) { return Err(early(ErrorCode::Unavailable)); }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        cmd["id"] = json!(id);
        let (tx, rx) = channel();
        lock(&self.pending).insert(id, tx);
        if !self.send_line(format!("{cmd}\n")) {
            lock(&self.pending).remove(&id);
            return Err(early(ErrorCode::Unavailable));
        }
        let r = rx.recv_timeout(CALL_TIMEOUT);
        lock(&self.pending).remove(&id);
        match r {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(code)) => Err((ErrorCode::from_code(&code).unwrap_or(ErrorCode::Unsupported), Phase::AfterSend)),
            Err(_) => Err((ErrorCode::Unavailable, Phase::AfterSend)),
        }
    }

    /// Refresh and return the tab list. Event ids are mapped through the latest list.
    pub fn tabs(&self) -> Result<Vec<Tab>, ErrorCode> {
        let v = self.call(json!({"cmd": "tabs"}))?;
        let tabs: Vec<Tab> = serde_json::from_value(v).map_err(|_| ErrorCode::Unavailable)?;
        *lock(&self.tabs) = tabs.clone();
        Ok(tabs)
    }

    /// The current tab list, without touching what element ids refer to. Used to re-check a tab's
    /// address right before acting on it.
    pub fn fetch_tabs(&self) -> Result<Vec<Tab>, ErrorCode> {
        let v = self.call(json!({"cmd": "tabs"}))?;
        serde_json::from_value(v).map_err(|_| ErrorCode::Unavailable)
    }

    pub fn sites(&self) -> &SitePolicy { &self.sites }

    /// Which local files may be put in a page's file field (none unless the person listed folders).
    pub fn uploads(&self) -> &UploadPolicy { &self.uploads }

    /// Send a command without waiting for the answer (which is then ignored): for cleanup while a lock is
    /// held, where the browser being slow must not hold everything else up.
    pub fn notify(&self, mut cmd: Value) {
        if !self.alive() { return; }
        cmd["id"] = json!(self.next.fetch_add(1, Ordering::SeqCst));
        self.send_line(format!("{cmd}\n"));
    }

    // ---- wave2/browser: which tabs are each session's ----
    // Keyed by session (the hub's session id; "" for an in-process engine with no sessions), so one agent
    // cannot navigate, close, select or read through another agent's tabs.

    /// Who opened `tab`, if it is one of `session`'s.
    pub fn owner_of(&self, session: &str, tab: i64) -> Option<TabOwner> {
        let a = lock(&self.agent);
        let mine = a.get(session)?;
        if mine.created.contains(&tab) { Some(TabOwner::Created) } else if mine.adopted.contains(&tab) { Some(TabOwner::Adopted) } else { None }
    }

    /// Whether some session other than `session` has `tab` as its own.
    pub fn owned_by_other(&self, session: &str, tab: i64) -> bool {
        lock(&self.agent).iter().any(|(s, t)| s != session && (t.created.contains(&tab) || t.adopted.contains(&tab)))
    }

    /// Record `tab` as `session`'s. A tab it created stays created even if it is selected later.
    pub fn claim(&self, session: &str, tab: i64, owner: TabOwner) {
        let mut a = lock(&self.agent);
        let mine = a.entry(session.to_string()).or_default();
        match owner {
            TabOwner::Created => { mine.adopted.remove(&tab); mine.created.insert(tab); }
            TabOwner::Adopted => if !mine.created.contains(&tab) { mine.adopted.insert(tab); },
        }
    }

    /// Forget `tab` for `session` (closed, released, or reverted).
    pub fn forget(&self, session: &str, tab: i64) {
        let mut a = lock(&self.agent);
        if let Some(mine) = a.get_mut(session) {
            mine.created.remove(&tab);
            mine.adopted.remove(&tab);
            if mine.current == Some(tab) { mine.current = None; }
        }
    }

    /// The tab `session` is working in, if one is chosen.
    pub fn current_tab(&self, session: &str) -> Option<i64> { lock(&self.agent).get(session).and_then(|m| m.current) }

    /// Open a request for credentials for `session`; at most one at a time (a person is asked for one thing at once).
    pub fn open_ticket(&self, session: &str, ticket: &str, ids: Vec<String>, origin: String) -> bool {
        let mut a = lock(&self.agent);
        let mine = a.entry(session.to_string()).or_default();
        if !mine.tickets.is_empty() { return false; }
        mine.tickets.insert(ticket.to_string(), (ids, origin));
        true
    }
    /// The ids and the origin of an open request of `session`.
    pub fn ticket(&self, session: &str, ticket: &str) -> Option<(Vec<String>, String)> { lock(&self.agent).get(session).and_then(|m| m.tickets.get(ticket).cloned()) }
    /// The request is over (answered, withdrawn or failed).
    pub fn close_ticket(&self, session: &str, ticket: &str) { if let Some(m) = lock(&self.agent).get_mut(session) { m.tickets.remove(ticket); } }
    /// The open request of `session`, if any.
    pub fn open_tickets(&self, session: &str) -> Vec<String> { lock(&self.agent).get(session).map(|m| m.tickets.keys().cloned().collect()).unwrap_or_default() }

    pub fn set_current(&self, session: &str, tab: i64) { lock(&self.agent).entry(session.to_string()).or_default().current = Some(tab); }

    /// `session` no longer has a tab it is working in (its lease lapsed); the tabs stay its own.
    pub fn clear_current(&self, session: &str) {
        if let Some(mine) = lock(&self.agent).get_mut(session) { mine.current = None; }
    }

    /// Drop tabs the browser no longer has (the person closed them), so a reused id is never mistaken
    /// for one of ours.
    pub fn prune(&self, tabs: &[Tab]) {
        let mut a = lock(&self.agent);
        let live = |id: &i64| tabs.iter().any(|t| t.tab == *id);
        for mine in a.values_mut() {
            mine.created.retain(live);
            mine.adopted.retain(live);
            if mine.current.is_some_and(|c| !live(&c)) { mine.current = None; }
        }
        lock(&self.xroutes).retain(|t, _| live(t));
    }

    /// R6.2: the frames of another origin the last read of `tab` went into (`kids` is the number of nodes the page itself had).
    pub(crate) fn set_xroutes(&self, tab: i64, kids: usize, frames: Vec<crate::xframes::XFrame>) {
        let mut m = lock(&self.xroutes);
        if frames.is_empty() { m.remove(&tab); } else { m.insert(tab, (kids, frames)); }
    }

    /// The frames of another origin `tab` was last read with, and the number of the page's own nodes at that read.
    pub(crate) fn xroutes(&self, tab: i64) -> Option<(usize, Vec<crate::xframes::XFrame>)> { lock(&self.xroutes).get(&tab).cloned() }

    /// The tab list as of the last `tabs()` call (what element ids in the last tree refer to).
    pub fn known_tabs(&self) -> Vec<Tab> { lock(&self.tabs).clone() }

    /// Start forwarding page events to `sink` until the guard is dropped.
    pub fn subscribe(self: &Arc<Self>, sink: EventSink) -> Result<Subscription, ErrorCode> {
        let id = self.next_sink.fetch_add(1, Ordering::SeqCst);
        let first = {
            let mut s = lock(&self.sinks);
            s.push((id, sink));
            s.len() == 1
        };
        if first {
            if let Err(e) = self.call(json!({"cmd": "watch", "on": true})) {
                lock(&self.sinks).retain(|(i, _)| *i != id);
                return Err(e);
            }
        }
        let conn = Arc::clone(self);
        Ok(Subscription::new(move || {
            let last = {
                let mut s = lock(&conn.sinks);
                s.retain(|(i, _)| *i != id);
                s.is_empty()
            };
            if last && conn.alive() {
                conn.call_quiet(json!({"cmd": "watch", "on": false}));
            }
        }))
    }

    fn handle(&self, msg: Value) {
        let now = self.now();
        match msg.get("type").and_then(Value::as_str) {
            Some("pong") => return lock(&self.live).pong(now),
            Some("ping") => {
                // the extension's own watchdog asks whether the daemon is there
                lock(&self.live).heard(now);
                // never blocks: a host that is not reading must not stop this thread reading what the host sends
                let _ = self.out.try_send(format!("{}\n", json!({"type": "pong"})));
                return;
            }
            _ => lock(&self.live).heard(now),
        }
        if let Some(id) = msg.get("id").and_then(Value::as_u64) {
            if let Some(tx) = lock(&self.pending).remove(&id) {
                let r = match msg.get("err").and_then(Value::as_str) {
                    Some(code) => Err(code.to_string()),
                    None => Ok(msg.get("ok").cloned().unwrap_or(Value::Null)),
                };
                let _ = tx.send(r);
            }
        } else if msg.get("type").and_then(Value::as_str) == Some("event") {
            self.dispatch_event(&msg);
        }
    }

    fn dispatch_event(&self, msg: &Value) {
        #[derive(Deserialize)]
        struct Raw {
            kind: EventKind,
            id: Option<String>,
            role: Option<String>,
            title: Option<String>,
            value: Option<String>,
        }
        let Ok(raw) = serde_json::from_value::<Raw>(msg.get("event").cloned().unwrap_or(Value::Null)) else { return };
        // Events from a page we may not look at are dropped, and so are events that do not say where they came from.
        match msg.get("url").and_then(Value::as_str) {
            Some(url) if self.sites.allows_url(url) => {}
            _ => return,
        }
        let tab = msg.get("tab").and_then(Value::as_i64);
        // the page reports an element id relative to its own root; ours is "<tab index>.<that>"
        let id = match (&raw.id, tab) {
            (Some(rel), Some(t)) => lock(&self.tabs).iter().position(|x| x.tab == t).map(|i| format!("{i}.{rel}")),
            _ => None,
        };
        let mut ev = Event::new(&self.name, raw.kind);
        ev.id = id;
        ev.role = raw.role;
        ev.title = raw.title;
        ev.value = raw.value;
        let sinks: Vec<EventSink> = lock(&self.sinks).iter().map(|(_, s)| Arc::clone(s)).collect();
        for s in sinks { s(ev.clone()) }
    }

    fn close(&self) {
        self.alive.store(false, Ordering::SeqCst);
        // wake every waiter: dropping the senders makes recv_timeout fail immediately
        lock(&self.pending).clear();
        let _ = self.shutdown.shutdown(std::net::Shutdown::Both); // not under any lock: a write may be blocked
    }
}

/// The thread that writes to one host: it alone waits on a host that is not reading, and ends when the connection is
/// closed (the write then fails) or dropped.
fn spawn_writer(mut w: Stream) -> SyncSender<String> {
    let (tx, rx) = sync_channel::<String>(OUTBOX);
    std::thread::spawn(move || {
        for line in rx {
            if w.write_all(line.as_bytes()).is_err() { break; }
        }
    });
    tx
}

#[derive(Default)]
struct Shared {
    browsers: Mutex<HashMap<String, Arc<Conn>>>,
    /// Browsers that were attached and are not now. For `doctor`, and for serving the name while it reconnects.
    gone: Mutex<HashMap<String, Gone>>,
    /// Peers the bridge turned away (B1), for `doctor` and for the audit log.
    refusals: Mutex<RefusalLog>,
}

/// How many refused peers are written to the audit log per minute before the rest are only counted (a process that
/// reconnects in a loop must not fill the log).
const REFUSALS_LOGGED_PER_MINUTE: u32 = 10;

#[derive(Default)]
struct RefusalLog {
    total: u64,
    /// Of `total`, the connections closed because the bridge was at its connection cap.
    over_cap: u64,
    window_start_ms: u64,
    logged_in_window: u32,
    /// Refused since the last one that was written to the audit log.
    suppressed: u64,
    /// When the last was refused (monotonic ms), and why.
    last: Option<(u64, String)>,
}

/// A peer the bridge refused: what to write to the audit log. Never holds a secret or anything the peer sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerRefusal {
    /// A short stable word (`wrong_user`, `not_the_host`, `no_secret`, `bad_secret`, ...).
    pub code: &'static str,
    pub detail: String,
    /// The process the kernel named, if it did.
    pub peer_pid: Option<u32>,
    /// More were refused since the last one reported, and were not reported (rate limit).
    pub suppressed: u64,
}

/// A browser whose connection went away (monotonic ms).
#[derive(Clone, Copy)]
struct Gone {
    /// When it was last heard from.
    heard: u64,
    /// When the connection was seen to end.
    detached: u64,
}

/// All browsers currently attached to this daemon. Cheap to clone.
#[derive(Clone)]
pub struct BrowserBridge {
    shared: Arc<Shared>,
    sites: SitePolicy,
    uploads: UploadPolicy,
    timing: Timing,
    clock: SharedClock,
    /// Who may connect. `None` accepts nobody (`serve` refuses to start): there is no unauthenticated mode.
    auth: Option<BridgeAuth>,
    /// How long a peer has to finish the handshake (`HANDSHAKE_TIMEOUT`; tests shorten it).
    handshake: Duration,
    /// Where refused peers are reported, to be written to the audit log.
    refused: Option<Sender<PeerRefusal>>,
}

impl Default for BrowserBridge {
    fn default() -> Self { Self::new(SitePolicy::default()) }
}

/// What `doctor` says about one browser (R6.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserStatus {
    pub name: String,
    /// Attached now; else it was, and went away.
    pub attached: bool,
    pub heard_ago_ms: u64,
    /// `Unprobed` for a browser that is not attached.
    pub health: Health,
}

impl BrowserStatus {
    /// What `doctor` says about a browser that is attached, after its name: when it was last heard from and whether it answers.
    pub fn note(&self) -> String {
        let heard = format!("last heard from {} ago", ago(self.heard_ago_ms));
        match self.health {
            Health::Answering => format!("{heard}, answers pings"),
            Health::Unprobed => format!("{heard}; its extension predates pings (update it to get the health check)"),
            Health::Silent { .. } => format!("not answering pings, {heard}: the extension is reconnecting; calls fail at once until it is back"),
        }
    }

    /// One line for `doctor` about a browser that went away.
    pub fn line(&self) -> String {
        if self.attached { return format!("{} {}", self.name, self.note()); }
        // Right after the connection ended its extension is most likely reconnecting; long after, that is no longer worth
        // claiming (the browser may be closed, or the extension removed), so say only what is known.
        if self.heard_ago_ms >= STALE_DETACHED_MS { return format!("{} not connected since {} ago", self.name, ago(self.heard_ago_ms)); }
        format!("{} detached, last heard from {} ago; its extension reconnects by itself while this daemon runs", self.name, ago(self.heard_ago_ms))
    }
}

impl BrowserBridge {
    /// A bridge that lets agents see and act only on pages `sites` allows. `Default` allows none.
    pub fn new(sites: SitePolicy) -> Self {
        Self { shared: Arc::default(), sites, uploads: UploadPolicy::default(), timing: Timing::default(), clock: Arc::new(SystemClock), auth: None, handshake: HANDSHAKE_TIMEOUT, refused: None }
    }

    /// Who may connect as a native host (B1). Without this the bridge accepts nobody.
    pub fn with_auth(mut self, auth: BridgeAuth) -> Self { self.auth = Some(auth); self }

    /// How long a peer has to finish the handshake. Tests shorten it.
    #[doc(hidden)]
    pub fn with_handshake_timeout(mut self, d: Duration) -> Self { self.handshake = d; self }

    /// Report every refused peer here (rate limited), for the daemon to write to its audit log.
    pub fn with_refusal_reports(mut self, tx: Sender<PeerRefusal>) -> Self { self.refused = Some(tx); self }

    /// How many peers were refused since the daemon started, and the last reason with how long ago it was.
    pub fn refused_peers(&self) -> (u64, Option<(u64, String)>) {
        let now = self.clock.monotonic_ms();
        let g = lock(&self.shared.refusals);
        (g.total, g.last.as_ref().map(|(at, why)| (now.saturating_sub(*at), why.clone())))
    }

    /// A connection was closed unanswered because the bridge is at its connection cap. Counted with the other refused
    /// peers (so `doctor` shows it as the last reason) and said on stderr, at most `REFUSALS_LOGGED_PER_MINUTE` times a
    /// minute. Nothing is read from the peer, so there is nothing about it to log.
    fn note_over_cap(&self) {
        let now = self.clock.monotonic_ms();
        let say = {
            let mut g = lock(&self.shared.refusals);
            g.total += 1;
            g.over_cap += 1;
            g.last = Some((now, format!("over_capacity: {MAX_BRIDGE_CONNECTIONS} bridge connections are already open")));
            if now.saturating_sub(g.window_start_ms) >= 60_000 || g.total == 1 { g.window_start_ms = now; g.logged_in_window = 0; }
            if g.logged_in_window < REFUSALS_LOGGED_PER_MINUTE {
                g.logged_in_window += 1;
                Some(g.over_cap)
            } else {
                None
            }
        };
        if let Some(n) = say {
            eprintln!("warning: browser bridge refused a connection: {MAX_BRIDGE_CONNECTIONS} are already open ({n} refused for this reason so far)");
        }
    }

    /// How many connections were closed unanswered because the bridge was at its connection cap.
    pub fn over_cap_refusals(&self) -> u64 { lock(&self.shared.refusals).over_cap }

    fn note_refused(&self, r: &Refusal, facts: &PeerFacts) {
        let now = self.clock.monotonic_ms();
        let report = {
            let mut g = lock(&self.shared.refusals);
            g.total += 1;
            g.last = Some((now, format!("{}: {}", r.code(), r.detail())));
            if now.saturating_sub(g.window_start_ms) >= 60_000 || g.total == 1 { g.window_start_ms = now; g.logged_in_window = 0; }
            if g.logged_in_window < REFUSALS_LOGGED_PER_MINUTE {
                g.logged_in_window += 1;
                Some(std::mem::take(&mut g.suppressed))
            } else {
                g.suppressed += 1;
                None
            }
        };
        if let (Some(suppressed), Some(tx)) = (report, &self.refused) {
            let _ = tx.send(PeerRefusal { code: r.code(), detail: r.detail(), peer_pid: facts.cred.pid, suppressed });
        }
    }

    /// How often extensions are pinged and when one that does not answer is called silent (R6.6). Tests shorten it.
    pub fn with_timing(mut self, timing: Timing) -> Self { self.timing = timing; self }

    /// The clock liveness is judged by (tests move one by hand).
    pub fn with_clock(mut self, clock: SharedClock) -> Self { self.clock = clock; self }

    /// Every browser attached now, then every one that was and went away, by name.
    pub fn status(&self) -> Vec<BrowserStatus> {
        let now = self.clock.monotonic_ms();
        // A connection is marked dead before it is taken out of the map and noted in `gone`: one that is dead and still
        // in the map is listed as detached, so a browser is never in neither list for the moment in between.
        let mut v: Vec<BrowserStatus> = lock(&self.shared.browsers).values()
            .map(|c| if c.alive() {
                BrowserStatus { name: c.name.clone(), attached: true, heard_ago_ms: c.heard_ago_ms(), health: c.health() }
            } else {
                BrowserStatus { name: c.name.clone(), attached: false, heard_ago_ms: c.heard_ago_ms(), health: Health::Unprobed }
            }).collect();
        let listed: HashSet<String> = v.iter().map(|s| s.name.clone()).collect();
        for (name, g) in lock(&self.shared.gone).iter().filter(|(n, _)| !listed.contains(*n)) {
            v.push(BrowserStatus { name: name.clone(), attached: false, heard_ago_ms: now.saturating_sub(g.heard), health: Health::Unprobed });
        }
        v.sort_by(|a, b| (!a.attached, &a.name).cmp(&(!b.attached, &b.name)));
        v
    }

    /// The sites this bridge lets agents reach.
    pub fn sites(&self) -> &SitePolicy { &self.sites }

    /// The folders files may be uploaded from.
    pub fn uploads(&self) -> &UploadPolicy { &self.uploads }

    /// The folders files may be uploaded from (`browser_upload_file`). Without this, none.
    pub fn with_uploads(mut self, uploads: UploadPolicy) -> Self { self.uploads = uploads; self }

    /// A live connection for this browser name ("Chrome", "Firefox", ...).
    pub fn get(&self, name: &str) -> Option<Arc<Conn>> {
        lock(&self.shared.browsers).get(name).filter(|c| c.alive()).cloned()
    }

    /// Whether a connection for `name` ended within `RECONNECT_GRACE_MS` and none has replaced it yet: its extension is
    /// most likely reconnecting. Calls for it answer `unavailable` meanwhile; they must not fall through to the desktop
    /// backend's view of the person's own window.
    pub fn recently_detached(&self, name: &str) -> bool {
        let now = self.clock.monotonic_ms();
        // A connection is marked dead before it is taken out of the map and noted in `gone`. In that gap the
        // browser is neither attached nor remembered, so a call found nothing and fell through to the desktop
        // (`not_found`, and the person's own window). A dead connection still in the map is detached already.
        let closing = lock(&self.shared.browsers).get(name).is_some_and(|c| !c.alive());
        if closing { return true; }
        // one lock at a time: the close path takes `browsers` and then `gone`
        let noted = lock(&self.shared.gone).get(name).is_some_and(|g| now.saturating_sub(g.detached) < RECONNECT_GRACE_MS);
        noted && lock(&self.shared.browsers).get(name).is_none_or(|c| !c.alive())
    }

    /// Whether the end of `name`'s connection is fully on record: it is out of the map and its detach time is noted.
    /// `recently_detached` is also true in the moment before that (a dead connection still in the map), so a test that
    /// moves a manual clock by the grace waits for this, or the detach time would be stamped after the move.
    #[doc(hidden)]
    pub fn detach_noted(&self, name: &str) -> bool {
        // the close path removes the connection and notes it under the map's lock: once it is out of the map, the note is in
        // Both locks are held at once on purpose (`browsers` then `gone`, the close path's order): do not split this into two checks.
        lock(&self.shared.browsers).get(name).is_none() && lock(&self.shared.gone).contains_key(name)
    }

    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<_> = lock(&self.shared.browsers).iter().filter(|(_, c)| c.alive()).map(|(n, _)| n.clone()).collect();
        v.sort();
        v
    }

    /// A peer failed authentication: close it without an answer, count it and report it.
    fn refuse(&self, r: &Refusal, facts: &PeerFacts, socket: &Stream) {
        let _ = socket.shutdown(std::net::Shutdown::Both);
        self.note_refused(r, facts);
    }

    /// Accept host connections on `listener` until `stop` is set.
    pub fn serve(&self, listener: Listener, stop: Arc<AtomicBool>) -> std::io::Result<()> {
        if self.auth.is_none() {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "the browser bridge has no peer authentication configured, so it accepts nobody (BrowserBridge::with_auth)"));
        }
        listener.set_nonblocking(true)?;
        let open = Arc::new(AtomicUsize::new(0));
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok(stream) => {
                    let Some(slot) = ConnSlot::try_acquire(&open, MAX_BRIDGE_CONNECTIONS) else {
                        // Over the connection cap: close unanswered without spawning threads (audit B5).
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                        self.note_over_cap();
                        continue;
                    };
                    let me = self.clone();
                    std::thread::spawn(move || {
                        let _slot = slot;
                        me.connection(stream);
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Hosts get a name from their hello. Names are a closed set: a host cannot register as
    /// anything else, so it cannot shadow a desktop app that is not a browser.
    ///
    /// Before any of that the peer is authenticated (B1, see `peer`): the kernel must name it as this user running an
    /// installed deskhand native host, its first line must be the daemon's session secret, and the kernel must still name
    /// the same process after it has said so. Anything else is closed without an answer and reported.
    fn connection(&self, stream: Stream) {
        let Some(auth) = &self.auth else { return };
        let _ = stream.set_nonblocking(false);
        let (Ok(writer), Ok(shutdown), Ok(cutoff)) = (stream.try_clone(), stream.try_clone(), stream.try_clone()) else { return };

        // 1. who is on the other end, before a byte is read
        let facts = auth.probe(&stream);
        if let Err(r) = auth.judge_peer(&facts) { return self.refuse(&r, &facts, &shutdown); }

        // 2. the handshake has a deadline: a peer that says nothing is cut off, not waited for
        let done = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        {
            let (done, timed_out, limit) = (Arc::clone(&done), Arc::clone(&timed_out), self.handshake);
            std::thread::spawn(move || {
                let t0 = std::time::Instant::now();
                while t0.elapsed() < limit {
                    if done.load(Ordering::Relaxed) { return; }
                    std::thread::sleep(Duration::from_millis(20));
                }
                if !done.swap(true, Ordering::Relaxed) {
                    timed_out.store(true, Ordering::Relaxed);
                    let _ = cutoff.shutdown(std::net::Shutdown::Both);
                }
            });
        }
        let refuse_with = |r: Refusal| {
            let r = if timed_out.load(Ordering::Relaxed) { Refusal::Timeout } else { r };
            done.store(true, Ordering::Relaxed);
            self.refuse(&r, &facts, &shutdown);
        };

        let mut reader = BufReader::new(stream);
        // 3. the secret, on a bounded line (audit B1/B5)
        let first_bytes = match read_bounded_line_with_terminator(&mut reader, (MAX_AUTH_LINE as usize).saturating_sub(1)) {
            Ok(Some((b, true))) => b,
            _ => return refuse_with(Refusal::NoSecret),
        };
        let Ok(first) = std::str::from_utf8(&first_bytes) else { return refuse_with(Refusal::NoSecret) };
        if let Err(r) = auth.judge_line(first) { return refuse_with(r); }
        // the process on the socket is still the one that was checked (a descriptor can be handed to another process)
        let again = auth.probe(reader.get_ref());
        if let Err(r) = auth.judge_peer(&again) { return refuse_with(r); }
        if again.cred != facts.cred && again.cred.pid.is_some() && facts.cred.pid.is_some() { return refuse_with(Refusal::PeerChanged); }

        // 4. the hello, on a bounded line (audit B1/B5)
        let hello_bytes = match read_bounded_line_with_terminator(&mut reader, (MAX_HELLO_LINE as usize).saturating_sub(1)) {
            Ok(Some((b, true))) => b,
            _ => {
                if timed_out.load(Ordering::Relaxed) { return refuse_with(Refusal::Timeout); }
                done.store(true, Ordering::Relaxed);
                return;
            }
        };
        done.store(true, Ordering::Relaxed);
        if timed_out.load(Ordering::Relaxed) { return; }
        let Some((name, pings)) = parse_hello_line(&hello_bytes) else { return };
        let conn = Arc::new(Conn {
            name: name.to_string(),
            out: spawn_writer(writer),
            shutdown,
            pending: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
            sinks: Mutex::new(vec![]),
            next_sink: AtomicU64::new(1),
            tabs: Mutex::new(vec![]),
            alive: AtomicBool::new(true),
            sites: self.sites.clone(),
            uploads: self.uploads.clone(),
            agent: Mutex::new(HashMap::new()),
            xroutes: Mutex::new(HashMap::new()),
            live: Mutex::new(Liveness::new(self.clock.monotonic_ms(), pings, self.timing)),
            clock: Arc::clone(&self.clock),
        });
        // a newer connection replaces an older one for the same browser
        // (the lock is let go before the old connection is closed: closing must never wait with every browser's lookup held)
        let old = lock(&self.shared.browsers).insert(name.to_string(), Arc::clone(&conn));
        if let Some(old) = old { old.close(); }
        lock(&self.shared.gone).remove(name);
        // `ping: 1` tells the extension the daemon answers its pings, so its watchdog may act on silence
        conn.send_line(format!("{}\n", json!({"type": "ready", "ping": 1})));
        if pings {
            let c = Arc::clone(&conn);
            let tick = Duration::from_millis((self.timing.ping_every_ms / 4).clamp(5, 250));
            std::thread::spawn(move || while c.probe() { std::thread::sleep(tick) });
        }

        while let Ok(Some(line)) = read_bounded_line(&mut reader, crate::host::MAX_FROM_BROWSER) {
            if let Ok(v) = parse_message_line(&line) {
                conn.handle(v);
            }
        }
        conn.close();
        let mut map = lock(&self.shared.browsers);
        if map.get(name).is_some_and(|c| Arc::ptr_eq(c, &conn)) {
            map.remove(name);
            lock(&self.shared.gone).insert(name.to_string(), Gone { heard: conn.last_heard_ms(), detached: self.clock.monotonic_ms() });
        }
    }
}
