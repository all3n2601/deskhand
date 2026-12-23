use crate::protocol::{wire_action, APP_ERROR, INVALID_PARAMS, PROTOCOL_VERSION};
use crate::transport::Stream;
use deskhand_core::{Action, Api, ApprovalNotice, ApprovalView, Base, Check, ErrorCode, Event, EventKind, Metrics, Node, Outcome, Recv, SettleConfig, SettleReport, Settler, TreeRead, TreeReadWire};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{BufReader, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Duration;

/// How long a call waits for its response before giving up.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest accepted daemon response line (screenshots can carry up to 12 MiB of base64 PNG).
const MAX_RESPONSE_LINE: usize = 32 << 20;

thread_local! {
    /// Why the last `Client::connect*` on this thread could not reach the socket (the io error's kind and message).
    /// `ErrorCode` has no room for it, and without it a refused symlinked `$XDG_RUNTIME_DIR` reads as "no daemon".
    static CONNECT_FAILURE: std::cell::RefCell<Option<(std::io::ErrorKind, String)>> = const { std::cell::RefCell::new(None) };
}

/// What to tell a person when a `Client::connect*` call on this thread failed with `code` for the socket at `socket`.
/// A bad socket directory (`$XDG_RUNTIME_DIR` a symlink or not `0700`) says so, as the connect check named it; a plain
/// "nobody is listening" keeps the hint to start the daemon.
pub fn unreachable_message(code: ErrorCode, socket: &Path) -> String {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};
    let hint = format!("is `deskhand daemon` running at {}?", socket.display());
    match CONNECT_FAILURE.with(|c| c.borrow().clone()) {
        Some((ConnectionRefused | NotFound, why)) => format!("{code}: {why} ({hint})"),
        Some((_, why)) => format!("{code}: {why}"),
        None => format!("{code} ({hint})"),
    }
}

/// An event received from a subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientEvent {
    /// Empty for overflow markers, which describe the whole connection.
    pub subscription: String,
    pub event: Event,
}

/// What `Client::wait_event` found.
#[derive(Debug)]
pub enum EventWait {
    Event(ClientEvent),
    Timeout,
    /// The connection is closed: no event will ever come.
    Closed,
}

/// Blocking RPC client. Implements `Api`, so it can stand in for a local `Engine`.
pub struct Client {
    writer: Stream,
    /// Responses and events arrive interleaved on one socket; a reader thread splits them.
    responses: Receiver<Value>,
    events: Receiver<ClientEvent>,
    next_id: u64,
    /// Apps this client believes it holds a lease on (the server is the authority).
    held: HashSet<String>,
    /// R7.6: windows (by id) of an app this client believes it holds a lease on. An action then takes no app lease by itself:
    /// the app's lease would fold these in and widen what was asked for.
    held_windows: std::collections::HashMap<String, HashSet<String>>,
    /// How to open the session again if the daemon goes away (set once the first connection works).
    target: Option<Target>,
    /// The connection died: the next call opens a new one first.
    broken: bool,
    /// Set by a reconnect. The new session has read nothing, so the engine has no earlier read to check
    /// an element id against (self-heal has nothing to compare with): until this client has read an app
    /// again, it will not act on it. Otherwise a stale id from before the break would be used as it is.
    reconnected: bool,
    /// Short names for the elements this client has read (R2.9). They are aliases for positions, so they
    /// stay good across a reconnect.
    refs: deskhand_core::RefTable,
    read_since_reconnect: HashSet<String>,
    /// `error.data.detail` of the last failed call (see `Api::error_detail`).
    last_detail: Option<String>,
    /// `error.data.approval` of the last call that came back `approval_required` (see `Api::approval_notice`).
    last_approval: Option<ApprovalNotice>,
    /// The approval id to send with the next `act` or `capability` (and only that one).
    approval_id: Option<String>,
    /// The id the daemon gave this client's session (`session.open`), so a lease listing can say which leases are this client's.
    session: Option<String>,
    /// R7.6: the last failed call was refused because the person took the app or window back (`error.data.holder` = `person`).
    last_person: bool,
}

