use deskhand_core::{act_shared, capability_shared, read_shared, apps_shared, subscribe_shared, plan_shared, AppsAnswer, Action, Base, Outcome, TreeReadWire, ElementId, ErrorCode, Event, EventKind, EventQueue, Hub, Platform, Policy, ReadAnswer, ReadMode, Subscription};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use deskhand_core::lockhold::path;

/// Wire protocol version (semver). A client whose major differs is refused.
/// 0.2.0: every call except `hello` needs a session (`session.open`); `act` needs a lease.
/// 0.3.0: `subscribe`/`unsubscribe`; events arrive as `event` notifications (additive).
/// 0.4.0: `apps` lists the running apps the policy allows (additive).
/// 0.6.0: `act` accepts `{"type":"set_value","id","text"}` (additive).
/// 0.5.0: `tree` takes an optional `menus` (default true, the old behaviour); false closes menus on the
/// server, so they are neither read (macOS) nor sent (additive).
/// 0.7.0: a tree node may carry `note` (set when a view is cut down to an open dialog; additive).
/// 0.8.0: `act` accepts `{"type":"perform","id","verb"}` (verbs: scroll_to_visible, focus, show_menu, increment,
/// decrement, select:START:LEN) and an outcome may carry `delivery` (additive).
/// 0.9.0: `act` accepts `{"type":"type_text","text"}` and `{"type":"key","key"}`; error code `user_active` (additive).
/// 0.12.0: tree nodes may carry `bounds` {x,y,w,h} in screen points (additive).
/// 0.11.0: method `capability` (clipboard and window screenshots; additive).
/// 0.10.0: `act` accepts `{"type":"launch","activate"}` and `{"type":"activate"}` (additive).
/// 0.13.0: `app_infos` entries may carry `frontmost` (bool: this is the app in front; absent when the backend cannot tell) and
/// `instance` (1-based, in pid order; set only on an app with several running instances). Wherever a call takes an `app`, `Name#pid`
/// (a decimal pid after the last `#`) names one process of the app called `Name`; a bare name that matches more than one running
/// instance is refused as `not_found` with `error.data.detail` starting `ambiguous_app:` and listing the pids (additive: an older
/// daemon lists one entry per name and resolves a bare name to its lowest pid; an older client ignores the new fields).
///
/// Approvals (R4.2) are additive on 0.12.0, with no version change: error codes `approval_required`,
/// `approval_denied` and `approval_expired`; `error.data.approval` ({id, summary, expires_ms, expires_in_ms}) on
/// `approval_required`; an optional `approval_id` in the params of `act` and `capability`; the plan verdict
/// `would_ask`; and the methods `approvals.list` ({since?, all?, client?}) and `approvals.decide` ({id, decision:
/// "approve"|"deny", client?}), accepted only on a connection that has never opened a session. A peer that
/// knows none of this sees the new codes as unknown ones and reads them as a refusal.
///
/// R2.2 is additive on 0.13.0, with no version change: a tree node may carry `modal: true` (the platform says it is a modal
/// dialog; the compact view is cut down to it and `note` says so). Absent means false; an older client ignores it.
///
/// R3.4 is additive on 0.12.0, with no version change: the methods `batch.begin` ({steps, rollback?}) and `batch.end` (a batch
/// summary: planned, rollback, ran, failed_at?, rolled_back?, not_rolled_back?) bracket a `run_steps` batch (audited as
/// `batch.begin` and `batch.end`, and kept as one segment in a live recording), and an `act` outcome may carry `undoable: true`
/// (the change was kept in the session's undo history). A daemon that does not know the methods answers "unknown method", which a
/// client ignores.
///
/// R5.5 is additive on 0.12.0, with no version change: the `metrics` answer gains `window_cache_hits`,
/// `window_cache_misses`, `unlocked_reads` and `hung_app_refusals` (F5 later adds `unlocked_actions`, `lane_waits`,
/// `front_lane_waits`, `unlocked_decide_reads` and `unlocked_capabilities`, also additive), and `act` can answer `unavailable` (with
/// `error.data.detail`) for an app that did not answer a quick probe. Nothing is renamed, removed or required.
///
/// 0.14.0 (R7.6, additive): a lease can be on one window. `lease.acquire` and `lease.release` take an optional `window` (an id
/// from `list_windows`); the `lease.acquire` answer gains `scope` (`app` or `window`) and, for a window, `window` {id, title}.
/// New methods: `lease.list` ({app?}; any connection), and `lease.take_back` ({app, window?, ttl_ms?}) and `lease.give_back`
/// ({app, window?}), accepted only on a connection that has never opened a session (the person's, as `resume` and `approvals.*`
/// are). A `no_lease` or `locked` answer to a window's lease says who holds what in `error.data.detail`. A call without `window`
/// is the old call and means what it always did. Also additive, in the same version: a `no_lease` or `locked` answer to `act`,
/// `capability` or `lease.acquire` that the person's take-back caused carries `error.data.holder` = `"person"`, set from who the hub
/// found holding it (never read from the detail's words, which carry session names and window titles). Absent: not the person, or a
/// daemon from before the field.
pub const PROTOCOL_VERSION: &str = "0.14.0";

/// Largest accepted request line, in bytes.
pub const MAX_LINE: usize = 1 << 20;

/// Events a connection may fall behind by before the overflow marker appears.
pub const EVENT_QUEUE_CAP: usize = 1024;
/// Subscriptions one connection may hold.
pub const MAX_SUBSCRIPTIONS: usize = 16;

