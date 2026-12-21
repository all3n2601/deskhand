//! The daemon's end of the bridge: a socket that browser hosts connect to, and a per-browser
//! connection that turns "ask the extension" into a blocking call with a timeout.
use crate::site::SitePolicy;
use crate::upload::UploadPolicy;
use deskhand_core::{ErrorCode, Event, EventKind, EventSink, Subscription, TabOwner};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use deskhand_rpc::{Listener, Stream};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a command waits for the extension before we call the browser unavailable.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// `$DESKHAND_BRIDGE`, else `deskhand-bridge.sock` beside the daemon socket's default directory.
pub fn bridge_path() -> PathBuf {
    if let Some(p) = std::env::var_os("DESKHAND_BRIDGE") {
        return PathBuf::from(p);
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join("deskhand-bridge.sock")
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
    writer: Mutex<Stream>,
    pending: Mutex<HashMap<u64, Sender<Pending>>>,
    next: AtomicU64,
    sinks: Mutex<Vec<(u64, EventSink)>>,
    next_sink: AtomicU64,
    tabs: Mutex<Vec<Tab>>,
    alive: AtomicBool,
    sites: SitePolicy,
    uploads: UploadPolicy,
    agent: Mutex<HashMap<String, Agent>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> { m.lock().unwrap_or_else(|p| p.into_inner()) }

impl Conn {
    pub fn alive(&self) -> bool { self.alive.load(Ordering::SeqCst) }

    /// Send a command and wait for its answer. `cmd` is an object; the request id is added here.
    pub fn call(&self, mut cmd: Value) -> Result<Value, ErrorCode> {
        if !self.alive() { return Err(ErrorCode::Unavailable); }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        cmd["id"] = json!(id);
        let (tx, rx) = channel();
        lock(&self.pending).insert(id, tx);
        let line = format!("{cmd}\n");
        if lock(&self.writer).write_all(line.as_bytes()).is_err() {
            lock(&self.pending).remove(&id);
            return Err(ErrorCode::Unavailable);
        }
        let r = rx.recv_timeout(CALL_TIMEOUT);
        lock(&self.pending).remove(&id);
        match r {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(code)) => Err(ErrorCode::from_code(&code).unwrap_or(ErrorCode::Unsupported)),
            Err(_) => Err(ErrorCode::Unavailable),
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
        let _ = lock(&self.writer).write_all(format!("{cmd}\n").as_bytes());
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
    }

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
                let _ = conn.call(json!({"cmd": "watch", "on": false}));
            }
        }))
    }

    fn handle(&self, msg: Value) {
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
        let _ = lock(&self.writer).shutdown(std::net::Shutdown::Both);
    }
}

#[derive(Default)]
struct Shared {
    browsers: Mutex<HashMap<String, Arc<Conn>>>,
}

/// All browsers currently attached to this daemon. Cheap to clone.
#[derive(Clone, Default)]
pub struct BrowserBridge {
    shared: Arc<Shared>,
    sites: SitePolicy,
    uploads: UploadPolicy,
}

impl BrowserBridge {
    /// A bridge that lets agents see and act only on pages `sites` allows. `Default` allows none.
    pub fn new(sites: SitePolicy) -> Self { Self { shared: Arc::default(), sites, uploads: UploadPolicy::default() } }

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

    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<_> = lock(&self.shared.browsers).iter().filter(|(_, c)| c.alive()).map(|(n, _)| n.clone()).collect();
        v.sort();
        v
    }

    /// Accept host connections on `listener` until `stop` is set.
    pub fn serve(&self, listener: Listener, stop: Arc<AtomicBool>) -> std::io::Result<()> {
        listener.set_nonblocking(true)?;
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok(stream) => {
                    let me = self.clone();
                    std::thread::spawn(move || me.connection(stream));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Hosts get a name from their hello. Names are a closed set: a host cannot register as
    /// anything else, so it cannot shadow a desktop app that is not a browser.
    fn connection(&self, stream: Stream) {
        let _ = stream.set_nonblocking(false);
        let Ok(writer) = stream.try_clone() else { return };
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        if reader.read_line(&mut first).unwrap_or(0) == 0 { return; }
        let Ok(hello) = serde_json::from_str::<Value>(&first) else { return };
        if hello.get("type").and_then(Value::as_str) != Some("hello") { return; }
        let name = match hello.get("browser").and_then(Value::as_str) {
            Some("chrome") => "Chrome",
            Some("chromium") => "Chromium",
            Some("firefox") => "Firefox",
            _ => return,
        };
        let conn = Arc::new(Conn {
            name: name.to_string(),
            writer: Mutex::new(writer),
            pending: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
            sinks: Mutex::new(vec![]),
            next_sink: AtomicU64::new(1),
            tabs: Mutex::new(vec![]),
            alive: AtomicBool::new(true),
            sites: self.sites.clone(),
            uploads: self.uploads.clone(),
            agent: Mutex::new(HashMap::new()),
        });
        // a newer connection replaces an older one for the same browser
        if let Some(old) = lock(&self.shared.browsers).insert(name.to_string(), Arc::clone(&conn)) {
            old.close();
        }
        let _ = writeln!(lock(&conn.writer), "{}", json!({"type": "ready"}));

        for line in reader.lines() {
            let Ok(line) = line else { break };
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                conn.handle(v);
            }
        }
        conn.close();
        let mut map = lock(&self.shared.browsers);
        if map.get(name).is_some_and(|c| Arc::ptr_eq(c, &conn)) {
            map.remove(name);
        }
    }
}