#[derive(Clone)]
struct Target { path: PathBuf, name: String, allow: Option<Vec<String>>, deny: Vec<String> }

impl Client {
    /// The names this client has given to elements (see `deskhand_core::RefTable`).
    pub fn refs_mut(&mut self) -> &mut deskhand_core::RefTable { &mut self.refs }

    /// Connect, negotiate the protocol version and open a session named "client".
    pub fn connect(path: &Path) -> Result<Self, ErrorCode> {
        Self::connect_named(path, "client")
    }

    /// Like `connect`, with a name that shows up in the audit log.
    pub fn connect_named(path: &Path, name: &str) -> Result<Self, ErrorCode> {
        Self::connect_with(path, name, None, &[])
    }

    /// Never open a second session in place of a dead one: a call on a broken connection fails with `unavailable`.
    /// For a caller (replay) that must not run anything in a session whose taint, budgets, undo history and leases
    /// are not the ones it has been building up.
    pub fn without_reconnect(mut self) -> Self {
        self.target = None;
        self
    }

    /// Open a session that is narrower than the daemon's policy.
    pub fn connect_with(path: &Path, name: &str, allow: Option<&[String]>, deny: &[String]) -> Result<Self, ErrorCode> {
        let mut c = Self::open(path, name, allow, deny)?;
        c.target = Some(Target { path: path.to_path_buf(), name: name.to_string(), allow: allow.map(<[String]>::to_vec), deny: deny.to_vec() });
        Ok(c)
    }

    /// Connect without opening a session, for the one call that is the person's rather than an agent's:
    /// `resume` (lifting a stop). The daemon refuses it on a connection that has a session, which is how an
    /// agent's MCP bridge always connects. Every other call on this connection says `no_session`.
    pub fn connect_bare(path: &Path) -> Result<Self, ErrorCode> {
        Self::open_inner(path, "", None, &[], false)
    }

    fn open(path: &Path, name: &str, allow: Option<&[String]>, deny: &[String]) -> Result<Self, ErrorCode> {
        Self::open_inner(path, name, allow, deny, true)
    }