// JSON-RPC 2.0 reserved codes, plus one for deskhand errors (details in `data.code`).
pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const APP_ERROR: i64 = -32000;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireAction {
    Click { id: String },
    AppendText { id: String, text: String },
    SetValue { id: String, text: String },
    Perform { id: String, verb: String },
    TypeText { text: String },
    // ---- r4.5 secrets: the name only. The value is loaded in the engine, never on the wire.
    TypeSecret { name: String },
    // ---- end r4.5 secrets ----
    Key { key: String },
    Launch { #[serde(default)] activate: bool },
    Activate,
    Quit, // zoom and quit_app
    Menu { path: Vec<String> },
    Undo,
    Pointer(deskhand_core::PointerArgs),
    // ---- wave3/windows ----
    Window { id: String, #[serde(flatten)] args: deskhand_core::WindowArgs },
    // ---- end wave3/windows ----
}

impl TryFrom<WireAction> for Action {
    type Error = String;
    fn try_from(a: WireAction) -> Result<Self, String> {
        Ok(match a {
            WireAction::Click { id } => Action::Click(ElementId(id)),
            WireAction::AppendText { id, text } => Action::AppendText(ElementId(id), text),
            WireAction::SetValue { id, text } => Action::SetValue(ElementId(id), text),
            WireAction::Perform { id, verb } => Action::Perform(
                ElementId(id),
                deskhand_core::Verb::parse(&verb).ok_or_else(|| format!("unknown verb {verb:?}"))?,
            ),
            WireAction::TypeText { text } => Action::TypeText(text),
            WireAction::TypeSecret { name } => Action::TypeSecret { name }, // r4.5 secrets
            WireAction::Key { key } => Action::Key(key),
            WireAction::Launch { activate } => Action::Launch { activate },
            WireAction::Activate => Action::Activate,
            WireAction::Quit => Action::Quit,
            WireAction::Menu { path } => Action::Menu { path },
            WireAction::Undo => Action::Undo,
            WireAction::Pointer(args) => Action::Pointer(deskhand_core::Pointer::parse(&args)?),
            // ---- wave3/windows ----
            WireAction::Window { id, args } => Action::Window { id, title: None, op: deskhand_core::WindowOp::parse(&args)? },
            // ---- end wave3/windows ----
        })
    }
}

pub fn wire_action(a: &Action) -> Value {
    match a {
        Action::Click(ElementId(id)) => json!({"type": "click", "id": id}),
        Action::AppendText(ElementId(id), text) => json!({"type": "append_text", "id": id, "text": text}),
        Action::SetValue(ElementId(id), text) => json!({"type": "set_value", "id": id, "text": text}),
        Action::Perform(ElementId(id), v) => json!({"type": "perform", "id": id, "verb": v.label()}),
        Action::TypeText(text) => json!({"type": "type_text", "text": text}),
        Action::TypeSecret { name } => json!({"type": "type_secret", "name": name}), // r4.5 secrets
        Action::Key(key) => json!({"type": "key", "key": key}),
        Action::Launch { activate } => json!({"type": "launch", "activate": activate}),
        Action::Activate => json!({"type": "activate"}),
        Action::Quit => json!({"type": "quit"}),
        Action::Menu { path } => json!({"type": "menu", "path": path}),
        Action::Undo => json!({"type": "undo"}),
        Action::Pointer(p) => {
            let mut v = serde_json::to_value(p.args()).unwrap_or(Value::Null);
            v["type"] = json!("pointer");
            v
        }
        // ---- wave3/windows ----
        Action::Window { id, op, .. } => {
            let mut v = serde_json::to_value(op.args()).unwrap_or(Value::Null);
            v["type"] = json!("window");
            v["id"] = json!(id);
            v
        }
        // ---- end wave3/windows ----
    }
}

#[derive(Deserialize)]
struct TreeParams {
    app: String,
    menus: Option<bool>,
    /// Answer as `{version, full}` or `{version, base, delta}` instead of the bare tree.
    versioned: Option<bool>,
    /// Only what changed since this version of the app that this session was given (implies `versioned`).
    since: Option<u64>,
    /// Only what changed since this session's most recent read of the app (implies `versioned`).
    since_latest: Option<bool>,
}

#[derive(Deserialize)]
struct BatchBeginParams { steps: usize, #[serde(default)] rollback: bool }

#[derive(Deserialize)]
struct ActParams { app: String, action: WireAction, #[serde(default)] approval_id: Option<String> }

#[derive(Deserialize)]
struct ApprovalsListParams {
    #[serde(default)] since: Option<u64>,
    #[serde(default)] all: bool,
    #[serde(default)] client: Option<String>,
    /// Attach as an approver for this one session only (MCP elicitation). Only read on the call that attaches.
    #[serde(default)] for_session: Option<String>,
}

#[derive(Deserialize)]
struct ApprovalsDecideParams { id: String, decision: String, #[serde(default)] client: Option<String>, #[serde(default)] reason: Option<String> }

#[derive(Deserialize)]
struct OpenParams {
    name: String,
    #[serde(default)]
    allow: Option<Vec<String>>,
    #[serde(default)]
    deny: Vec<String>,
    /// The client's own process id, so `quit_app` never quits the app that runs it (additive, optional). It can only
    /// add to what the kernel says about the peer, never replace it.
    #[serde(default)]
    pid: Option<u32>,
}

#[derive(Deserialize)]
struct LeaseParams {
    app: String,
    #[serde(default)]
    ttl_ms: Option<u64>,
    /// R7.6: the window (its id from `list_windows`) the lease is on; absent means the whole app.
    #[serde(default)]
    window: Option<String>,
}

/// `lease.list`: one app's leases, or every app's.
#[derive(Deserialize)]
struct LeaseListParams {
    #[serde(default)]
    app: Option<String>,
}

/// Per-connection state. The session belongs to the connection: when the
/// connection drops the server closes the session and frees its leases.
pub struct ConnState {
    pub session: Option<String>,
    /// The session this connection ever opened, kept after it closes: a connection that was an agent's does not
    /// become an approver by closing its session (r4.2 approvals).
    opened: Option<String>,
    /// The name the audit log knows this connection by once it acts as an approver (`approver-N`). The server
    /// detaches it when the connection ends.
    pub approver: Option<String>,
    /// The process on the other end of the socket as the kernel reports it, where it can (set by the server).
    pub peer_pid: Option<u32>,
    /// Events for every subscription on this connection; the server drains it.
    pub events: Arc<EventQueue<Delivery>>,
    subs: HashMap<String, (String, Subscription)>,
    next_sub: u64,
}

impl Default for ConnState {
    fn default() -> Self {
        Self { session: None, opened: None, approver: None, peer_pid: None, events: EventQueue::new(EVENT_QUEUE_CAP), subs: HashMap::new(), next_sub: 1 }
    }
}

/// An event tagged with the subscription it belongs to ("" for overflow markers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub subscription: String,
    pub event: Event,
}

/// The `event` notification line the server sends for a delivery.
pub fn event_notification(d: &Delivery) -> String {
    json!({"jsonrpc": "2.0", "method": "event", "params": {"subscription": d.subscription, "event": d.event}}).to_string()
}

pub fn overflow_notification(dropped: u64) -> String {
    let mut e = Event::new("", EventKind::Overflow);
    e.dropped = Some(dropped);
    event_notification(&Delivery { subscription: String::new(), event: e })
}

#[derive(Deserialize)]
struct SubscribeParams {
    app: String,
    #[serde(default)]
    kinds: Option<Vec<EventKind>>,
}

#[derive(Deserialize)]
struct UnsubscribeParams {
    subscription: String,
}

#[derive(Deserialize)]
struct HelloParams { protocol_version: String }

fn major(v: &str) -> Option<u64> { v.split('.').next()?.parse().ok() }

pub(crate) fn ok(id: Value, result: Value) -> Value { json!({"jsonrpc": "2.0", "id": id, "result": result}) }

fn err(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut e = json!({"code": code, "message": message});
    if let Some(d) = data { e["data"] = d; }
    json!({"jsonrpc": "2.0", "id": id, "error": e})
}

pub(crate) fn app_err(id: Value, code: ErrorCode, message: &str) -> Value {
    err(id, APP_ERROR, message, Some(json!({"code": code.as_str()})))
}

/// An app error that also says why, in `error.data.detail`: which rule the risky-action gate matched, when a
/// rate limit lifts. Additive: a client that does not know the field ignores it.
fn app_err_detail(id: Value, code: ErrorCode, detail: Option<String>, approval: Option<deskhand_core::ApprovalNotice>) -> Value {
    let mut data = json!({"code": code.as_str()});
    if let Some(d) = detail { data["detail"] = json!(d); }
    // the typed answer behind `approval_required` (r4.2): additive, ignored by a client that does not know it
    if let Some(a) = approval { data["approval"] = serde_json::to_value(a).unwrap_or(Value::Null); }
    err(id, APP_ERROR, code.as_str(), Some(data))
}

/// `app_err_detail` for a refusal the hub just made: the detail and approval it left, and `data.holder` = `"person"` when the hub marked
/// this very refusal as the person's take-back (R7.6).
fn hub_err<P: Platform>(hub: &mut Hub<P>, id: Value, code: ErrorCode) -> Value {
    let detail = hub.take_detail();
    let person = hub.take_person_refusal(detail.as_deref());
    let mut v = app_err_detail(id, code, detail, hub.take_approval_notice());
    if person { v["error"]["data"]["holder"] = json!(deskhand_core::PERSON); }
    v
}

fn params<T: serde::de::DeserializeOwned>(p: Option<Value>) -> Result<T, String> {
    serde_json::from_value(p.unwrap_or(Value::Null)).map_err(|e| e.to_string())
}

/// How a `tree` request asks to be answered: whether menus are open, and bare or numbered (with a delta against
/// an earlier read when it names one).
fn tree_mode(a: &TreeParams) -> (bool, ReadMode) {
    let menus = a.menus.unwrap_or(true);
    let since = match (a.since, a.since_latest) {
        (Some(v), _) => Some(Base::Version(v)),
        (None, Some(true)) => Some(Base::Latest),
        _ => None,
    };
    (menus, if a.versioned == Some(true) || since.is_some() { ReadMode::Versioned(since) } else { ReadMode::View })
}

/// The hub lock, timed and counted under `path` while held (`metrics.hub_lock`).
fn lock<'a, P: Platform>(hub: &'a Mutex<Hub<P>>, path: &'static str) -> deskhand_core::HubHold<'a, P> { deskhand_core::hold(hub, path) }

/// The name a request served under one hold is counted under: its method's, never anything it carries.
fn whole_path(line: &str) -> &'static str {
    #[derive(serde::Deserialize)]
    struct Head<'a> { #[serde(borrow, default)] method: Option<std::borrow::Cow<'a, str>> }
    let m = serde_json::from_str::<Head>(line).ok().and_then(|h| h.method);
    match m.as_deref() {
        Some("tree") => path::TREE_WHOLE,
        Some("act") => path::ACT_WHOLE,
        Some("capability") => path::CAPABILITY_WHOLE,
        Some("plan") => path::PLAN_WHOLE,
        Some("apps" | "app_infos") => path::APPS_WHOLE,
        Some("subscribe" | "unsubscribe") => path::SUBSCRIBE_WHOLE,
        Some("diagnostics") => path::DIAGNOSTICS,
        Some("metrics") => path::METRICS,
        Some("hello" | "session.open" | "session.close" | "resume" | "batch.begin" | "batch.end") => path::SESSION,
        Some(m) if m.starts_with("lease.") => path::LEASE,
        Some(m) if m.starts_with("approvals.") => path::APPROVALS,
        _ => path::OTHER,
    }
}

/// `handle_line` for a hub shared behind a mutex (R5.5, F5): the same answers, but the thread no longer holds the lock while it
/// waits for the platform. A `tree` read and, on a backend that has a `LiveSource`, the platform call of an `act` are made without
/// the hub lock; an `act` on an app that does not answer a quick probe is refused before it. An action is cut into decide (under the
/// lock), do (the platform call, no hub lock, in the app's own lane so two actions on one app never interleave) and record (under
/// the lock). One hung app therefore cannot hold up reads, actions or the stop key for the others. Every check, count, audit line
/// and answer is the engine's own: only where the thread waits differs.
/// F5, second step: an action that brings an app forward, activates, quits or types a secret is cut the same way (the one that uses
/// what every app shares, the front, also waits for the front's own turn), the reads of its decision are made first without the lock,
/// and a `capability` is made without it when the backend can (see `docs/hub-lock.md`). Third step: `apps`/`app_infos`, the start
/// of a `subscribe`, the reads of a `plan`, `ocr` and every other read of pixels are made without it too. What is still done under
/// the lock for the whole call: every other method, a backend that gives no `LiveSource` or says no to the call
/// (`Platform::live_source`, `LiveSource::can_*`), an app in the browser bridge's reconnect gap, and `DESKHAND_HUB_LOCK=whole`.
/// Every hold is timed per path (`metrics.hub_lock`).
pub fn handle_line_shared<P: Platform>(hub: &Mutex<Hub<P>>, conn: &mut ConnState, line: &str) -> Option<String> {
    if let Some(reply) = subscribe_outside_lock(hub, conn, line) {
        return Some(reply.to_string());
    }
    if let Some(reply) = outside_lock(hub, conn, line) {
        return Some(reply.to_string());
    }
    // the person taking an app back: a call decided under the lease being taken has to have returned first (or the wait ends), so that
    // nothing decided under the old holder's lease lands after the answer. The wait holds no hub lock (the call needs it to finish).
    let _turn = take_back_turn(hub, conn, line);
    handle_line(&mut lock(hub, whole_path(line)), conn, line)
}

/// How long `lease.take_back` waits for the calls already in an app's lane: about the backend's own call timeout (macOS 2 s, UI
/// Automation and AT-SPI 3 s). A hung app does not keep the person from their own machine: the lease is taken back when it ends.
pub const TAKE_BACK_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// The app's turn, for a `lease.take_back` from the person's connection (one that never had a session), held while the lease is taken.
fn take_back_turn<P: Platform>(hub: &Mutex<Hub<P>>, conn: &ConnState, line: &str) -> Option<deskhand_core::LaneGuard> {
    if conn.opened.is_some() { return None; }
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("method").and_then(Value::as_str) != Some("lease.take_back") { return None; }
    let app = v.get("params")?.get("app")?.as_str()?.to_string();
    let (lanes, key) = lock(hub, path::LEASE).lane_of_app(&app)?;
    let turn = lanes.acquire_within(&key, TAKE_BACK_WAIT);
    if turn.is_none() { lock(hub, path::LEASE).note_take_back_overran(&app); }
    turn
}

/// The requests `handle_line_shared` can serve without holding the lock across the platform: `None` for any other
/// request, for one that does not parse (the plain path says why), and for a backend without a `LiveSource`.
fn outside_lock<P: Platform>(hub: &Mutex<Hub<P>>, conn: &ConnState, line: &str) -> Option<Value> {
    let sid = conn.session.clone()?;
    let v: Value = serde_json::from_str(line).ok()?;
    let obj = v.as_object()?;
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") { return None; }
    let id = obj.get("id")?.clone(); // a notification gets no answer, and takes the plain path
    let p = obj.get("params").cloned();
    match obj.get("method").and_then(Value::as_str)? {
        "tree" => tree_outside_lock(hub, &sid, conn.peer_pid, id, p),
        "act" => act_probe_outside_lock(hub, &sid, id.clone(), p.clone()).or_else(|| act_outside_lock(hub, &sid, conn.peer_pid, id, p)),
        "capability" => capability_outside_lock(hub, &sid, conn.peer_pid, id, p),
        "plan" => plan_outside_lock(hub, &sid, conn.peer_pid, id, p),
        m @ ("apps" | "app_infos") => {
            let peer_pid = conn.peer_pid;
            Some(apps_shared(hub, &sid, m == "app_infos", |h| h.note_session_peer(&sid, peer_pid), |h, r| match r {
                Ok(AppsAnswer::Names(v)) => ok(id, serde_json::to_value(v).unwrap_or(Value::Null)),
                Ok(AppsAnswer::Infos(v)) => ok(id, serde_json::to_value(v).unwrap_or(Value::Null)),
                Err(c) => { let detail = h.take_detail(); app_err_detail(id, c, detail, h.take_approval_notice()) }
            }))
        }
        _ => None,
    }
}

/// A `plan` (F5): what it is going to read of the app is read first without the hub lock (`plan_shared`), then judged under it.
fn plan_outside_lock<P: Platform>(hub: &Mutex<Hub<P>>, sid: &str, peer_pid: Option<u32>, id: Value, p: Option<Value>) -> Option<Value> {
    let a: ActParams = params(p).ok()?;
    let action = Action::try_from(a.action).ok()?; // a request that does not parse: the plain path says why
    Some(plan_shared(hub, sid, &a.app, &action, |h| h.note_session_peer(sid, peer_pid), |h, r| match r {
        Ok(v) => ok(id, serde_json::to_value(v).unwrap_or(Value::Null)),
        Err(c) => { let detail = h.take_detail(); app_err_detail(id, c, detail, h.take_approval_notice()) }
    }))
}

/// A `subscribe` on a connection with a session (F5): the watch is started without the hub lock when the backend can (`subscribe_shared`).
/// An `unsubscribe`: the watch is stopped without it, and only the audit line is written under it. `None` for anything else (the plain path).
fn subscribe_outside_lock<P: Platform>(hub: &Mutex<Hub<P>>, conn: &mut ConnState, line: &str) -> Option<Value> {
    let sid = conn.session.clone()?;
    let v: Value = serde_json::from_str(line).ok()?;
    let obj = v.as_object()?;
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") { return None; }
    let id = obj.get("id")?.clone();
    let p = obj.get("params").cloned();
    match obj.get("method").and_then(Value::as_str)? {
        "subscribe" => Some(subscribe_method(conn, id, p, |app, sink| subscribe_shared(hub, &sid, app, sink, |_| {}, |_, r| r))),
        "unsubscribe" => {
            let u: UnsubscribeParams = match params(p) {
                Ok(x) => x,
                Err(m) => return Some(err(id, INVALID_PARAMS, &format!("invalid params: {m}"), None)),
            };
            let Some((app, guard)) = conn.subs.remove(&u.subscription) else { return Some(app_err(id, ErrorCode::NotFound, "no such subscription")) };
            // the watch is stopped without the hub lock (stopping one can wait for the platform: macOS joins the observer's thread)
            drop(guard);
            lock(hub, path::UNSUBSCRIBE).note_unsubscribed(&sid, &app);
            Some(ok(id, json!({})))
        }
        _ => None,
    }
}

/// `subscribe` on this connection: the subscription's queue and name are the connection's; `start` starts the watch (under the hub lock,
/// or `subscribe_shared`).
fn subscribe_method(conn: &mut ConnState, id: Value, p: Option<Value>, start: impl FnOnce(&str, deskhand_core::EventSink) -> Result<Subscription, ErrorCode>) -> Value {
    let s: SubscribeParams = match params(p) {
        Ok(x) => x,
        Err(m) => return err(id, INVALID_PARAMS, &format!("invalid params: {m}"), None),
    };
    if conn.subs.len() >= MAX_SUBSCRIPTIONS {
        return app_err(id, ErrorCode::Unavailable, "too many subscriptions on this connection");
    }
    let sub_id = format!("sub-{}", conn.next_sub);
    let (queue, tag, kinds) = (Arc::clone(&conn.events), sub_id.clone(), s.kinds);
    let sink: deskhand_core::EventSink = Arc::new(move |e: Event| {
        if kinds.as_ref().is_none_or(|k| k.contains(&e.kind)) {
            queue.push(Delivery { subscription: tag.clone(), event: e });
        }
    });
    match start(&s.app, sink) {
        Ok(guard) => {
            conn.next_sub += 1;
            conn.subs.insert(sub_id.clone(), (s.app, guard));
            ok(id, json!({"subscription": sub_id}))
        }
        Err(c) => app_err(id, c, c.as_str()),
    }
}

fn read_reply<P: Platform>(hub: &mut Hub<P>, id: Value, r: Result<ReadAnswer, ErrorCode>) -> Value {
    match r {
        Ok(ReadAnswer::View(n)) => ok(id, serde_json::to_value(n).unwrap_or(Value::Null)),
        Ok(ReadAnswer::Versioned(t)) => ok(id, serde_json::to_value(TreeReadWire::from(t)).unwrap_or(Value::Null)),
        Err(c) => { let detail = hub.take_detail(); app_err_detail(id, c, detail, hub.take_approval_notice()) }
    }
}

fn tree_outside_lock<P: Platform>(hub: &Mutex<Hub<P>>, sid: &str, peer_pid: Option<u32>, id: Value, p: Option<Value>) -> Option<Value> {
    let a: TreeParams = params(p).ok()?;
    let (menus, mode) = tree_mode(&a);
    // a backend without a `LiveSource` is read under one hold inside `read_shared`, as the plain path reads it
    Some(read_shared(hub, sid, &a.app, menus, mode, |h| h.note_session_peer(sid, peer_pid), |h, r| read_reply(h, id, r)))
}

fn act_probe_outside_lock<P: Platform>(hub: &Mutex<Hub<P>>, sid: &str, id: Value, p: Option<Value>) -> Option<Value> {
    let a: ActParams = params(p).ok()?;
    let app = a.app;
    let action = Action::try_from(a.action).ok()?;
    let src = lock(hub, path::ACT_PROBE).act_probe(sid, &app, &action)?;
    if src.probe(&app) != Err(ErrorCode::Unavailable) {
        return None; // it answered (or said something else the engine will judge): the plain path takes it from here
    }
    let mut h = lock(hub, path::ACT_PROBE);
    let code = h.refuse_unresponsive(sid, &app, &action);
    let detail = h.take_detail();
    Some(app_err_detail(id, code, detail, None))
}

fn act_reply<P: Platform>(hub: &mut Hub<P>, id: Value, r: Result<Outcome, ErrorCode>) -> Value {
    match r {
        Ok(o) => ok(id, serde_json::to_value(o).unwrap_or(Value::Null)),
        Err(c) => hub_err(hub, id, c),
    }
}

/// An `act` on a backend that can make the platform call of an action without the hub lock (F5): `act_shared`, which decides under
/// the lock, waits for the app's turn first (without it), makes the call without it and records under it again. `None` where the plain
/// path must serve it: a backend or an app without that, a request that does not parse, or a session that does not exist.
fn act_outside_lock<P: Platform>(hub: &Mutex<Hub<P>>, sid: &str, peer_pid: Option<u32>, id: Value, p: Option<Value>) -> Option<Value> {
    let a: ActParams = params(p).ok()?;
    let ActParams { app, action, approval_id } = a;
    let action = Action::try_from(action).ok()?;
    lock(hub, path::ACT_QUEUE).act_lane_for(sid, &app, &action)?;
    Some(act_shared(
        hub, sid, &app, &action,
        |h| {
            h.note_session_peer(sid, peer_pid); // zoom and quit_app: as `session_method` does first
            h.set_approval_id(approval_id); // for this call only (r4.2 approvals)
        },
        |h, r| {
            h.set_approval_id(None);
            act_reply(h, id, r)
        },
    ))
}

/// A `capability` (F5): `capability_shared`, which waits for the app's turn (and the front's, for opening something) first and without
/// the hub lock, decides under it, makes the call without it when the backend says it can for this request, and records under it again.
/// What the backend cannot make without the lock is made under it inside the same turn. `None` for a request that does not parse (the
/// plain path says why), and for a session that does not exist.
fn capability_outside_lock<P: Platform>(hub: &Mutex<Hub<P>>, sid: &str, peer_pid: Option<u32>, id: Value, p: Option<Value>) -> Option<Value> {
    // the approval id rides next to the request's own fields; the request itself ignores it
    let approval_id = p.as_ref().and_then(|v| v.get("approval_id")).and_then(Value::as_str).map(String::from);
    let req: deskhand_core::Capability = params(p).ok()?;
    lock(hub, path::CAPABILITY_QUEUE).live_source()?; // none: the plain path
    Some(capability_shared(
        hub, sid, &req,
        |h| {
            h.note_session_peer(sid, peer_pid); // zoom and quit_app: as `session_method` does first
            h.set_approval_id(approval_id); // for this call only (r4.2 approvals)
        },
        |h, r| {
            h.set_approval_id(None);
            match r {
                Ok(v) => ok(id, serde_json::to_value(v).unwrap_or(Value::Null)),
                Err(c) => hub_err(h, id, c),
            }
        },
    ))
}

/// Handle one request line. Returns the response line, or `None` for a
/// notification (a request without an `id`), which gets no reply.
pub fn handle_line<P: Platform>(hub: &mut Hub<P>, conn: &mut ConnState, line: &str) -> Option<String> {
    let reply = handle_value(hub, conn, line)?;
    Some(reply.to_string())
}

fn handle_value<P: Platform>(hub: &mut Hub<P>, conn: &mut ConnState, line: &str) -> Option<Value> {
    if line.len() > MAX_LINE {
        return Some(err(Value::Null, INVALID_REQUEST, "request too large", None));
    }
    let v: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Some(err(Value::Null, PARSE_ERROR, &format!("parse error: {e}"), None)),
    };
    let Some(obj) = v.as_object() else {
        return Some(err(Value::Null, INVALID_REQUEST, "request must be an object", None));
    };
    let id = obj.get("id").cloned();
    let reply_id = id.clone().unwrap_or(Value::Null);
    let method = match (obj.get("jsonrpc").and_then(Value::as_str), obj.get("method").and_then(Value::as_str)) {
        (Some("2.0"), Some(m)) => m.to_string(),
        _ => return Some(err(reply_id, INVALID_REQUEST, "need jsonrpc \"2.0\" and a string method", None)),
    };
    let p = obj.get("params").cloned();

    let response = dispatch(hub, conn, reply_id, &method, p);
    if id.is_none() { None } else { Some(response) }
}

fn dispatch<P: Platform>(hub: &mut Hub<P>, conn: &mut ConnState, id: Value, method: &str, p: Option<Value>) -> Value {
    macro_rules! parse {
        ($t:ty) => {
            match params::<$t>(p) {
                Ok(x) => x,
                Err(m) => return err(id, INVALID_PARAMS, &format!("invalid params: {m}"), None),
            }
        };
    }
    match method {
        "hello" => {
            let h = parse!(HelloParams);
            if major(&h.protocol_version).is_none() || major(&h.protocol_version) != major(PROTOCOL_VERSION) {
                return err(
                    id,
                    APP_ERROR,
                    &format!("unsupported protocol {}; server speaks {PROTOCOL_VERSION}", h.protocol_version),
                    Some(json!({"code": "unsupported", "supported": [PROTOCOL_VERSION]})),
                );
            }
            ok(id, json!({"protocol_version": PROTOCOL_VERSION, "server": "deskhand", "version": env!("CARGO_PKG_VERSION")}))
        }
        "session.open" => {
            if conn.session.is_some() {
                return app_err(id, ErrorCode::InvalidInput, "a session is already open on this connection");
            }
            // an approver is the person's, and never an agent's too (r4.2 approvals)
            if conn.approver.is_some() {
                return app_err(id, ErrorCode::PolicyBlocked, "this connection is an approver: it cannot also open a session");
            }
            let o = parse!(OpenParams);
            if o.name.is_empty() || o.name.len() > 128 {
                return err(id, INVALID_PARAMS, "invalid params: name must be 1-128 bytes", None);
            }
            match hub.open_session_with(&o.name, Policy::new(o.allow, o.deny), conn.peer_pid, o.pid) { // zoom and quit_app: the kernel's pid and the client's word, both written down
                Ok(sid) => {
                    conn.session = Some(sid.clone());
                    conn.opened = Some(sid.clone());
                    ok(id, json!({"session": sid}))
                }
                Err(c) => app_err(id, c, c.as_str()),
            }
        }
        // Lifting the person's stop is the person's call. An agent's MCP bridge always opens a session before
        // anything else, so `resume` is accepted only on a connection that has none (the CLI connects that way)
        // and refused, and logged, on one that does. Anyone who can reach the socket as this user can still
        // connect bare: that is the person's own account, not the agent's tool list.
        "resume" => {
            if let Some(sid) = conn.session.clone() {
                hub.note_resume_refused(&sid);
                return app_err(id, ErrorCode::PolicyBlocked, "resume is the person's: refused on a connection with an open session");
            }
            hub.resume_by_person();
            ok(id, json!({}))
        }
        // R7.6: who holds which lease, for anyone; taking a window back and giving it back are the person's, like resume
        "lease.list" => {
            let l = parse!(LeaseListParams);
            // a session sees only the apps it may read; only a connection that never had a session is the person's and sees every lease
            // (one whose session closed is judged under that session, which no longer exists: it sees none)
            ok(id, json!({"leases": hub.leases_list_for(conn.session.as_deref().or(conn.opened.as_deref()), l.app.as_deref())}))
        }
        "lease.take_back" | "lease.give_back" => {
            if let Some(sid) = conn.opened.clone() {
                hub.note_approver_refused(&sid, method);
                return app_err(id, ErrorCode::PolicyBlocked, "taking a window back is the person's: refused on a connection that has had a session");
            }
            let l = parse!(LeaseParams);
            if method == "lease.take_back" {
                match hub.take_back(&l.app, l.window.as_deref(), l.ttl_ms) {
                    Ok(dropped) => ok(id, json!({"dropped": dropped})),
                    Err(c) => { let d = hub.take_detail(); app_err_detail(id, c, d, None) }
                }
            } else {
                match hub.give_back(&l.app, l.window.as_deref()) {
                    Ok(()) => ok(id, json!({})),
                    Err(c) => { let d = hub.take_detail(); app_err_detail(id, c, d, None) }
                }
            }
        }
        // Approving is the person's call, like resume: refused, and logged, on a connection that has or had a session
        "approvals.list" | "approvals.decide" => approvals_method(hub, conn, id, method, p),
        "session.close" => {
            if let Some(sid) = conn.session.take() {
                hub.close_session(&sid);
            }
            ok(id, json!({}))
        }
        "subscribe" | "unsubscribe" if conn.session.is_some() => {
            let sid = conn.session.clone().unwrap_or_default();
            if method == "subscribe" {
                subscribe_method(conn, id, p, |app, sink| hub.subscribe(&sid, app, sink))
            } else {
                let u = parse!(UnsubscribeParams);
                match conn.subs.remove(&u.subscription) {
                    Some((app, guard)) => {
                        drop(guard);
                        hub.note_unsubscribed(&sid, &app);
                        ok(id, json!({}))
                    }
                    None => app_err(id, ErrorCode::NotFound, "no such subscription"),
                }
            }
        }
        _ => {
            let Some(sid) = conn.session.clone() else {
                // unknown methods are still "method not found", not "no session"
                return match method {
                    "tree" | "act" | "plan" | "diagnostics" | "metrics" | "apps" | "app_infos" | "capability" | "lease.acquire" | "lease.release" | "subscribe" | "batch.begin" | "batch.end"
                    | "unsubscribe" | "risky_mode" => {
                        app_err(id, ErrorCode::NoSession, "open a session first (session.open)")
                    }
                    _ => err(id, METHOD_NOT_FOUND, &format!("unknown method {method}"), None),
                };
            };
            session_method(hub, &sid, id, method, p, conn.peer_pid)
        }
    }
}

/// `approvals.list` and `approvals.decide` (r4.2). The narrowest rule that is honest: the connection must have
/// never opened a session, which is how an agent's MCP bridge always connects first. The first such call
/// registers the connection as an approver (what lets a new `ask` be parked instead of refused); the server
/// detaches it when the connection ends. Anyone who can open the daemon's private socket as this user can still
/// connect bare: that is the person's own account, not the agent's tool list (see docs/trust.md).
fn approvals_method<P: Platform>(hub: &mut Hub<P>, conn: &mut ConnState, id: Value, method: &str, p: Option<Value>) -> Value {
    if let Some(sid) = conn.opened.clone() {
        hub.note_approver_refused(&sid, method);
        return app_err(id, ErrorCode::PolicyBlocked, "approving is the person's: refused on a connection that has had a session");
    }
    macro_rules! parse {
        ($t:ty) => {
            match params::<$t>(p.clone()) {
                Ok(x) => x,
                Err(m) => return err(id, INVALID_PARAMS, &format!("invalid params: {m}"), None),
            }
        };
    }
    let (client, scope, list, decide) = if method == "approvals.list" {
        let l = parse!(ApprovalsListParams);
        (l.client.clone(), l.for_session.clone(), Some(l), None)
    } else {
        let d = parse!(ApprovalsDecideParams);
        if d.decision != "approve" && d.decision != "deny" {
            return err(id, INVALID_PARAMS, "invalid params: decision must be \"approve\" or \"deny\"", None);
        }
        (d.client.clone(), None, None, Some(d))
    };
    if conn.approver.is_none() {
        match hub.attach_approver_for(client.as_deref().unwrap_or(""), scope.as_deref()) {
            Ok(who) => conn.approver = Some(who),
            Err(c) => return app_err(id, c, c.as_str()),
        }
    }
    let who = conn.approver.clone().unwrap_or_default();
    if let Some(l) = list {
        return match hub.approvals_list(&who, l.since, l.all) {
            Ok(v) => ok(id, json!({"approver": who, "prompt_only": hub.prompt_only(), "approvals": v})),
            Err(c) => app_err(id, c, c.as_str()),
        };
    }
    let d = decide.expect("one of the two");
    match hub.approvals_decide_with_reason(&who, &d.id, d.decision == "approve", d.reason.as_deref()) {
        Ok(v) => ok(id, serde_json::to_value(v).unwrap_or(Value::Null)),
        Err(c) => app_err(id, c, c.as_str()),
    }
}

fn session_method<P: Platform>(hub: &mut Hub<P>, sid: &str, id: Value, method: &str, p: Option<Value>, peer_pid: Option<u32>) -> Value {
    hub.note_session_peer(sid, peer_pid); // zoom and quit_app: the kernel's word for who is on the socket now, before anything is judged
    macro_rules! parse {
        ($t:ty) => {
            match params::<$t>(p) {
                Ok(x) => x,
                Err(m) => return err(id, INVALID_PARAMS, &format!("invalid params: {m}"), None),
            }
        };
    }
    macro_rules! reply {
        ($r:expr) => {
            match $r {
                Ok(v) => ok(id, serde_json::to_value(v).unwrap_or(Value::Null)),
                Err(c) => hub_err(hub, id, c),
            }
        };
    }
    match method {
        "tree" => {
            let a = parse!(TreeParams);
            let (menus, mode) = tree_mode(&a);
            if let ReadMode::Versioned(since) = mode {
                reply!(hub.tree_read(sid, &a.app, menus, since).map(TreeReadWire::from))
            } else {
                reply!(hub.tree_view(sid, &a.app, menus))
            }
        }
        "act" => {
            let a = parse!(ActParams);
            let action = match Action::try_from(a.action) {
                Ok(x) => x,
                Err(m) => return err(id, INVALID_PARAMS, &format!("invalid params: {m}"), None),
            };
            hub.set_approval_id(a.approval_id); // for this call only (r4.2 approvals)
            let r = hub.act(sid, &a.app, &action);
            hub.set_approval_id(None);
            reply!(r)
        }
        "plan" => {
            let a = parse!(ActParams);
            let action = match Action::try_from(a.action) {
                Ok(x) => x,
                Err(m) => return err(id, INVALID_PARAMS, &format!("invalid params: {m}"), None),
            };
            reply!(hub.plan(sid, &a.app, &action))
        }
        // R3.4: the bracket around a `run_steps` batch (additive on 0.12.0: an older daemon answers "unknown method" and the client
        // goes on, so the steps are recorded one by one as before)
        "batch.begin" => {
            let b = parse!(BatchBeginParams);
            reply!(hub.batch_begin(sid, b.steps, b.rollback).map(|()| json!({})))
        }
        "batch.end" => {
            let s = parse!(deskhand_core::BatchSummary);
            reply!(hub.batch_end(sid, &s).map(|()| json!({})))
        }
        "lease.acquire" => {
            let l = parse!(LeaseParams);
            reply!(hub.lease_scoped(sid, &l.app, l.window.as_deref(), l.ttl_ms).map(|g| match g.window {
                Some(w) => json!({"ttl_ms": g.ttl_ms, "scope": "window", "window": w}),
                None => json!({"ttl_ms": g.ttl_ms, "scope": "app"}),
            }))
        }
        "lease.release" => {
            let l = parse!(LeaseParams);
            reply!(hub.release_scoped(sid, &l.app, l.window.as_deref()).map(|()| json!({})))
        }
        "diagnostics" => reply!(hub.diagnostics(sid)),
        "metrics" => reply!(hub.metrics(sid)),
        // the risky-action mode for this session's next action (additive): `run_steps` asks it before a step marked `risky`
        "risky_mode" => reply!(hub.risky_mode(sid).map(|m| json!({"risky": m.as_str()}))),
        "apps" => reply!(hub.apps(sid)),
        "app_infos" => reply!(hub.app_infos(sid)), // zoom and quit_app: `apps` with bundle id, pid and window count (additive)
        "capability" => {
            // the approval id rides next to the request's own fields; the request itself ignores it
            let approval_id = p.as_ref().and_then(|v| v.get("approval_id")).and_then(Value::as_str).map(String::from);
            let req = parse!(deskhand_core::Capability);
            hub.set_approval_id(approval_id);
            let r = hub.capability(sid, &req);
            hub.set_approval_id(None);
            reply!(r)
        }
        _ => err(id, METHOD_NOT_FOUND, &format!("unknown method {method}"), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::{Engine, FakePlatform, ManualClock, MemoryLog};

    fn hub_with(policy: Policy) -> Hub<FakePlatform> {
        Hub::new(
            Engine::new(FakePlatform::new("TextEdit"), policy),
            Box::new(ManualClock::new(1_000)),
            Box::new(MemoryLog::new()),
        )
    }

    fn hub() -> Hub<FakePlatform> { hub_with(Policy::deny(vec![])) }

    fn call(h: &mut Hub<FakePlatform>, c: &mut ConnState, line: &str) -> Value {
        serde_json::from_str(&handle_line(h, c, line).expect("a reply")).unwrap()
    }

    fn opened() -> (Hub<FakePlatform>, ConnState) {
        let mut h = hub();
        let mut c = ConnState::default();
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"t"}}"#);
        assert!(r["result"]["session"].is_string(), "{r}");
        (h, c)
    }

    // --- anchored pointer targets
    #[test]
    fn an_anchored_pointer_action_travels_flat_and_is_checked_on_arrival() {
        let sent = json!({"type": "pointer", "kind": "drag", "id": "0.3", "rx": 0.1, "ry": 0.5, "margin": 2, "to_id": "0.3", "to_rx": 0.9, "to_ry": 0.5});
        let a = Action::try_from(serde_json::from_value::<WireAction>(sent.clone()).unwrap()).unwrap();
        assert_eq!(wire_action(&a), sent);
        for bad in [json!({"type": "pointer", "kind": "click", "id": "0.3", "rx": 1.5, "ry": 0.5}), json!({"type": "pointer", "kind": "click", "id": "0.3", "rx": 0.5}), json!({"type": "pointer", "kind": "click", "x": 1, "y": 2, "rx": 0.5, "ry": 0.5})] {
            let w: WireAction = serde_json::from_value(bad.clone()).unwrap();
            assert!(Action::try_from(w).is_err(), "{bad}");
        }
    }

    #[test]
    fn pointer_actions_travel_as_flat_json_and_are_checked_on_arrival() {
        let w: WireAction = serde_json::from_value(json!({"type": "pointer", "kind": "drag", "x": 1, "y": 2, "to_id": "0.3"})).unwrap();
        let a = Action::try_from(w).unwrap();
        assert!(matches!(&a, Action::Pointer(deskhand_core::Pointer::Drag { .. })), "{a:?}");
        assert_eq!(wire_action(&a), json!({"type": "pointer", "kind": "drag", "x": 1, "y": 2, "to_id": "0.3"}));
        for bad in [json!({"type": "pointer", "kind": "click"}), json!({"type": "pointer", "kind": "click", "x": 1, "y": 2, "dy": 3}), json!({"type": "pointer", "kind": "tap", "x": 1, "y": 2})] {
            let w: WireAction = serde_json::from_value(bad.clone()).unwrap();
            assert!(Action::try_from(w).is_err(), "{bad}");
        }
        // floats are not whole screen points
        assert!(serde_json::from_value::<WireAction>(json!({"type": "pointer", "kind": "click", "x": 1.5, "y": 2})).is_err());
    }

    #[test]
    fn risky_mode_says_the_mode_for_this_session_now() {
        let (mut h, mut c) = opened();
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"risky_mode"}"#);
        assert_eq!(r["result"]["risky"], "allow", "{r}");
        for (mode, word) in [(deskhand_core::RiskyMode::Deny, "deny"), (deskhand_core::RiskyMode::Ask, "ask")] {
            let mut h = Hub::new(
                Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])).with_risky(mode),
                Box::new(ManualClock::new(1_000)),
                Box::new(MemoryLog::new()),
            );
            let mut c = ConnState::default();
            call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"t"}}"#);
            let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"risky_mode"}"#);
            assert_eq!(r["result"]["risky"], word, "{r}");
        }
    }

    #[test]
    fn hello_ok_and_major_mismatch() {
        let (mut h, mut c) = (hub(), ConnState::default());
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol_version":"0.9.3"}}"#);
        assert_eq!(r["result"]["protocol_version"], PROTOCOL_VERSION);
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"hello","params":{"protocol_version":"1.0.0"}}"#);
        assert_eq!(r["error"]["data"]["code"], "unsupported");
        assert_eq!(r["error"]["data"]["supported"][0], PROTOCOL_VERSION);
    }

    #[test]
    fn calls_before_session_open_are_refused() {
        let (mut h, mut c) = (hub(), ConnState::default());
        for m in ["tree", "act", "metrics", "diagnostics", "lease.acquire", "lease.release", "risky_mode"] {
            let r = call(&mut h, &mut c, &format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{m}","params":{{"app":"TextEdit"}}}}"#));
            assert_eq!(r["error"]["data"]["code"], "no_session", "{m}");
        }
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#);
        assert_eq!(r["error"]["code"], METHOD_NOT_FOUND);
    }

    #[test]
    fn tree_can_ask_for_menus_closed_and_the_default_is_everything() {
        use deskhand_core::Node;
        let mut t = Node::new("", "AXApplication").with_children(vec![
            Node::new("", "AXMenuBar").with_children(vec![Node::new("", "AXMenuBarItem").with_title("File").with_children(vec![
                Node::new("", "AXMenu").with_children(vec![Node::new("", "AXMenuItem").with_title("Open"), Node::new("", "AXMenuItem").with_title("Close")]),
            ])]),
            Node::new("", "AXWindow").with_children(vec![Node::new("", "AXButton").with_title("Go"), Node::new("", "AXTextArea")]),
        ]);
        t.assign_ids();
        let mut h = Hub::new(Engine::new(FakePlatform::with_tree("TextEdit", t), Policy::deny(vec![])), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()));
        let mut c = ConnState::default();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"t"}}"#);
        let all = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"tree","params":{"app":"TextEdit"}}"#);
        let node: Node = serde_json::from_value(all["result"].clone()).unwrap();
        assert!(node.find_by_id("0.0.0.0").is_some(), "no `menus` param means the full tree, as before");
        let closed = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"tree","params":{"app":"TextEdit","menus":false}}"#);
        let node: Node = serde_json::from_value(closed["result"].clone()).unwrap();
        assert!(node.find_by_id("0.0.0.0").is_none());
        assert_eq!(node.find_by_id("0.0.0").unwrap().collapsed, 2);
        assert_eq!(node.find_by_id("1.0").unwrap().title, "Go", "ids are unchanged");
    }

    fn form_hub() -> Hub<FakePlatform> {
        use deskhand_core::Node;
        let rows: Vec<Node> = (0..30).map(|i| Node::new("", "AXTextField").with_title(format!("Field number {i}")).with_value(format!("v{i}"))).collect();
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title("Form").with_children(rows)]);
        t.assign_ids();
        Hub::new(Engine::new(FakePlatform::with_tree("TextEdit", t), Policy::deny(vec![])), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()))
    }

    fn open(h: &mut Hub<FakePlatform>, name: &str) -> ConnState {
        let mut c = ConnState::default();
        call(h, &mut c, &format!(r#"{{"jsonrpc":"2.0","id":0,"method":"session.open","params":{{"name":"{name}"}}}}"#));
        c
    }

    fn tree_call(h: &mut Hub<FakePlatform>, c: &mut ConnState, params: &str) -> Value {
        call(h, c, &format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tree","params":{params}}}"#))
    }

    #[test]
    fn tree_without_the_new_params_is_the_bare_tree_as_before() {
        let mut h = form_hub();
        let mut c = open(&mut h, "a");
        let r = tree_call(&mut h, &mut c, r#"{"app":"TextEdit"}"#);
        assert_eq!(r["result"]["role"], "AXApplication");
        assert!(r["result"].get("version").is_none() && r["result"].get("full").is_none(), "{r}");
    }

    #[test]
    fn a_versioned_tree_says_its_version_and_since_returns_only_the_change() {
        let mut h = form_hub();
        let mut c = open(&mut h, "a");
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":4,"method":"lease.acquire","params":{"app":"TextEdit","ttl_ms":5000}}"#);
        let r = tree_call(&mut h, &mut c, r#"{"app":"TextEdit","versioned":true}"#);
        assert_eq!(r["result"]["version"], 1);
        assert_eq!(r["result"]["full"]["role"], "AXApplication");
        let set = r#"{"jsonrpc":"2.0","id":3,"method":"act","params":{"app":"TextEdit","action":{"type":"set_value","id":"0.4","text":"changed"}}}"#;
        assert_eq!(call(&mut h, &mut c, set)["result"]["verified"], true);
        let r = tree_call(&mut h, &mut c, r#"{"app":"TextEdit","since":1}"#);
        assert_eq!((r["result"]["version"].clone(), r["result"]["base"].clone()), (json!(2), json!(1)), "{r}");
        assert_eq!(r["result"]["delta"]["changed"][0]["id"], "0.4");
        assert_eq!(r["result"]["delta"]["changed"].as_array().unwrap().len(), 1);
        assert!(r["result"].get("full").is_none());
        // "latest" means this session's own last read
        let r = tree_call(&mut h, &mut c, r#"{"app":"TextEdit","since_latest":true}"#);
        assert_eq!(r["result"]["base"], 2, "{r}");
        assert_eq!(r["result"]["delta"]["changed"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn another_connection_cannot_read_a_delta_against_a_read_it_did_not_make() {
        let mut h = form_hub();
        let mut alice = open(&mut h, "alice");
        tree_call(&mut h, &mut alice, r#"{"app":"TextEdit","versioned":true}"#);
        for (i, p) in [r#"{"app":"TextEdit","since":1}"#, r#"{"app":"TextEdit","since_latest":true}"#].into_iter().enumerate() {
            let mut bob = open(&mut h, &format!("bob{i}")); // a fresh session each: his first read becomes a base for himself
            let r = tree_call(&mut h, &mut bob, p);
            assert!(r["result"]["full"].is_object() && r["result"].get("delta").is_none(), "bob gets the whole tree: {r}");
        }
        // a closed session's numbers are gone, and a new session starts again
        call(&mut h, &mut alice, r#"{"jsonrpc":"2.0","id":2,"method":"session.close"}"#);
        let mut carol = open(&mut h, "carol");
        let r = tree_call(&mut h, &mut carol, r#"{"app":"TextEdit","since":1}"#);
        assert!(r["result"]["full"].is_object(), "{r}");
    }

    #[test]
    fn a_session_that_may_not_see_an_app_gets_no_delta_of_it() {
        let mut h = form_hub();
        let mut c = ConnState::default();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"session.open","params":{"name":"narrow","allow":["Notes"]}}"#);
        for p in [r#"{"app":"TextEdit","versioned":true}"#, r#"{"app":"TextEdit","since":1}"#, r#"{"app":"TextEdit","since_latest":true}"#] {
            assert_eq!(tree_call(&mut h, &mut c, p)["error"]["data"]["code"], "policy_blocked", "{p}");
        }
    }

    #[test]
    fn a_connection_without_a_session_cannot_ask_for_a_delta() {
        let mut h = form_hub();
        let mut c = ConnState::default();
        assert_eq!(tree_call(&mut h, &mut c, r#"{"app":"TextEdit","since":1}"#)["error"]["data"]["code"], "no_session");
    }

    #[test]
    fn bad_since_params_are_invalid_params() {
        let mut h = form_hub();
        let mut c = open(&mut h, "a");
        for p in [r#"{"app":"TextEdit","since":"one"}"#, r#"{"app":"TextEdit","since":-1}"#, r#"{"app":"TextEdit","versioned":"yes"}"#] {
            assert_eq!(tree_call(&mut h, &mut c, p)["error"]["code"], INVALID_PARAMS, "{p}");
        }
    }

    #[test]
    fn capability_goes_over_the_wire_gated_by_clipboard_mode_and_session_policy() {
        let (mut h, mut c) = opened();
        let req = |body: &str| format!(r#"{{"jsonrpc":"2.0","id":9,"method":"capability","params":{body}}}"#);
        // the clipboard is off by default
        assert_eq!(call(&mut h, &mut c, &req(r#"{"type":"clipboard_read"}"#))["error"]["data"]["code"], "policy_blocked");
        // a screenshot is an image with geometry
        let r = call(&mut h, &mut c, &req(r#"{"type":"screenshot","app":"TextEdit"}"#));
        assert_eq!(r["result"]["type"], "image", "{r}");
        assert!(r["result"]["png_b64"].as_str().unwrap().starts_with("iVBOR") && r["result"]["scale"].is_number());
        // nonsense is invalid params; no session is refused
        assert_eq!(call(&mut h, &mut c, &req(r#"{"type":"dance"}"#))["error"]["code"], INVALID_PARAMS);
        let mut fresh = ConnState::default();
        assert_eq!(call(&mut h, &mut fresh, &req(r#"{"type":"clipboard_read"}"#))["error"]["data"]["code"], "no_session");
        // a session that may not touch the app may not photograph it
        let narrow = r#"{"jsonrpc":"2.0","id":1,"method":"session.open","params":{"name":"n","deny":["TextEdit"]}}"#;
        let mut c2 = ConnState::default();
        assert!(call(&mut h, &mut c2, narrow)["result"]["session"].is_string());
        assert_eq!(call(&mut h, &mut c2, &req(r#"{"type":"screenshot","app":"TextEdit"}"#))["error"]["data"]["code"], "policy_blocked");
    }

    /// Audit (A): `lease.list` from a session lists only the apps that session may read; the person's bare connection sees every lease.
    #[test]
    fn lease_list_from_a_session_leaves_out_the_apps_it_may_not_read() {
        let (mut h, mut c) = opened();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"lease.acquire","params":{"app":"TextEdit"}}"#);
        let list = r#"{"jsonrpc":"2.0","id":3,"method":"lease.list","params":{}}"#;
        assert_eq!(call(&mut h, &mut c, list)["result"]["leases"].as_array().map(Vec::len), Some(1), "its own lease");
        let mut narrow = ConnState::default();
        call(&mut h, &mut narrow, r#"{"jsonrpc":"2.0","id":1,"method":"session.open","params":{"name":"n","deny":["TextEdit"]}}"#);
        assert_eq!(call(&mut h, &mut narrow, list)["result"]["leases"], json!([]), "a session that may not read the app is not told who holds it");
        let mut bare = ConnState::default();
        assert_eq!(call(&mut h, &mut bare, list)["result"]["leases"].as_array().map(Vec::len), Some(1), "the person sees every lease");
        // a connection whose session closed is not the person's
        call(&mut h, &mut narrow, r#"{"jsonrpc":"2.0","id":4,"method":"session.close"}"#);
        assert_eq!(call(&mut h, &mut narrow, list)["result"]["leases"], json!([]), "closing its session does not make it the person");
    }

    #[test]
    fn a_user_stop_is_refused_over_the_wire_until_resume_and_resume_is_audited() {
        let (mut h, mut c) = opened();
        let act = r#"{"jsonrpc":"2.0","id":5,"method":"act","params":{"app":"TextEdit","action":{"type":"append_text","id":"0.1","text":"x"}}}"#;
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"lease.acquire","params":{"app":"TextEdit"}}"#);
        assert!(call(&mut h, &mut c, act)["result"]["verified"].as_bool().unwrap());
        h.platform().press_escape_twice();
        let r = call(&mut h, &mut c, act);
        assert_eq!(r["error"]["data"]["code"], "stopped", "{r}");
        // reads are still served, and doctor says why nothing acts
        assert!(call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":6,"method":"tree","params":{"app":"TextEdit"}}"#)["result"]["role"].is_string());
        let d = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":7,"method":"diagnostics"}"#);
        assert!(d["result"].as_array().unwrap().iter().any(|c| c["name"] == "user stop" && c["ok"] == false), "{d}");
        // an agent's connection (it has a session) cannot lift the stop, and nothing changes
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":8,"method":"resume"}"#);
        assert_eq!(r["error"]["data"]["code"], "policy_blocked", "{r}");
        assert_eq!(call(&mut h, &mut c, act)["error"]["data"]["code"], "stopped", "still stopped");
        // a connection with no session (the person's `deskhand resume`) can
        let mut bare = ConnState::default();
        assert_eq!(call(&mut h, &mut bare, r#"{"jsonrpc":"2.0","id":8,"method":"resume"}"#)["result"], json!({}));
        assert!(call(&mut h, &mut c, act)["result"]["verified"].as_bool().unwrap());
        let m = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":9,"method":"metrics"}"#);
        assert_eq!((m["result"]["user_stops"].as_u64(), m["result"]["resumes"].as_u64(), m["result"]["stopped_refusals"].as_u64()), (Some(1), Some(1), Some(2)));
    }

    #[test]
    fn a_rate_limit_carries_its_retry_hint_in_error_data() {
        let engine = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]))
            .with_budgets(deskhand_core::Budgets { actions_per_minute: Some(1), ..Default::default() })
            .with_clock(Box::new(ManualClock::new(1_000)));
        let mut h = Hub::new(engine, Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()));
        let mut c = ConnState::default();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"t"}}"#);
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"lease.acquire","params":{"app":"TextEdit"}}"#);
        let act = r#"{"jsonrpc":"2.0","id":5,"method":"act","params":{"app":"TextEdit","action":{"type":"append_text","id":"0.1","text":"x"}}}"#;
        assert!(call(&mut h, &mut c, act)["result"].is_object());
        let r = call(&mut h, &mut c, act);
        assert_eq!(r["error"]["data"]["code"], "rate_limited");
        assert!(r["error"]["data"]["detail"].as_str().unwrap().contains("retry after 60000 ms"), "{r}");
        // an error with nothing to add has no detail, and the next error does not inherit this one's
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":6,"method":"lease.release","params":{"app":"Nope"}}"#);
        assert!(r["error"]["data"].get("detail").is_none(), "{r}");
    }

    #[test]
    fn perform_goes_over_the_wire_and_a_bad_verb_is_invalid_params() {
        let (mut h, mut c) = opened();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":4,"method":"lease.acquire","params":{"app":"TextEdit","ttl_ms":5000}}"#);
        let act = |verb: &str| format!(r#"{{"jsonrpc":"2.0","id":3,"method":"act","params":{{"app":"TextEdit","action":{{"type":"perform","id":"0.1","verb":"{verb}"}}}}}}"#);
        let r = call(&mut h, &mut c, &act("focus"));
        assert_eq!(r["result"]["delivery"], "ax", "{r}");
        assert_eq!(r["result"]["verified"], false);
        let r = call(&mut h, &mut c, &act("select:1:2"));
        assert!(r["result"].is_object(), "{r}");
        assert_eq!(call(&mut h, &mut c, &act("teleport"))["error"]["code"], INVALID_PARAMS);
        assert_eq!(call(&mut h, &mut c, &act("select:x:1"))["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn menu_undo_and_plan_go_over_the_wire() {
        let (mut h, mut c) = opened();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":4,"method":"lease.acquire","params":{"app":"TextEdit","ttl_ms":5000}}"#);
        let act = |a: &str| format!(r#"{{"jsonrpc":"2.0","id":3,"method":"act","params":{{"app":"TextEdit","action":{a}}}}}"#);
        // the fake has no menus: the platform's answer arrives as its code
        assert_eq!(call(&mut h, &mut c, &act(r#"{"type":"menu","path":["File","Save"]}"#))["error"]["data"]["code"], "not_found");
        assert_eq!(call(&mut h, &mut c, &act(r#"{"type":"menu"}"#))["error"]["code"], INVALID_PARAMS, "a path is required");
        assert_eq!(call(&mut h, &mut c, &act(r#"{"type":"undo"}"#))["error"]["data"]["code"], "not_found", "nothing kept yet");
        call(&mut h, &mut c, &act(r#"{"type":"set_value","id":"0.1","text":"x"}"#));
        assert_eq!(call(&mut h, &mut c, &act(r#"{"type":"undo"}"#))["result"]["verified"], true);
        // plan takes the same params as act and answers with a plan
        let plan = |a: &str| format!(r#"{{"jsonrpc":"2.0","id":5,"method":"plan","params":{{"app":"TextEdit","action":{a}}}}}"#);
        let r = call(&mut h, &mut c, &plan(r#"{"type":"set_value","id":"0.1","text":"x"}"#));
        assert_eq!(r["result"]["verdict"], "would", "{r}");
        let r = call(&mut h, &mut c, &plan(r#"{"type":"set_value","id":"7","text":"x"}"#));
        assert_eq!((r["result"]["verdict"].as_str(), r["result"]["code"].as_str()), (Some("refused"), Some("not_found")), "{r}");
        assert_eq!(call(&mut h, &mut c, &plan(r#"{"type":"teleport"}"#))["error"]["code"], INVALID_PARAMS);
        let mut fresh = ConnState::default();
        assert_eq!(call(&mut h, &mut fresh, &plan(r#"{"type":"undo"}"#))["error"]["data"]["code"], "no_session");
        // every action's wire form parses back to itself
        for a in [Action::Menu { path: vec!["File".into(), "Save As…".into()] }, Action::Undo, Action::Activate] {
            let w: WireAction = serde_json::from_value(wire_action(&a)).unwrap();
            assert_eq!(format!("{:?}", Action::try_from(w).unwrap()), format!("{a:?}"));
        }
    }

    #[test]
    fn quit_and_app_infos_are_additive_and_old_shapes_are_unchanged() {
        // zoom and quit_app: `act` takes {"type":"quit"}, `app_infos` is a new method, `apps` still answers names
        let w: WireAction = serde_json::from_value(json!({"type": "quit"})).unwrap();
        assert!(matches!(Action::try_from(w).unwrap(), Action::Quit));
        assert_eq!(wire_action(&Action::Quit), json!({"type": "quit"}));
        let mut fresh = ConnState::default();
        let mut h = hub();
        assert_eq!(call(&mut h, &mut fresh, r#"{"jsonrpc":"2.0","id":1,"method":"app_infos"}"#)["error"]["data"]["code"], "no_session", "a known method, so it needs a session, not 'unknown method'");
        let (mut h, mut c) = opened();
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"app_infos"}"#);
        assert_eq!(r["result"], json!([{"name": "TextEdit"}]), "{r}");
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":3,"method":"apps"}"#);
        assert_eq!(r["result"], json!(["TextEdit"]));
        // a zoom is a capability: the rectangle is checked, and the picture says where it is
        let req = |body: &str| format!(r#"{{"jsonrpc":"2.0","id":9,"method":"capability","params":{body}}}"#);
        let r = call(&mut h, &mut c, &req(r#"{"type":"zoom","app":"TextEdit","x":10,"y":10,"w":100.5,"h":50}"#));
        assert_eq!((r["result"]["type"].as_str(), r["result"]["width_pt"].as_f64()), (Some("image"), Some(100.5)), "{r}");
        assert_eq!(call(&mut h, &mut c, &req(r#"{"type":"zoom","app":"TextEdit","x":10,"y":10,"w":-5,"h":50}"#))["error"]["data"]["code"], "invalid_input");
        assert_eq!(call(&mut h, &mut c, &req(r#"{"type":"zoom","app":"TextEdit","x":10,"y":10}"#))["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn app_infos_carry_frontmost_and_instance_and_a_bare_name_for_two_instances_is_refused_with_the_pids() {
        // protocol 0.13.0: additive fields on `app_infos`, `Name#pid` as `app`, and the refusal that lists the pids
        assert!(PROTOCOL_VERSION >= "0.13.0"); // the instance fields came in 0.13.0 (R7.6 is 0.14.0)
        let mut h = Hub::new(Engine::new(FakePlatform::new("TextEdit").with_instances(&[412, 901]).with_front_instance(901), Policy::deny(vec![])), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()));
        let mut c = ConnState::default();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"t"}}"#);
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"app_infos"}"#);
        assert_eq!(r["result"], json!([
            {"name": "TextEdit", "pid": 412, "frontmost": false, "instance": 1},
            {"name": "TextEdit", "pid": 901, "frontmost": true, "instance": 2},
        ]), "{r}");
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"tree","params":{"app":"TextEdit"}}"#);
        assert_eq!(r["error"]["data"]["code"], "not_found", "{r}");
        let detail = r["error"]["data"]["detail"].as_str().unwrap_or_default();
        assert!(detail.starts_with("ambiguous_app:") && detail.contains("412") && detail.contains("901"), "{r}");
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":3,"method":"tree","params":{"app":"TextEdit#901"}}"#);
        assert!(r["result"].is_object(), "{r}");
    }

    #[test]
    fn every_call_notes_the_process_the_kernel_names_now_and_keeps_the_earlier_ones_protected() {
        // `LOCAL_PEERPID` is the last process to operate on the socket, and the server re-reads it before each request
        let mut h = Hub::new(Engine::new(FakePlatform::new("TextEdit").with_quit_protected_host(4242), Policy::deny(vec![])), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()));
        let mut c = ConnState { peer_pid: Some(77), ..ConnState::default() };
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"t"}}"#);
        assert!(r["result"]["session"].is_string(), "{r}");
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"lease.acquire","params":{"app":"TextEdit"}}"#);
        let quit = r#"{"jsonrpc":"2.0","id":2,"method":"act","params":{"app":"TextEdit","action":{"type":"quit"}}}"#;
        // the socket is handed to another process: the next request is judged with its chain
        c.peer_pid = Some(4242);
        assert_eq!(call(&mut h, &mut c, quit)["error"]["data"]["code"], "policy_blocked");
        // it goes away and the first one is back: still refused
        c.peer_pid = Some(77);
        assert_eq!(call(&mut h, &mut c, quit)["error"]["data"]["code"], "policy_blocked", "the union is kept for the life of the session");
        // a plan, which asks nothing, notes it too
        let (mut h2, mut c2) = (Hub::new(Engine::new(FakePlatform::new("TextEdit").with_quit_protected_host(4242), Policy::deny(vec![])), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new())), ConnState::default());
        call(&mut h2, &mut c2, r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"t"}}"#);
        c2.peer_pid = Some(4242);
        let r = call(&mut h2, &mut c2, r#"{"jsonrpc":"2.0","id":3,"method":"plan","params":{"app":"TextEdit","action":{"type":"quit"}}}"#);
        assert_eq!(r["result"]["code"], "policy_blocked", "{r}");
    }

    #[test]
    fn lease_then_act_round_trip() {
        let (mut h, mut c) = opened();
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":"a","method":"tree","params":{"app":"TextEdit"}}"#);
        assert_eq!(r["id"], "a");
        assert_eq!(r["result"]["role"], "AXApplication");

        let act = r#"{"jsonrpc":"2.0","id":3,"method":"act","params":{"app":"TextEdit","action":{"type":"append_text","id":"0.1","text":"hi"}}}"#;
        assert_eq!(call(&mut h, &mut c, act)["error"]["data"]["code"], "no_lease");
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":4,"method":"lease.acquire","params":{"app":"TextEdit","ttl_ms":5000}}"#);
        assert_eq!(r["result"]["ttl_ms"], 5000);
        let r = call(&mut h, &mut c, act);
        assert_eq!(r["result"]["verified"], true);
        assert_eq!(r["result"]["after"], "hi");
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":5,"method":"lease.release","params":{"app":"TextEdit"}}"#);
        assert!(r["result"].is_object());
    }

    #[test]
    fn a_window_lease_has_its_own_answer_and_taking_it_back_is_the_persons() {
        let (mut h, mut c) = opened();
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"lease.acquire","params":{"app":"TextEdit","window":"0","ttl_ms":5000}}"#);
        assert_eq!((&r["result"]["scope"], &r["result"]["ttl_ms"], &r["result"]["window"]["title"]), (&json!("window"), &json!(5000), &json!("Untitled")), "{r}");
        // an app lease answers as it did, with its scope added
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"lease.release","params":{"app":"TextEdit","window":"0"}}"#);
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":3,"method":"lease.acquire","params":{"app":"TextEdit"}}"#);
        assert_eq!((&r["result"]["scope"], r["result"].get("window")), (&json!("app"), None), "{r}");
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":4,"method":"lease.acquire","params":{"app":"TextEdit","window":"9"}}"#);
        assert_eq!(r["error"]["data"]["code"], "not_found", "{r}");
        // anyone lists who holds what
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":5,"method":"lease.list","params":{}}"#);
        assert_eq!((r["result"]["leases"][0]["scope"].clone(), r["result"]["leases"][0]["name"].clone()), (json!("app"), json!("t")), "{r}");
        // a connection that has a session cannot take back; a bare one can
        for m in ["lease.take_back", "lease.give_back"] {
            let r = call(&mut h, &mut c, &format!(r#"{{"jsonrpc":"2.0","id":6,"method":"{m}","params":{{"app":"TextEdit"}}}}"#));
            assert_eq!(r["error"]["data"]["code"], "policy_blocked", "{m}: {r}");
        }
        assert!(h.lease_holder("TextEdit").is_some(), "the refused call dropped nothing");
        let mut person = ConnState::default();
        let r = call(&mut h, &mut person, r#"{"jsonrpc":"2.0","id":7,"method":"lease.take_back","params":{"app":"TextEdit","ttl_ms":60000}}"#);
        assert_eq!(r["result"]["dropped"][0]["scope"], "app", "{r}");
        let r = call(&mut h, &mut person, r#"{"jsonrpc":"2.0","id":8,"method":"lease.acquire","params":{"app":"TextEdit"}}"#);
        assert_eq!(r["error"]["data"]["code"], "no_session", "a bare connection still cannot lease: {r}");
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":9,"method":"lease.acquire","params":{"app":"TextEdit"}}"#);
        assert_eq!((&r["error"]["data"]["code"], r["error"]["data"]["detail"].as_str().unwrap_or("").contains("the person")), (&json!("locked"), true), "{r}");
        let r = call(&mut h, &mut person, r#"{"jsonrpc":"2.0","id":10,"method":"lease.give_back","params":{"app":"TextEdit"}}"#);
        assert!(r["result"].is_object(), "{r}");
    }

    #[test]
    fn one_session_per_connection_and_close_resets() {
        let (mut h, mut c) = opened();
        let again = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"session.open","params":{"name":"x"}}"#);
        assert_eq!(again["error"]["data"]["code"], "invalid_input");
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"session.close"}"#);
        assert!(c.session.is_none());
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":3,"method":"metrics"}"#);
        assert_eq!(r["error"]["data"]["code"], "no_session");
    }

    #[test]
    fn session_policy_is_enforced_over_the_wire() {
        let (mut h, mut c) = (hub(), ConnState::default());
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"session.open","params":{"name":"narrow","allow":["Notes"]}}"#);
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"tree","params":{"app":"TextEdit"}}"#);
        assert_eq!(r["error"]["data"]["code"], "policy_blocked");
    }

    #[test]
    fn app_errors_carry_the_deskhand_code() {
        let mut h = hub_with(Policy::deny(vec!["TextEdit".into()]));
        let mut c = ConnState::default();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"t"}}"#);
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"tree","params":{"app":"TextEdit"}}"#);
        assert_eq!(r["error"]["code"], APP_ERROR);
        assert_eq!(r["error"]["data"]["code"], "policy_blocked");
    }

    #[test]
    fn malformed_input_gets_standard_errors() {
        let (mut h, mut c) = opened();
        assert_eq!(call(&mut h, &mut c, "not json")["error"]["code"], PARSE_ERROR);
        assert_eq!(call(&mut h, &mut c, "[1,2]")["error"]["code"], INVALID_REQUEST);
        assert_eq!(call(&mut h, &mut c, r#"{"id":1,"method":"tree"}"#)["error"]["code"], INVALID_REQUEST);
        assert_eq!(call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#)["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"tree","params":{}}"#)["error"]["code"], INVALID_PARAMS);
        let bad = r#"{"jsonrpc":"2.0","id":1,"method":"act","params":{"app":"TextEdit","action":{"type":"explode"}}}"#;
        assert_eq!(call(&mut h, &mut c, bad)["error"]["code"], INVALID_PARAMS);
        let empty_name = r#"{"jsonrpc":"2.0","id":1,"method":"session.open","params":{"name":""}}"#;
        let (mut h2, mut c2) = (hub(), ConnState::default());
        assert_eq!(call(&mut h2, &mut c2, empty_name)["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn subscribe_streams_events_into_the_connection_queue() {
        use deskhand_core::Item;
        let (mut h, mut c) = opened();
        let bus = h.platform().bus();
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"subscribe","params":{"app":"TextEdit","kinds":["value_changed"]}}"#);
        let sub = r["result"]["subscription"].as_str().unwrap().to_string();
        bus.emit(Event::new("TextEdit", EventKind::TitleChanged)); // filtered out
        bus.emit(Event::new("TextEdit", EventKind::ValueChanged).with_id("0.1").with_value("hi"));
        let got = c.events.pop(std::time::Duration::from_millis(50));
        let Some(Item::Event(d)) = got else { panic!("expected an event, got {got:?}") };
        assert_eq!(d.subscription, sub);
        assert_eq!(d.event.kind, EventKind::ValueChanged);
        assert!(c.events.pop(std::time::Duration::from_millis(20)).is_none(), "the title event must be filtered");
        let line: Value = serde_json::from_str(&event_notification(&d)).unwrap();
        assert_eq!(line["method"], "event");
        assert!(line.get("id").is_none(), "notifications carry no id");
        assert_eq!(line["params"]["event"]["value"], "hi");
        assert!(line["params"]["event"].get("secure").is_none(), "an ordinary field says nothing about secure: {line}");
        // R7.9: the backend's word that an element is a password field crosses the socket, so `deskhand record --daemon`
        // leaves it out as it does in process
        bus.emit(Event::new("TextEdit", EventKind::ValueChanged).with_id("0.2").with_role("AXTextField").with_title("PIN").with_secure(true));
        let Some(Item::Event(d)) = c.events.pop(std::time::Duration::from_millis(50)) else { panic!("expected the secure event") };
        let line: Value = serde_json::from_str(&event_notification(&d)).unwrap();
        assert_eq!(line["params"]["event"]["secure"], true, "{line}");
        let back: deskhand_core::Event = serde_json::from_value(line["params"]["event"].clone()).unwrap();
        assert!(back.secure && back.value.is_none());

        let r = call(&mut h, &mut c, &format!(r#"{{"jsonrpc":"2.0","id":2,"method":"unsubscribe","params":{{"subscription":"{sub}"}}}}"#));
        assert!(r["result"].is_object());
        bus.emit(Event::new("TextEdit", EventKind::ValueChanged));
        assert!(c.events.pop(std::time::Duration::from_millis(20)).is_none());
        let r = call(&mut h, &mut c, &format!(r#"{{"jsonrpc":"2.0","id":3,"method":"unsubscribe","params":{{"subscription":"{sub}"}}}}"#));
        assert_eq!(r["error"]["data"]["code"], "not_found");
    }

    #[test]
    fn subscribe_respects_policy_and_the_cap() {
        let (mut h, mut c) = opened();
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"subscribe","params":{"app":"Nope"}}"#);
        assert_eq!(r["error"]["data"]["code"], "not_found");
        for i in 0..MAX_SUBSCRIPTIONS {
            let r = call(&mut h, &mut c, &format!(r#"{{"jsonrpc":"2.0","id":{i},"method":"subscribe","params":{{"app":"TextEdit"}}}}"#));
            assert!(r["result"]["subscription"].is_string(), "{r}");
        }
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":99,"method":"subscribe","params":{"app":"TextEdit"}}"#);
        assert_eq!(r["error"]["data"]["code"], "unavailable");
    }

    #[test]
    fn dropping_the_connection_state_unsubscribes() {
        let (mut h, mut c) = opened();
        let bus = h.platform().bus();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"subscribe","params":{"app":"TextEdit"}}"#);
        assert_eq!(bus.subscriber_count(), 1);
        drop(c);
        assert_eq!(bus.subscriber_count(), 0);
    }

    #[test]
    fn notifications_get_no_reply() {
        let (mut h, mut c) = opened();
        assert!(handle_line(&mut h, &mut c, r#"{"jsonrpc":"2.0","method":"metrics"}"#).is_none());
    }

    #[test]
    fn metrics_reflect_calls() {
        let (mut h, mut c) = opened();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"tree","params":{"app":"TextEdit"}}"#);
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"metrics"}"#);
        assert_eq!(r["result"]["reads"], 1);
    }
    // ---- R3.4 batches ----
    #[test]
    fn batch_marks_need_a_session_pair_up_and_never_take_cut_short_from_the_client() {
        let log = MemoryLog::new();
        let mut h = Hub::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])), Box::new(ManualClock::new(1_000)), Box::new(log.clone()));
        let mut bare = ConnState::default();
        assert_eq!(rpc(&mut h, &mut bare, "batch.begin", json!({"steps": 2}))["error"]["data"]["code"], "no_session");
        let mut c = open(&mut h, "agent");
        assert_eq!(rpc(&mut h, &mut c, "batch.end", json!({"planned": 1, "ran": 1}))["error"]["data"]["code"], "invalid_input", "an end with no begin");
        assert_eq!(rpc(&mut h, &mut c, "batch.begin", json!({"steps": 3, "rollback": true}))["result"], json!({}));
        // a client that claims its own batch was cut short is not believed: that word is the daemon's
        assert_eq!(rpc(&mut h, &mut c, "batch.end", json!({"planned": 3, "ran": 3, "rollback": true, "cut_short": true}))["result"], json!({}));
        let ev: Vec<(String, Option<String>)> = log.records().into_iter().filter(|r| r.event.starts_with("batch.")).map(|r| (r.event, r.detail)).collect();
        assert_eq!(ev, [("batch.begin".to_string(), Some("steps=3 rollback=true".to_string())), ("batch.end".to_string(), Some("ran=3 of 3 rollback=true".to_string()))]);
        // a second begin while one is open ends the first as cut short
        rpc(&mut h, &mut c, "batch.begin", json!({"steps": 1}));
        rpc(&mut h, &mut c, "batch.begin", json!({"steps": 2}));
        let last: Vec<String> = log.records().into_iter().filter(|r| r.event == "batch.end").filter_map(|r| r.detail).collect();
        assert!(last[1].contains("cut_short=true"), "{last:?}");
    }

    // ---- r4.2 approvals ----
    fn asking_hub() -> (Hub<FakePlatform>, MemoryLog) {
        let log = MemoryLog::new();
        let policy = Policy::deny(vec![]).with_ask(deskhand_core::AskRules { apps: vec!["TextEdit".into()], actions: vec!["clipboard_write".into()], ..Default::default() });
        let engine = Engine::new(FakePlatform::new("TextEdit"), policy).with_clipboard(deskhand_core::ClipboardMode::ReadWrite);
        (Hub::new(engine, Box::new(ManualClock::new(1_000)), Box::new(log.clone())), log)
    }

    fn rpc(h: &mut Hub<FakePlatform>, c: &mut ConnState, method: &str, params: Value) -> Value {
        call(h, c, &json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}).to_string())
    }

    fn append(text: &str) -> Value { json!({"app": "TextEdit", "action": {"type": "append_text", "id": "0.1", "text": text}}) }

    fn agent(h: &mut Hub<FakePlatform>) -> ConnState {
        let mut c = open(h, "agent");
        rpc(h, &mut c, "lease.acquire", json!({"app": "TextEdit", "ttl_ms": 60_000}));
        c
    }

    #[test]
    fn an_agents_connection_can_neither_list_nor_decide_approvals_even_after_closing_its_session() {
        // mutation check: drop the session test in `approvals_method` and the agent approves its own request
        let (mut h, log) = asking_hub();
        let mut approver = ConnState::default();
        rpc(&mut h, &mut approver, "approvals.list", json!({}));
        let mut a = agent(&mut h);
        let r = rpc(&mut h, &mut a, "act", append("hi"));
        assert_eq!(r["error"]["data"]["code"], "approval_required", "{r}");
        let id = r["error"]["data"]["approval"]["id"].as_str().unwrap().to_string();
        for m in ["approvals.list", "approvals.decide"] {
            let r = rpc(&mut h, &mut a, m, json!({"id": id, "decision": "approve"}));
            assert_eq!(r["error"]["data"]["code"], "policy_blocked", "{m}: {r}");
        }
        let l = rpc(&mut h, &mut approver, "approvals.list", json!({}));
        assert_eq!(l["result"]["approvals"][0]["state"], "pending", "none of that approved it: {l}");
        // close the session and try again on the same connection
        rpc(&mut h, &mut a, "session.close", json!({}));
        let r = rpc(&mut h, &mut a, "approvals.decide", json!({"id": id, "decision": "approve"}));
        assert_eq!(r["error"]["data"]["code"], "policy_blocked", "a connection that had a session is the agent's for good: {r}");
        assert!(a.approver.is_none());
        // the refusals are on the record
        assert!(log.records().iter().filter(|r| r.event.starts_with("approvals.") && r.result == "policy_blocked").count() >= 3, "{:?}", log.records());
    }

    #[test]
    fn a_connection_with_no_session_lists_decides_and_the_agent_then_goes_through_once() {
        let (mut h, log) = asking_hub();
        let mut approver = ConnState::default();
        let r = rpc(&mut h, &mut approver, "approvals.list", json!({"client": "cli"}));
        assert_eq!((r["result"]["approver"].as_str(), r["result"]["approvals"].as_array().map(Vec::len)), (Some("approver-1"), Some(0)), "{r}");
        let mut a = agent(&mut h);
        let r = rpc(&mut h, &mut a, "act", append("hello"));
        assert_eq!(r["error"]["data"]["code"], "approval_required");
        let notice = &r["error"]["data"]["approval"];
        assert!(r["error"]["data"]["detail"].as_str().unwrap().contains(notice["id"].as_str().unwrap()), "{r}");
        assert!(notice["summary"].as_str().unwrap().contains("append 5 characters"), "{r}");
        assert_eq!(notice["expires_in_ms"], 120_000);
        let id = notice["id"].as_str().unwrap().to_string();
        let l = rpc(&mut h, &mut approver, "approvals.list", json!({}));
        assert_eq!(l["result"]["approvals"][0]["id"], id.as_str());
        assert_eq!(l["result"]["approvals"][0]["session"], a.session.clone().unwrap().as_str());
        // the second poll with a cursor sees nothing new
        let seq = l["result"]["approvals"][0]["seq"].as_u64().unwrap();
        assert_eq!(rpc(&mut h, &mut approver, "approvals.list", json!({"since": seq}))["result"]["approvals"].as_array().unwrap().len(), 0);
        let d = rpc(&mut h, &mut approver, "approvals.decide", json!({"id": id, "decision": "approve"}));
        assert_eq!((d["result"]["state"].as_str(), d["result"]["decided_by"].as_str()), (Some("approved"), Some("approver-1")), "{d}");
        assert_eq!(rpc(&mut h, &mut a, "act", append("hello"))["result"]["verified"], true);
        assert_eq!(rpc(&mut h, &mut a, "act", append("hello"))["error"]["data"]["code"], "approval_required", "single use, over the wire too");
        let dec = log.records().into_iter().find(|r| r.event == "approval.decision").unwrap();
        assert!(dec.detail.unwrap().contains("by approver-1 (client cli)"));
        // deciding what is unknown, or again, or with a word that is not a decision
        assert_eq!(rpc(&mut h, &mut approver, "approvals.decide", json!({"id": "ap-99", "decision": "approve"}))["error"]["data"]["code"], "not_found");
        assert_eq!(rpc(&mut h, &mut approver, "approvals.decide", json!({"id": id, "decision": "approve"}))["error"]["data"]["code"], "conflict");
        assert_eq!(rpc(&mut h, &mut approver, "approvals.decide", json!({"id": id, "decision": "maybe"}))["error"]["code"], INVALID_PARAMS);
        assert_eq!(rpc(&mut h, &mut approver, "approvals.decide", json!({"id": id}))["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn without_an_approver_connected_ask_is_a_refusal_and_it_comes_back_when_one_leaves() {
        let (mut h, _) = asking_hub();
        let mut a = agent(&mut h);
        assert_eq!(rpc(&mut h, &mut a, "act", append("x"))["error"]["data"]["code"], "approval_denied");
        let mut approver = ConnState::default();
        rpc(&mut h, &mut approver, "approvals.list", json!({}));
        assert_eq!(rpc(&mut h, &mut a, "act", append("x"))["error"]["data"]["code"], "approval_required");
        // what the server does when the approver's connection ends
        h.detach_approver(&approver.approver.take().unwrap());
        assert_eq!(rpc(&mut h, &mut a, "act", append("y"))["error"]["data"]["code"], "approval_denied");
    }

    #[test]
    fn an_approver_connection_cannot_become_an_agent() {
        let (mut h, _) = asking_hub();
        let mut approver = ConnState::default();
        rpc(&mut h, &mut approver, "approvals.list", json!({}));
        let r = rpc(&mut h, &mut approver, "session.open", json!({"name": "sneaky"}));
        assert_eq!(r["error"]["data"]["code"], "policy_blocked", "{r}");
        assert!(approver.session.is_none());
    }

    #[test]
    fn an_approval_id_names_the_request_and_is_checked_against_the_action() {
        let (mut h, _) = asking_hub();
        let mut approver = ConnState::default();
        rpc(&mut h, &mut approver, "approvals.list", json!({}));
        let mut a = agent(&mut h);
        let id = rpc(&mut h, &mut a, "act", append("one"))["error"]["data"]["approval"]["id"].as_str().unwrap().to_string();
        rpc(&mut h, &mut approver, "approvals.decide", json!({"id": id, "decision": "approve"}));
        let mut other = append("two");
        other["approval_id"] = json!(id);
        assert_eq!(rpc(&mut h, &mut a, "act", other)["error"]["data"]["code"], "approval_denied", "another action cannot use it");
        let mut same = append("one");
        same["approval_id"] = json!(id);
        assert_eq!(rpc(&mut h, &mut a, "act", same)["result"]["verified"], true);
        // a dry run parks nothing and says would_ask
        let p = rpc(&mut h, &mut a, "plan", append("three"));
        assert_eq!((p["result"]["verdict"].as_str(), p["result"]["code"].as_str()), (Some("would_ask"), Some("approval_required")), "{p}");
        let l = rpc(&mut h, &mut approver, "approvals.list", json!({}));
        assert!(l["result"]["approvals"].as_array().unwrap().is_empty(), "{l}");
        // the clipboard too: the id travels in the capability's params
        let w = rpc(&mut h, &mut a, "capability", json!({"type": "clipboard_write", "text": "x"}));
        assert_eq!(w["error"]["data"]["code"], "approval_required", "{w}");
        let cid = w["error"]["data"]["approval"]["id"].as_str().unwrap().to_string();
        rpc(&mut h, &mut approver, "approvals.decide", json!({"id": cid, "decision": "approve"}));
        let ok = rpc(&mut h, &mut a, "capability", json!({"type": "clipboard_write", "text": "x", "approval_id": cid}));
        assert!(ok["result"].is_object(), "{ok}");
    }
    // ---- end r4.2 approvals ----
    // ---- wave3/windows ----
    #[test]
    fn window_operations_and_the_window_list_go_over_the_wire_and_are_checked_on_arrival() {
        use deskhand_core::WindowOp;
        // every operation survives the trip, with the numbers it carries
        for op in [WindowOp::Raise, WindowOp::Move { x: -20, y: 30 }, WindowOp::Resize { w: 640, h: 480 }, WindowOp::Minimize, WindowOp::Restore, WindowOp::Close, WindowOp::Fullscreen, WindowOp::ExitFullscreen] {
            let a = Action::Window { id: "0.1".into(), title: Some("never sent".into()), op };
            let wire = wire_action(&a);
            assert_eq!(wire["type"], "window");
            assert!(!wire.to_string().contains("never sent"), "the listed title is the engine's, not a client's: {wire}");
            match Action::try_from(serde_json::from_value::<WireAction>(wire).unwrap()).unwrap() {
                Action::Window { id, title, op: back } => assert_eq!((id.as_str(), title, back), ("0.1", None, op)),
                other => panic!("{other:?}"),
            }
        }
        let (mut h, mut c) = opened();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":4,"method":"lease.acquire","params":{"app":"TextEdit","ttl_ms":5000}}"#);
        let act = |a: &str| format!(r#"{{"jsonrpc":"2.0","id":3,"method":"act","params":{{"app":"TextEdit","action":{a}}}}}"#);
        let r = call(&mut h, &mut c, &act(r#"{"type":"window","id":"0","op":"move","x":12,"y":34}"#));
        assert_eq!(r["result"]["verified"], true, "{r}");
        // a client cannot send what no window can have: refused on arrival, as invalid params
        for bad in [r#"{"type":"window","id":"0","op":"move","x":99999,"y":0}"#, r#"{"type":"window","id":"0","op":"resize","w":10,"h":10}"#, r#"{"type":"window","id":"0","op":"maximize"}"#, r#"{"type":"window","id":"0","op":"move","x":1}"#, r#"{"type":"window","op":"close"}"#, r#"{"type":"window","id":"0","op":"close","w":5}"#] {
            assert_eq!(call(&mut h, &mut c, &act(bad))["error"]["code"], INVALID_PARAMS, "{bad}");
        }
        assert_eq!(call(&mut h, &mut c, &act(r#"{"type":"window","id":"5","op":"close"}"#))["error"]["data"]["code"], "not_found");
        let req = |body: &str| format!(r#"{{"jsonrpc":"2.0","id":9,"method":"capability","params":{body}}}"#);
        let r = call(&mut h, &mut c, &req(r#"{"type":"windows","app":"TextEdit"}"#));
        assert_eq!(r["result"]["type"], "windows", "{r}");
        assert_eq!((r["result"]["windows"][0]["id"].as_str(), r["result"]["windows"][0]["bounds"]["x"].as_i64()), (Some("0"), Some(12)));
        let plan = format!(r#"{{"jsonrpc":"2.0","id":5,"method":"plan","params":{{"app":"TextEdit","action":{}}}}}"#, r#"{"type":"window","id":"0","op":"close"}"#);
        assert_eq!(call(&mut h, &mut c, &plan)["result"]["verdict"], "would");
    }
    // ---- end wave3/windows ----
}