    fn open_inner(path: &Path, name: &str, allow: Option<&[String]>, deny: &[String], session: bool) -> Result<Self, ErrorCode> {
        CONNECT_FAILURE.with(|c| *c.borrow_mut() = None);
        let stream = Stream::connect(path).map_err(|e| {
            CONNECT_FAILURE.with(|c| *c.borrow_mut() = Some((e.kind(), e.to_string())));
            ErrorCode::Unavailable
        })?;
        let writer = stream.try_clone().map_err(|_| ErrorCode::Unavailable)?;
        let (resp_tx, responses) = channel();
        let (ev_tx, events) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            while let Ok(Some(line)) = crate::framing::read_bounded_line(&mut reader, MAX_RESPONSE_LINE) {
                let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
                if v["method"] == "event" {
                    let sub = v["params"]["subscription"].as_str().unwrap_or("").to_string();
                    if let Ok(event) = serde_json::from_value::<Event>(v["params"]["event"].clone()) {
                        let _ = ev_tx.send(ClientEvent { subscription: sub, event });
                    }
                } else if resp_tx.send(v).is_err() {
                    break;
                }
            }
        });
        let mut c = Self { writer, responses, events, next_id: 1, held: HashSet::new(), held_windows: Default::default(), target: None, broken: false, reconnected: false, refs: Default::default(), read_since_reconnect: HashSet::new(), last_detail: None, last_approval: None, approval_id: None, session: None, last_person: false };
        c.call("hello", json!({"protocol_version": PROTOCOL_VERSION}))?;
        // the client's own pid goes with the session so a quit never takes the app that runs this process (zoom and quit_app)
        if session {
            let v = c.call("session.open", json!({"name": name, "allow": allow, "deny": deny, "pid": std::process::id()}))?;
            c.session = v["session"].as_str().map(String::from);
        }
        Ok(c)
    }

    /// Take (or renew) the lease on `app`. `Err(Locked)` if another session holds it.
    /// Returns the granted length in ms.
    pub fn lease(&mut self, app: &str, ttl_ms: Option<u64>) -> Result<u64, ErrorCode> {
        let v = self.call("lease.acquire", json!({"app": app, "ttl_ms": ttl_ms}))?;
        self.held.insert(app.to_string());
        Ok(v["ttl_ms"].as_u64().unwrap_or(0))
    }

    pub fn release(&mut self, app: &str) -> Result<(), ErrorCode> {
        self.held.remove(app);
        self.call("lease.release", json!({"app": app})).map(|_| ())
    }

    /// R7.6: take (or renew) the lease on one window of `app`, by the id `list_windows` gave. `Err(Locked)` if another session or the
    /// person holds the window (or the app); the reason is in `error_detail`. An action on this app then needs no app lease from this client.
    ///
    /// A daemon from before window leases (protocol 0.14.0) ignores `window` and grants the whole app: its answer names no window. That is
    /// refused here (`unsupported`, with why in `error_detail`), and the app lease it granted is let go again unless this client held it
    /// before, so asking for a window never ends up holding the app.
    pub fn lease_window(&mut self, app: &str, window: &str, ttl_ms: Option<u64>) -> Result<deskhand_core::Granted, ErrorCode> {
        let had_app = self.held.contains(app);
        let v = self.call("lease.acquire", json!({"app": app, "window": window, "ttl_ms": ttl_ms}))?;
        let w: Option<deskhand_core::LeasedWindow> = v.get("window").and_then(|w| serde_json::from_value(w.clone()).ok());
        let Some(w) = w else {
            if !had_app { let _ = self.call("lease.release", json!({"app": app})); }
            self.last_detail = Some(format!("the daemon has no window leases (it is older than protocol 0.14.0 and took the lease on the whole app instead, which was let go again): update it, or lease {app}"));
            return Err(ErrorCode::Unsupported);
        };
        self.held_windows.entry(app.to_string()).or_default().insert(w.id.clone());
        Ok(deskhand_core::Granted { ttl_ms: v["ttl_ms"].as_u64().unwrap_or(0), window: Some(w) })
    }

    /// Let go of the lease on one window. Whatever the answer, what this client believes it holds of `app` is read again from the
    /// daemon afterwards: the window may have been resolved to another id when it was leased, or the lease may have lapsed or been
    /// taken back, and a stale belief would keep the client from ever taking the app's lease again.
    pub fn release_window(&mut self, app: &str, window: &str) -> Result<(), ErrorCode> {
        let r = self.call("lease.release", json!({"app": app, "window": window})).map(|_| ());
        self.resync_leases(app);
        r
    }

    /// R7.6: what this client holds of `app`, read again from the daemon (`lease.list`). The last error's detail, approval notice and
    /// person mark are kept: this is bookkeeping after a call, and the caller still reads that call's answer. Nothing changes if the
    /// daemon cannot list leases.
    fn resync_leases(&mut self, app: &str) {
        let kept = (self.last_detail.take(), self.last_approval.take(), self.last_person);
        if let (Some(own), Ok(views)) = (self.session.clone(), self.leases(Some(app))) {
            let key = deskhand_core::split_instance(app).0;
            let mine: HashSet<String> = views.iter().filter(|l| l.holder == own && l.scope == "window" && deskhand_core::split_instance(&l.app).0 == key).filter_map(|l| l.window.as_ref().map(|w| w.id.clone())).collect();
            if mine.is_empty() { self.held_windows.remove(app); } else { self.held_windows.insert(app.to_string(), mine); }
            if !views.iter().any(|l| l.holder == own && l.scope == "app" && deskhand_core::split_instance(&l.app).0 == key) { self.held.remove(app); }
        }
        (self.last_detail, self.last_approval, self.last_person) = kept;
    }

    /// R7.6: the last failed call was refused because the person took the app or a window of it back (`error.data.holder`), as the
    /// daemon found it, not as any words in the detail say.
    pub fn refused_by_person(&self) -> bool { self.last_person }

    /// The id of this client's session on the daemon (what `LeaseView::holder` says for its leases); `None` on a bare connection.
    pub fn session_id(&self) -> Option<&str> { self.session.as_deref() }

    /// Every lease (of `app`, or of all apps) and who holds it. Any connection may ask.
    pub fn leases(&mut self, app: Option<&str>) -> Result<Vec<deskhand_core::LeaseView>, ErrorCode> {
        let v = self.call("lease.list", json!({"app": app}))?;
        serde_json::from_value(v["leases"].clone()).map_err(|_| ErrorCode::Unavailable)
    }

    /// The person takes `app` (or one window) back and holds it for `ttl_ms` (default five minutes). Only a connection that never opened a
    /// session may ask (`connect_bare`); the daemon refuses an agent's, and logs it. Returns the leases it dropped.
    pub fn take_back(&mut self, app: &str, window: Option<&str>, ttl_ms: Option<u64>) -> Result<Vec<deskhand_core::LeaseView>, ErrorCode> {
        let v = self.call("lease.take_back", json!({"app": app, "window": window, "ttl_ms": ttl_ms}))?;
        serde_json::from_value(v["dropped"].clone()).map_err(|_| ErrorCode::Unavailable)
    }

    /// The person lets go of what `take_back` held. Same rule for who may ask.
    pub fn give_back(&mut self, app: &str, window: Option<&str>) -> Result<(), ErrorCode> {
        self.call("lease.give_back", json!({"app": app, "window": window})).map(|_| ())
    }

    /// The requests waiting for a person (or every one still kept, with `all`) after `since`, for an approver. Only a
    /// connection with no session may ask (`connect_bare`): the daemon refuses an agent's, and logs it. The first
    /// such call registers this connection as an approver for as long as it stays open. `client` is a label for
    /// the audit log (`cli`, `menubar`, `mcp-elicitation`), never trusted.
    pub fn approvals_list(&mut self, since: Option<u64>, all: bool, client: &str) -> Result<Vec<ApprovalView>, ErrorCode> {
        self.approvals_list_info(since, all, client).map(|(v, _)| v)
    }

    /// `approvals_list`, also returning whether the daemon is in prompt/auth-only mode (socket decisions refused).
    pub fn approvals_list_info(&mut self, since: Option<u64>, all: bool, client: &str) -> Result<(Vec<ApprovalView>, bool), ErrorCode> {
        self.approvals_list_for(since, all, client, None)
    }

    /// `approvals_list_info`; on the call that attaches this connection as an approver, `for_session` makes it an approver
    /// for that one session only (MCP elicitation): it may list and decide that session's requests and no other's, and it
    /// lets only that session's `ask` park.
    pub fn approvals_list_for(&mut self, since: Option<u64>, all: bool, client: &str, for_session: Option<&str>) -> Result<(Vec<ApprovalView>, bool), ErrorCode> {
        let v = self.call("approvals.list", json!({"since": since, "all": all, "client": client, "for_session": for_session}))?;
        let prompt_only = v["prompt_only"].as_bool().unwrap_or(false);
        let list = serde_json::from_value(v["approvals"].clone()).map_err(|_| ErrorCode::Unavailable)?;
        Ok((list, prompt_only))
    }

    /// A person's decision on one request, final. See `approvals_list` for who may call it.
    pub fn approvals_decide(&mut self, id: &str, approve: bool, client: &str) -> Result<ApprovalView, ErrorCode> {
        self.approvals_decide_with_reason(id, approve, client, None)
    }

    /// `approvals_decide`, optionally recording a sanitized human reason in the audit log.
    pub fn approvals_decide_with_reason(&mut self, id: &str, approve: bool, client: &str, reason: Option<&str>) -> Result<ApprovalView, ErrorCode> {
        let mut params = json!({"id": id, "decision": if approve { "approve" } else { "deny" }, "client": client});
        if let Some(r) = reason { params["reason"] = json!(r); }
        let v = self.call("approvals.decide", params)?;
        serde_json::from_value(v).map_err(|_| ErrorCode::Unavailable)
    }

    /// Like `call`, keeping the server's message (plugin errors carry useful ones).
    pub fn call_detailed(&mut self, method: &str, params: Value) -> Result<Value, (ErrorCode, String)> {
        self.call_inner(method, params).map_err(|(c, m)| (c, m.unwrap_or_else(|| c.as_str().to_string())))
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, ErrorCode> {
        self.call_inner(method, params).map_err(|(c, _)| c)
    }

    /// Open a new connection and session in place of a dead one. Leases are gone with the old session
    /// (the first action takes them again); subscriptions are not carried over.
    fn reconnect(&mut self) -> Result<(), ErrorCode> {
        let Some(t) = self.target.clone() else { return Err(ErrorCode::Unavailable) };
        let mut fresh = Self::open(&t.path, &t.name, t.allow.as_deref(), &t.deny)?;
        // swap the connections: `fresh` now holds the dead one, and dropping it shuts that socket down
        std::mem::swap(&mut self.writer, &mut fresh.writer);
        std::mem::swap(&mut self.responses, &mut fresh.responses);
        std::mem::swap(&mut self.events, &mut fresh.events);
        self.next_id = fresh.next_id;
        std::mem::swap(&mut self.session, &mut fresh.session);
        self.held.clear();
        self.held_windows.clear();
        self.broken = false;
        self.reconnected = true;
        self.read_since_reconnect.clear();
        Ok(())
    }

    fn call_inner(&mut self, method: &str, params: Value) -> Result<Value, (ErrorCode, Option<String>)> {
        let unavailable = (ErrorCode::Unavailable, None);
        self.last_detail = None;
        self.last_approval = None;
        self.last_person = false;
        if self.broken { self.reconnect().map_err(|c| (c, None))?; }
        let mut id = self.next_id;
        self.next_id += 1;
        let mut req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params.clone()});
        if writeln!(self.writer, "{req}").is_err() {
            // nothing reached the daemon, so it is safe to open a new connection and send it again
            self.broken = true;
            self.reconnect().map_err(|c| (c, None))?;
            id = self.next_id;
            self.next_id += 1;
            req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            writeln!(self.writer, "{req}").map_err(|_| unavailable.clone())?;
        }
        let resp = loop {
            match self.responses.recv_timeout(CALL_TIMEOUT) {
                Ok(v) if v["id"] == json!(id) => break v,
                Ok(_) => continue, // a stale or unrelated response
                // no answer in time: the daemon may still be working, and an action may yet happen
                Err(RecvTimeoutError::Timeout) => return Err((ErrorCode::Timeout, None)),
                // the connection closed after the request went out: whether it was handled is unknown,
                // so say so, but connect afresh on the next call
                Err(RecvTimeoutError::Disconnected) => { self.broken = true; return Err(unavailable.clone()); }
            }
        };
        if let Some(e) = resp.get("error") {
            self.last_detail = e["data"]["detail"].as_str().map(String::from);
            self.last_approval = e["data"].get("approval").and_then(|a| serde_json::from_value(a.clone()).ok());
            self.last_person = e["data"]["holder"] == deskhand_core::PERSON;
            return Err((decode_error(e), e["message"].as_str().map(String::from)));
        }
        resp.get("result").cloned().ok_or(unavailable)
    }

    /// Subscribe to an app's change events (optionally only some kinds). Events are
    /// read with `next_event`. Returns the subscription id.
    pub fn subscribe(&mut self, app: &str, kinds: Option<&[EventKind]>) -> Result<String, ErrorCode> {
        let v = self.call("subscribe", json!({"app": app, "kinds": kinds}))?;
        v["subscription"].as_str().map(String::from).ok_or(ErrorCode::Unavailable)
    }

    pub fn unsubscribe(&mut self, subscription: &str) -> Result<(), ErrorCode> {
        self.call("unsubscribe", json!({"subscription": subscription})).map(|_| ())
    }

    /// Wait up to `timeout` for the next event. `None` on timeout or if the connection closed.
    pub fn next_event(&mut self, timeout: Duration) -> Option<ClientEvent> {
        self.events.recv_timeout(timeout).ok()
    }

    /// Like `next_event`, but says when the connection has closed (the daemon went away), which `next_event` does
    /// not: a caller that lives on events must stop rather than wait for ever.
    pub fn wait_event(&mut self, timeout: Duration) -> EventWait {
        match self.events.recv_timeout(timeout) {
            Ok(e) => EventWait::Event(e),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => EventWait::Timeout,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => EventWait::Closed,
        }
    }

    /// Wait up to `timeout` for the next event of this subscription, skipping others (an earlier
    /// subscription's late events). A connection that closed answers `Closed` at once.
    fn recv_for(&mut self, sub: &str, timeout: Duration) -> Recv {
        let t0 = std::time::Instant::now();
        loop {
            let left = timeout.saturating_sub(t0.elapsed());
            match self.events.recv_timeout(left) {
                Ok(e) if e.subscription == sub => return Recv::Event(e.event),
                Ok(_) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Recv::Timeout,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Recv::Closed,
            }
        }
    }

    /// Subscribe for a settle, or `None` where the daemon cannot (or will not) say.
    fn settle_subscription(&mut self, app: &str) -> Option<String> {
        if self.broken { return None; }
        self.subscribe(app, None).ok()
    }

    fn typed<T: serde::de::DeserializeOwned>(&mut self, method: &str, params: Value) -> Result<T, ErrorCode> {
        let v = self.call(method, params)?;
        serde_json::from_value(v).map_err(|_| ErrorCode::Unavailable)
    }
}

impl Drop for Client {
    /// The reader thread holds its own handle to the socket, so closing ours is not
    /// enough: shut the connection down so the daemon sees the disconnect (and frees
    /// this session's leases) and the reader thread exits.
    fn drop(&mut self) {
        let _ = self.writer.shutdown(Shutdown::Both);
    }
}

/// Whether the action is aimed at an element by id (which goes stale when the session that read it is gone).
fn names_element(action: &Action) -> bool {
    match action {
        Action::Click(_) | Action::AppendText(..) | Action::SetValue(..) | Action::Perform(..) | Action::Window { .. } => true, // wave3/windows: a window id is a position too
        Action::Pointer(p) => p.spots().iter().any(|s| matches!(s, deskhand_core::Spot::Element(_))),
        Action::TypeText(_) | Action::Key(_) | Action::TypeSecret { .. } | Action::Launch { .. } | Action::Activate | Action::Quit | Action::Menu { .. } | Action::Undo => false,
    }
}

fn decode_error(e: &Value) -> ErrorCode {
    if let Some(c) = e["data"]["code"].as_str().and_then(ErrorCode::from_code) {
        return c;
    }
    match e["code"].as_i64() {
        Some(INVALID_PARAMS) => ErrorCode::InvalidInput,
        Some(APP_ERROR) => ErrorCode::Unsupported,
        _ => ErrorCode::Unsupported,
    }
}

impl Api for Client {
    fn session_was_reset(&self) -> bool { self.reconnected || self.broken }
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> {
        let t = self.typed("tree", json!({"app": app}))?;
        self.read_since_reconnect.insert(app.to_string());
        Ok(t)
    }

    fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        let t: Node = self.typed("tree", json!({"app": app, "menus": menus}))?;
        self.read_since_reconnect.insert(app.to_string());
        // a daemon older than 0.5.0 ignores `menus` and sends everything: close them here
        Ok(if menus { t } else { t.compact() })
    }

    fn tree_read(&mut self, app: &str, menus: bool, since: Option<Base>) -> Result<TreeRead, ErrorCode> {
        let mut params = json!({"app": app, "menus": menus, "versioned": true});
        match since {
            Some(Base::Version(v)) => params["since"] = json!(v),
            Some(Base::Latest) => params["since_latest"] = json!(true),
            None => {}
        }
        let v = self.call("tree", params)?;
        self.read_since_reconnect.insert(app.to_string());
        // a daemon older than this one ignores the extra params and sends the bare tree: no numbers, no deltas
        if v.get("role").is_some() {
            let t: Node = serde_json::from_value(v).map_err(|_| ErrorCode::Unavailable)?;
            return Ok(TreeRead::Full { version: None, tree: if menus { t } else { t.compact() } });
        }
        let wire: TreeReadWire = serde_json::from_value(v).map_err(|_| ErrorCode::Unavailable)?;
        wire.into_read().ok_or(ErrorCode::Unavailable)
    }

    /// Takes the lease on first use and retakes it once if it expired. The lease
    /// is held until `release` or until this client disconnects.
    fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        let approval_id = self.approval_id.take(); // for this call only, whether or not it gets as far as the daemon
        if self.broken { self.reconnect()?; } // so the check below sees the new session, not the dead one
        // the connection was re-made: an id from before it means nothing now, so the app must be read again.
        // An action that names no element (a launch, a key, a menu choice, a click at a point) has no id to be stale.
        if self.reconnected && names_element(action) && !self.read_since_reconnect.contains(app) {
            return Err(ErrorCode::NotFound);
        }
        let by_window = self.held_windows.contains_key(app);
        if !self.held.contains(app) && !by_window {
            self.lease(app, None)?;
        }
        let mut params = json!({"app": app, "action": wire_action(action)});
        if let Some(id) = approval_id { params["approval_id"] = json!(id); }
        match self.typed("act", params.clone()) {
            // a holder of windows is not made the holder of the app: the refusal says which lease the action needed. What it holds is
            // read again, so a lease that lapsed or went with its window does not keep it from taking the app's lease on the next action
            Err(ErrorCode::NoLease) if by_window => { self.resync_leases(app); Err(ErrorCode::NoLease) }
            Err(ErrorCode::NoLease) => {
                self.held.remove(app);
                self.lease(app, None)?;
                self.typed("act", params)
            }
            r => r,
        }
    }

    /// The bracket around a `run_steps` batch (R3.4). The daemon audits it and keeps the batch as one segment in a recording.
    /// A refusal or an older daemon that does not know the method changes nothing for the steps, which are audited and
    /// recorded one by one as before, so neither is an error here.
    fn batch_begin(&mut self, planned: usize, rollback: bool) -> Result<(), ErrorCode> {
        if self.broken { return Ok(()); }
        let _ = self.call("batch.begin", json!({"steps": planned, "rollback": rollback}));
        Ok(())
    }

    fn batch_end(&mut self, summary: &deskhand_core::BatchSummary) -> Result<(), ErrorCode> {
        if self.broken { return Ok(()); }
        let _ = self.call("batch.end", serde_json::to_value(summary).unwrap_or(Value::Null));
        Ok(())
    }

    /// A dry run: reads, takes no lease and changes nothing.
    fn plan(&mut self, app: &str, action: &Action) -> Result<deskhand_core::Plan, ErrorCode> {
        self.typed("plan", json!({"app": app, "action": wire_action(action)}))
    }

    /// The subscription is opened here, over the same socket, before the action; the daemon needs no
    /// new method for it.
    fn act_settled(&mut self, app: &str, action: &Action, cfg: &SettleConfig) -> Result<(Outcome, SettleReport), ErrorCode> {
        if cfg.is_off() { return self.act(app, action).map(|o| (o, SettleReport::off())); }
        let Some(sub) = self.settle_subscription(app) else {
            return self.act(app, action).map(|o| (o, SettleReport::unsupported(cfg)));
        };
        let mut s = Settler::new(*cfg);
        s.baseline(|d| self.recv_for(&sub, d));
        let r = self.act(app, action);
        let r = match r {
            Ok(o) => Ok((o, s.wait(|d| self.recv_for(&sub, d)))),
            Err(e) => Err(e),
        };
        let _ = self.unsubscribe(&sub);
        r
    }

    fn settle(&mut self, app: &str, cfg: &SettleConfig) -> Result<SettleReport, ErrorCode> {
        if cfg.is_off() { return Ok(SettleReport::off()); }
        let Some(sub) = self.settle_subscription(app) else { return Ok(SettleReport::unsupported(cfg)) };
        let mut s = Settler::new(*cfg);
        s.baseline(|d| self.recv_for(&sub, d));
        let report = s.wait(|d| self.recv_for(&sub, d));
        let _ = self.unsubscribe(&sub);
        Ok(report)
    }

    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { self.typed("diagnostics", Value::Null) }
    fn resume(&mut self) -> Result<(), ErrorCode> { self.call("resume", Value::Null).map(|_| ()) }
    fn error_detail(&mut self) -> Option<String> { self.last_detail.take() }
    fn set_approval_id(&mut self, id: Option<String>) { self.approval_id = id; }
    fn approval_notice(&mut self) -> Option<ApprovalNotice> { self.last_approval.take() }

    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { self.typed("metrics", Value::Null) }
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { self.typed("apps", Value::Null) }
    /// An older daemon has no `app_infos`: it answers a method it does not know as `unsupported`, and the names it
    /// does list are then all that is known.
    fn app_infos(&mut self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> {
        match self.typed("app_infos", Value::Null) {
            Err(ErrorCode::Unsupported) => Ok(self.apps()?.into_iter().map(deskhand_core::AppInfo::named).collect()),
            other => other,
        }
    }
    fn capability(&mut self, req: &deskhand_core::Capability) -> Result<deskhand_core::CapResult, ErrorCode> {
        let mut params = serde_json::to_value(req).map_err(|_| ErrorCode::InvalidInput)?;
        if let Some(id) = self.approval_id.take() { params["approval_id"] = json!(id); }
        // a tab operation that changes the browser needs the lease, like an action (the daemon refuses it without
        // one), and an agent has no other way to take it: take it on first use and once more if it expired
        let write_app = match req {
            deskhand_core::Capability::Browser { app, op, .. } if op.is_write() => Some(app.clone()),
            // a file chosen in an app's Open panel changes that app: the same lease
            deskhand_core::Capability::FilePickerChoose { app, .. } => Some(app.clone()),
            _ => None,
        };
        // R7.6: a holder of windows is never made the holder of the app by a write that is the app's (a tab, an Open panel): the
        // daemon refuses it for want of the app's lease, and says so
        let by_window = write_app.as_ref().is_some_and(|a| self.held_windows.contains_key(a));
        if let Some(app) = &write_app {
            if self.broken { self.reconnect()?; }
            if !self.held.contains(app) && !by_window { self.lease(app, None)?; }
        }
        let r = match (self.typed("capability", params.clone()), &write_app) {
            (Err(ErrorCode::NoLease), Some(app)) if by_window => { self.resync_leases(app); return Err(ErrorCode::NoLease); }
            (Err(ErrorCode::NoLease), Some(app)) => {
                self.held.remove(app);
                self.lease(app, None)?;
                self.typed("capability", params)?
            }
            (r, _) => r?,
        };
        // wave3/windows: a list of the windows is what a window id means, so it counts as a read for a reconnect
        if let deskhand_core::Capability::Windows { app } = req { self.read_since_reconnect.insert(app.clone()); }
        // wave4/ocr: the texts an OCR read lists are ids too (`oN`), and mean nothing across a reconnect
        if let deskhand_core::Capability::Ocr { app } = req { self.read_since_reconnect.insert(app.clone()); }
        Ok(r)
    }
    /// Asked of the daemon each time, so a session the taint guard has since raised to `deny` is seen as such. An older
    /// daemon has no `risky_mode` method, and any failure (a dropped connection too) is `None`: the step is refused.
    fn risky_mode(&mut self) -> Option<deskhand_core::RiskyMode> {
        let v = self.call("risky_mode", Value::Null).ok()?;
        v.get("risky").and_then(Value::as_str).and_then(deskhand_core::RiskyMode::parse)
    }
}
