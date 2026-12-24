use crate::{
    ActJob, ActRan, ActStart, ApprovalEvent, ApprovalState, ApprovalView, Action, AuditSink, Base, Check, Clock, ElementId, Engine, ErrorCode, EventSink, LiveSource, Metrics, NewEntry, Node, Outcome, Plan, Platform,
    ActCall, CapRan, Policy, Prefetch, ReadTicket, Secret, Subscription, TreeRead,
};
use crate::{Lanes, ShadowHit};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod window_leases; // R7.6: leases on one window of an app, and the person taking one back
pub use window_leases::{element_in_window, target_of, Granted, LeaseView, LeasedWindow, Target, DEFAULT_HOLD_MS, MAX_HOLD_MS, PERSON, TAKEN_BACK};

pub const DEFAULT_LEASE_MS: u64 = 30_000;
pub const MIN_LEASE_MS: u64 = 1_000;
pub const MAX_LEASE_MS: u64 = 600_000;
pub const MAX_SESSIONS: usize = 256;

struct SessionState {
    name: String,
    /// Can only narrow the daemon's policy: an app must pass both.
    policy: Policy,
    /// The processes the session's client is: the one on the other end of the socket as the kernel says (when the
    /// platform can say) and the one the client names. `quit_app` never quits the app that runs either. The named one
    /// can only add to what the kernel gave, never take it away.
    host_pids: Vec<u32>,
    /// More processes than `MAX_HOST_PIDS` were seen on the socket, so the list is no longer the whole chain: a quit is
    /// refused for the session from then on (`host_chain_saturated`), and nothing was ever dropped to make room.
    host_saturated: bool,
}

struct Lease {
    owner: String,
    expires_ms: u64,
    /// The TTL the session asked for: activity renews for this long, not for the default.
    ttl_ms: u64,
}

/// Who a recorded step came from.
pub struct StepWho<'a> {
    pub sid: &'a str,
    /// The name the client gave the session (client-chosen: data, never trusted).
    pub name: &'a str,
    pub now_ms: u64,
}

/// A live recording (`deskhand daemon --record <dir>`): every read and action of every session, with its result, as the
/// session saw it. It is a copy for replay, not a gate: it cannot refuse anything and a failure to write is its own to report.
pub trait StepSink: Send {
    fn tree(&mut self, who: &StepWho, app: &str, result: Result<&Node, ErrorCode>);
    fn act(&mut self, who: &StepWho, app: &str, action: &Action, result: Result<&Outcome, ErrorCode>);
    /// A `run_steps` batch begins (R3.4): until `batch_end`, the session's reads and actions belong to one segment. Default:
    /// nothing, so each is recorded by itself as before.
    fn batch_begin(&mut self, _who: &StepWho, _planned: usize, _rollback: bool) {}
    /// The batch ended; write the segment. A session that closes first has its open batch written as incomplete.
    fn batch_end(&mut self, _who: &StepWho, _summary: &crate::BatchSummary) {}
    /// The session is over; its file is complete.
    fn closed(&mut self, sid: &str);
}

/// What a lease is held on: the app, not one process of it. `TextEdit#101` and `TextEdit#202` are instances of `TextEdit`, and
/// a lease on any of them, or on the bare name, is a lease on all, so a session that holds `TextEdit` cannot be bypassed by a
/// second session naming one instance (and two sessions cannot split the instances of one app between them).
fn lease_key(app: &str) -> &str { crate::split_instance(app).0 }

/// The daemon's shared state: one engine, plus sessions, leases and the audit log.
///
/// Leases are per app today (the Api has no window ids yet); window-level locks
/// come with the multi-agent capability. A lease is held by exactly one session,
/// expires unless renewed (every successful `act` renews it), and is dropped when
/// its session closes.
pub struct Hub<P: Platform> {
    engine: Engine<P>,
    clock: Box<dyn Clock>,
    audit: Box<dyn AuditSink>,
    boot_ms: u64,
    next: u64,
    sessions: HashMap<String, SessionState>,
    leases: HashMap<String, Lease>,
    /// R7.6: the leases on one window of an app (`window_leases.rs`); the app's own lease above still covers every window.
    window_leases: window_leases::WindowLeases,
    /// wave2/browser: the tabs each session opened or took over, as (app, tab), so they are let go when it ends.
    browser_tabs: HashMap<String, Vec<(String, i64)>>,
    /// r4.2 approvals: the connections that may decide a request (name to the client's own label), and the counter
    /// that names them. Never a session: an agent's session cannot be one of these.
    approvers: HashMap<String, String>,
    /// r4.2 approvals: an approver that decides for one session only (MCP elicitation: the agent's own host answers for that
    /// agent's session and nobody else's). It counts as someone to ask for that session alone, and may only list and decide
    /// that session's requests. An approver not in this map is a person's (any session).
    approver_scope: HashMap<String, String>,
    next_approver: u64,
    /// r4.2 approvals, prompt mode: the one approver whose decision counts (the daemon's own on-screen prompt). While it is
    /// set, a decision from any other connection is refused, so an agent that can reach the socket cannot approve itself.
    decider: Option<String>,
    /// A live recording, when asked for.
    recorder: Option<Box<dyn StepSink>>,
    /// R3.4: the sessions that have a `run_steps` batch open, with its planned step count.
    open_batches: HashMap<String, usize>,
    /// r5.5: the backend's handle for reading without this hub's lock, when it has one.
    live: Option<Arc<dyn LiveSource>>,
    /// F5: one app takes one action at a time (see `Lanes`).
    lanes: Arc<Lanes>,
    /// r7.8: privacy-safe action/latency telemetry for `metrics` and optional OTLP export.
    telemetry: crate::observability::Telemetry,
    /// F5: how long each path held the hub lock (`lockhold`).
    lock_holds: crate::LockHolds,
    /// R4.1: every watch started, with the flag that stops its events: a reload that refuses the app's `read` sets it. Weak, so a
    /// watch that ended (its sink dropped) leaves nothing behind.
    watches: Vec<(String, String, std::sync::Weak<std::sync::atomic::AtomicBool>)>,
}

/// How a read is answered: the bare tree (`tree`) or numbered, with a delta when asked (`tree_read`).
#[derive(Debug, Clone)]
pub enum ReadMode {
    View,
    Versioned(Option<Base>),
}

/// The answer to a `ReadMode`.
#[derive(Debug)]
pub enum ReadAnswer {
    View(Node),
    Versioned(TreeRead),
}

/// A read that passed its checks and waits for the platform (R5.5). Made by `Hub::read_start`; `fetch` makes the platform
/// call and needs no lock; `Hub::read_finish` turns the answer into the hub's own, with its counters, audit line and recording.
pub struct ReadJob {
    sid: String,
    app: String,
    menus: bool,
    mode: ReadMode,
    ticket: ReadTicket,
    source: Option<Arc<dyn LiveSource>>,
}

/// What the platform answered, and how long it took.
pub struct Fetched {
    result: Result<Node, ErrorCode>,
    took: Duration,
    unlocked: bool,
    /// The empty-tree fallback, read from the app's pixels right after the platform call (F5), when the answer called for it.
    pixels: Option<crate::PixelAnswer>,
}

impl ReadJob {
    /// Whether `fetch` can be called without the hub lock (the backend gave a `LiveSource`).
    pub fn is_unlocked(&self) -> bool { self.source.is_some() }

    /// The platform call, made on the calling thread without touching the hub. Only for a job whose `is_unlocked` is
    /// true: with no `LiveSource` there is nothing to call without the hub, and the answer is `unavailable`.
    pub fn fetch(&self) -> Fetched {
        let t0 = Instant::now();
        match self.source.as_ref() {
            Some(src) => {
                let result = src.tree_view(&self.app, self.menus);
                let took = t0.elapsed();
                // an empty tree is read from the app's pixels here too, still without the lock (the recogniser can take seconds)
                let pixels = self.ticket.read_pixels_for(&result);
                Fetched { result, took, unlocked: true, pixels }
            }
            None => Fetched { result: Err(ErrorCode::Unavailable), took: t0.elapsed(), unlocked: false, pixels: None },
        }
    }

    pub fn session(&self) -> &str { &self.sid }
}

/// What `Hub::read_start` decided.
pub enum ReadStart {
    /// Refused (or answered) without the platform: audited already.
    Done(Result<ReadAnswer, ErrorCode>),
    /// The checks passed: make the platform call, then `read_finish`.
    Fetch(ReadJob),
}

/// An action that passed the hub's and the engine's checks and waits for the platform's call (F5). Made by `Hub::act_start`; the
/// call is `HubActJob::fetch` (no lock) or `Hub::act_run_here` (under the caller's); `Hub::act_finish` records the answer.
pub struct HubActJob {
    sid: String,
    app: String,
    action: Action,
    what: String,
    job: ActJob,
    source: Option<Arc<dyn LiveSource>>,
    shadow: Vec<ShadowHit>,
    /// When the decision began, for the latency the telemetry records.
    started: Instant,
    /// A `type_secret` that is to be made without the lock: the value the engine loaded under it, or why it could not (the reason is in
    /// the job's detail). Taken by `fetch`, which hands it to the platform for the one call.
    secret: Option<Result<Secret, ErrorCode>>,
    /// The front lane is held by whoever makes the call (the daemon, which took it before the decision).
    holds_front: bool,
}

/// A `capability` that passed the hub's and the engine's checks and waits for the platform's call (F5). Made by `Hub::capability_start`; the
/// call is `HubCapJob::fetch` (no lock) or `Hub::capability_run_here` (under the caller's); `Hub::capability_finish` records the answer.
pub struct HubCapJob {
    sid: String,
    req: crate::Capability,
    job: crate::CapJob,
    source: Option<Arc<dyn LiveSource>>,
    started: Instant,
    browser_write: bool,
}

/// What `Hub::capability_start` decided.
#[allow(clippy::large_enum_variant)] // one short-lived value, moved once from the decision to the record
pub enum CapBegun {
    /// Refused (or answered) without the platform: audited already.
    Done(Result<crate::CapResult, ErrorCode>),
    /// The checks passed: make the platform call, then `Hub::capability_finish`.
    Run(HubCapJob),
}

impl HubCapJob {
    /// Whether `fetch` can be called without the hub lock: the backend says yes to this request.
    pub fn is_unlocked(&self) -> bool { self.source.is_some() }
    pub fn session(&self) -> &str { &self.sid }
    /// The request the engine checked and the platform is given: for an `open_resource` or a file chosen in a panel, the resolved one the
    /// person's policy judged, not the one the caller wrote. (`req` is kept only for the audit, the tab bookkeeping and the lane.)
    pub fn request(&self) -> &crate::Capability { self.job.request() }

    /// The platform call, made on the calling thread without touching the hub. Only for a job whose `is_unlocked` is true.
    pub fn fetch(&mut self) -> CapRan {
        let Some(src) = self.source.clone() else { return CapRan { result: Err(ErrorCode::Unavailable), detail: None, unlocked: false } };
        if self.job.is_pixel_read() { return self.job.read_pixels(false); } // the engine's pixel provider, handed over by the decision
        src.scope(&self.sid);
        let checked = self.job.request();
        let result = src.capability(checked);
        // R4.9: the reason a backend kept for a failure of this thread's call, asked on this thread
        let detail = match &result {
            Err(ErrorCode::Unavailable | ErrorCode::NotFound) => src.unavailable_detail(checked.app().unwrap_or("")),
            _ => None,
        };
        CapRan { result, detail, unlocked: true }
    }

    /// A call that did not come back (the thread panicked in the platform): the answer the record half is given.
    pub fn lost(&self) -> CapRan { CapRan { result: Err(ErrorCode::Unavailable), detail: None, unlocked: true } }
}

/// What `Hub::act_start` decided.
#[allow(clippy::large_enum_variant)] // one short-lived value, moved once from the decision to the record: a box would only add an allocation per action
pub enum ActBegun {
    /// Refused (or answered) without the platform: audited already.
    Done(Result<Outcome, ErrorCode>),
    /// The checks passed: make the platform call, then `Hub::act_finish`.
    Run(HubActJob),
}

impl HubActJob {
    /// Whether `fetch` can be called without the hub lock: the backend can make this call from any thread (plain, quit or secret, as the
    /// backend says) and the action does not use the front without the daemon holding the front lane for it.
    pub fn is_unlocked(&self) -> bool { self.source.is_some() }
    pub fn session(&self) -> &str { &self.sid }

    /// Whether the action uses what every app shares (see `ActJob::uses_front`, and the backend's own say, `LiveSource::uses_front`).
    pub fn uses_front(&self) -> bool {
        self.job.uses_front() || self.source.as_ref().is_some_and(|s| s.uses_front(&self.app, self.job.action()))
    }

    /// The daemon holds the front lane for this action (it took it before the decision, because it expected the action to use the front).
    pub fn hold_front(&mut self) { self.holds_front = true; }

    /// Whether the action may be made without the lock now: the backend can, and either it uses no shared front or the daemon holds
    /// the lane for it. The one case that is neither (the decision found a use of the front the daemon did not expect) is answered by
    /// `refuse_front`, not made.
    pub fn front_ok(&self) -> bool { !self.uses_front() || self.holds_front }

    /// An action the daemon cannot make without the lock because the front is not its to use: the answer the record step is given, with
    /// nothing sent. Only for a job with `is_unlocked` and not `front_ok`.
    pub fn refuse_front(&mut self) -> ActRan {
        self.job.set_detail(Some(format!("{} needs the front, which another action may be using, and was not expected to: nothing was sent. Try again", crate::shown(&self.app))));
        ActRan { result: Err(ErrorCode::Unavailable), ms: 0, unlocked: true, detail: None, bring: None }
    }

    /// The platform call, made on the calling thread without touching the hub. Only for a job whose `is_unlocked` is true. An app that
    /// is to come forward for this one action is brought forward first, then the action is sent, in the same call step as under the lock.
    pub fn fetch(&mut self) -> ActRan {
        let t0 = Instant::now();
        let Some(src) = self.source.clone() else {
            return ActRan { result: Err(ErrorCode::Unavailable), ms: t0.elapsed().as_millis() as u64, unlocked: false, detail: None, bring: None };
        };
        src.scope(&self.sid); // the backend's session scope is per thread for the calls made here
        let (app, action) = (self.app.as_str(), self.job.action());
        let bring = self.job.brings_forward().then(|| crate::engine::bring_forward_via(self.job.rule(), app, action, || src.act(app, &Action::Activate).map(|_| ()), || src.foreground(app, action)));
        let result = match (&bring, self.job.call()) {
            (Some((Err(e), _)), _) => Err(*e), // it did not come forward: nothing is sent
            (_, ActCall::Quit) => src.quit(app, self.job.host()),
            (_, ActCall::Secret) => match (self.secret.take(), action) {
                (Some(Ok(secret)), Action::TypeSecret { name }) => {
                    let n = secret.char_count();
                    let r = src.type_secret(app, &secret).map(|o| crate::secrets::seal_outcome(app, name, n, o, &secret));
                    drop(secret); // overwritten
                    r
                }
                (Some(Err(e)), _) => Err(e), // the value could not be loaded: the engine said why
                _ => Err(ErrorCode::Unavailable),
            },
            // what the engine decided to send (an undo is a write, a healed id is the new one), not what was asked
            (_, ActCall::Plain) => src.act(app, action),
        };
        // R4.9: a backend may keep why a call failed per thread: ask here, on the thread that made the call, and carry the answer
        let detail = match &result {
            Err(ErrorCode::Unavailable | ErrorCode::NotFound) => src.unavailable_detail(app),
            _ => None,
        };
        ActRan { result, ms: t0.elapsed().as_millis() as u64, unlocked: true, detail, bring }
    }

    /// A call that did not come back (the thread panicked in the platform): the answer the record half is given.
    pub fn lost(&self) -> ActRan { ActRan { result: Err(ErrorCode::Unavailable), ms: 0, unlocked: true, detail: None, bring: None } }
}

/// The reads an action's decision is going to make, to be made without the hub lock (`Hub::act_prefetch`).
pub struct PrefetchPlan {
    src: Arc<dyn LiveSource>,
    sid: String,
    app: String,
    views: Vec<bool>,
    windows: bool,
    /// The engine's pixel provider, for a pointer action aimed at text read from pixels.
    pixels: Option<crate::PixelSource>,
    /// For a plan: the id that, missing from the compact view, makes the plan read the whole tree too (so that read is made here too).
    look_for: Option<String>,
    /// Which windows of the app were leased, and by whom, when these reads were planned (`WindowLeases::generation`, `Prefetch::tag`).
    lease_gen: u64,
}

impl PrefetchPlan {
    /// Make the reads, on this thread, with no lock held. A hung app holds up this thread and nobody else.
    pub fn fetch(&self) -> Prefetch {
        self.src.scope(&self.sid);
        // the pixels first: a recogniser takes hundreds of milliseconds, and the tree reads are stamped when they end (`Prefetch::new`),
        // so reading the pixels after them would make the trees look older than they are and the pixels' own stamp is their own
        let pixels = self.pixels.as_ref().map(|p| p.read(&self.app));
        let mut trees: Vec<(bool, Result<Node, ErrorCode>)> = self.views.iter().map(|m| (*m, self.src.tree_view(&self.app, *m))).collect();
        let missing = |t: &Result<Node, ErrorCode>, id: &str| t.as_ref().is_ok_and(|n| n.find_by_id(id).is_none());
        if let Some(id) = &self.look_for {
            if !self.views.contains(&true) && trees.iter().any(|(m, t)| !*m && missing(t, id)) { trees.push((true, self.src.tree_view(&self.app, true))); }
        }
        let windows = self.windows.then(|| self.src.capability(&crate::Capability::Windows { app: self.app.clone() }));
        Prefetch::new(&self.app, trees, windows).with_pixels(pixels).with_tag(self.lease_gen)
    }
}

/// The turns an action waits for before the hub lock: its app's lane and, when it uses the front, the front lane (always in that
/// order, so two actions never wait for each other's lanes).
pub struct ActLane {
    lanes: Arc<Lanes>,
    /// The app's lane; none for a request that is about no app (opening an address).
    key: Option<String>,
    front: bool,
}

/// The turns an action holds while its platform call is made.
pub struct ActTurn {
    _app: Option<crate::LaneGuard>,
    front: Option<crate::LaneGuard>,
}

impl ActTurn {
    /// Whether the front lane is held too.
    pub fn holds_front(&self) -> bool { self.front.is_some() }
}

impl ActLane {
    /// Wait, without the hub lock, for the app's turn and then the front's, each in arrival order.
    pub fn acquire(&self) -> ActTurn {
        let app = self.key.as_deref().map(|k| self.lanes.acquire(k));
        let front = self.front.then(|| self.lanes.acquire(crate::FRONT_LANE));
        ActTurn { _app: app, front }
    }
}

/// How many processes a session is protected by at most (see `Hub::note_session_peer`).
const MAX_HOST_PIDS: usize = 8;

/// r4.2 approvals: a person's free-text reason for an audit record, as ` reason="..."`: made one line and cut
/// (`sanitize_untrusted`), then always quoted and escaped, so it is one value and cannot add a field (`result=approved`,
/// `peer_pid=1`, `for session s-9`) to the record. `None` when there is no reason or nothing is left of it.
pub fn reason_field(reason: Option<&str>) -> Option<String> {
    let clean = crate::approvals::sanitize_untrusted(reason?, 200);
    (!clean.is_empty()).then(|| format!(" reason={}", crate::quote(&clean)))
}

/// A session name for an audit record: as it is when it is a plain token, else quoted and escaped, so a name a client
/// chose (`x peer_pid=1`, one with a line break) is one value and cannot add a field to the record.
fn audit_name(name: &str) -> String {
    let plain = !name.is_empty() && name.len() <= 128 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/' | '@' | '+'));
    if plain { name.to_string() } else { crate::quote(name) }
}

pub(crate) fn describe(action: &Action) -> String {
    match action {
        Action::Click(ElementId(id)) => format!("click {id}"),
        // never log the text itself, only its size
        Action::AppendText(ElementId(id), t) => format!("append_text {id} ({} chars)", t.chars().count()),
        Action::SetValue(ElementId(id), t) => format!("set_value {id} ({} chars)", t.chars().count()),
        Action::Perform(ElementId(id), v) => format!("perform {} {id}", v.label()),
        Action::Launch { activate } => format!("launch (activate: {activate})"),
        Action::Activate => "activate".into(),
        Action::Quit => "quit".into(), // zoom and quit_app
        // the titles are interface text, but a recent-files item can carry a file name: cut each short
        Action::Menu { path } => format!("menu {}", crate::menu::join(&path.iter().map(|t| crate::snippet(t, 60)).collect::<Vec<_>>())),
        Action::Undo => "undo".into(),
        Action::TypeText(t) => format!("type_text ({} chars)", t.chars().count()),
        // ---- r4.5 secrets: the name only, never a value (the action does not carry one)
        Action::TypeSecret { name } => format!("type_secret {name}"),
        // ---- end r4.5 secrets ----
        // a single character may be part of something typed one key at a time, so it is not written out; nor is
        // anything that is not a key name or a chord at all (a caller that sent a password as a "key" over the
        // wire, where nothing has checked it yet)
        Action::Key(k) => if k.chars().count() > 1 && crate::parse_chord(k).is_some() { format!("key {k}") } else if k.chars().count() == 1 { "key (1 char)".into() } else { format!("key ({} chars)", k.chars().count()) },
        Action::Pointer(p) => p.describe(),
        Action::Window { id, op, .. } => format!("window {} {}", crate::token(id), op.describe()), // wave3/windows
    }
}

fn code_of<T>(r: &Result<T, ErrorCode>) -> &'static str {
    match r { Ok(_) => "ok", Err(e) => e.as_str() }
}

impl<P: Platform> Hub<P> {
    pub fn new(engine: Engine<P>, clock: Box<dyn Clock>, audit: Box<dyn AuditSink>) -> Self {
        let boot_ms = clock.now_ms();
        let live = engine.platform.live_source();
        Self { engine, clock, audit, boot_ms, next: 1, sessions: HashMap::new(), leases: HashMap::new(), window_leases: Default::default(), browser_tabs: HashMap::new(), approvers: HashMap::new(), approver_scope: HashMap::new(), next_approver: 1, decider: None, recorder: None, open_batches: HashMap::new(), live, lanes: Lanes::new(), telemetry: crate::observability::Telemetry::new(), lock_holds: Default::default(), watches: vec![] }
    }

    fn entry(&self, session: &str, event: &str, app: Option<&str>, detail: Option<String>, result: &str) -> NewEntry {
        NewEntry {
            ts_ms: self.clock.now_ms(),
            session: session.to_string(),
            event: event.to_string(),
            app: app.map(String::from),
            detail,
            result: result.to_string(),
        }
        .clamped()
    }

    /// Log after the fact. The thing already happened, so a failure here is
    /// counted rather than returned.
    fn log(&mut self, session: &str, event: &str, app: Option<&str>, detail: Option<String>, result: &str) {
        let e = self.entry(session, event, app, detail, result);
        if self.audit.append(e).is_err() {
            self.engine.metrics.audit_failures += 1;
        }
    }

    fn session(&self, sid: &str) -> Result<&SessionState, ErrorCode> {
        self.sessions.get(sid).ok_or(ErrorCode::NoSession)
    }

    fn check_session_policy(&mut self, sid: &str, app: &str) -> Result<(), ErrorCode> {
        let policy = self.session(sid)?.policy.clone();
        if self.engine.permits(&policy, app) {
            Ok(())
        } else {
            self.engine.metrics.policy_blocks += 1;
            Err(ErrorCode::PolicyBlocked)
        }
    }

    /// A window lease reads the app's windows (and answers one's title): it is judged as a read is, by the session's own policy, the
    /// daemon's policy and the read capability under both (`check_read`), before any window is listed. The refusal is the one the read
    /// tools give, and says nothing of the app's windows or whether it runs.
    pub(super) fn check_lease_read(&mut self, sid: &str, app: &str) -> Result<(), ErrorCode> {
        self.check_session_policy(sid, app)?;
        let policy = self.session(sid)?.policy.clone();
        self.engine.set_actor(sid);
        self.engine.set_actor_policy(Some(policy));
        let r = self.engine.check_read(app);
        self.engine.set_actor_policy(None);
        r
    }

    /// Whether `sid` may see the leases on `app` (`lease.list` from a session): what `check_lease_read` would let through, with
    /// nothing counted or said.
    pub(super) fn may_see_leases(&mut self, sid: &str, app: &str) -> bool {
        let Ok(s) = self.session(sid) else { return false };
        let policy = s.policy.clone();
        if !self.engine.permits(&policy, app) { return false; }
        self.engine.set_actor_policy(Some(policy));
        let yes = self.engine.may_read(app);
        self.engine.set_actor_policy(None);
        yes
    }

    fn drop_if_expired(&mut self, app: &str) {
        let now = self.clock.now_ms();
        if self.leases.get(lease_key(app)).is_some_and(|l| l.expires_ms <= now) {
            if let Some(l) = self.leases.remove(lease_key(app)) { if l.owner != PERSON { self.engine.platform.lease_ended(lease_key(app), &l.owner); } } // wave2/browser
        }
        self.expire_window_leases(app); // R7.6
    }

    /// wave2/browser: tell the backend which session the next call is for, after noticing leases that lapsed
    /// meanwhile (nothing else looks at a lease that nobody asks about).
    fn scope(&mut self, sid: &str) {
        let apps: Vec<String> = self.leases.keys().cloned().chain(self.window_lease_apps()).collect();
        for app in apps { self.drop_if_expired(&app); }
        self.engine.platform.set_session(Some(sid));
    }

    /// Open a session. Fails closed: if the audit log cannot record it, no session exists.
    pub fn open_session(&mut self, name: &str, policy: Policy) -> Result<String, ErrorCode> {
        self.open_session_with(name, policy, None, None)
    }

    /// `open_session`, with the client's process as the kernel reports it (`peer`) and as the client says (`claimed`).
    /// Both are written in the audit record. Numbers that are not process ids are dropped. A claimed pid that differs
    /// from the kernel's adds to the protected processes and never replaces the kernel's.
    pub fn open_session_with(&mut self, name: &str, policy: Policy, peer: Option<u32>, claimed: Option<u32>) -> Result<String, ErrorCode> {
        if self.sessions.len() >= MAX_SESSIONS {
            return Err(ErrorCode::Unavailable);
        }
        let sid = format!("{:x}-{}", self.boot_ms, self.next);
        let valid = |p: &u32| *p > 0 && *p <= i32::MAX as u32;
        let (peer, claimed) = (peer.filter(valid), claimed.filter(valid));
        let mut detail = format!("name={}", audit_name(name));
        if let Some(p) = peer { detail.push_str(&format!(" peer_pid={p}")); }
        match (peer, claimed) {
            (Some(p), Some(c)) if p == c => detail.push_str(&format!(" claimed_pid={c}")),
            (Some(_), Some(c)) => detail.push_str(&format!(" claimed_pid={c} (differs from the kernel's: both are protected)")),
            (None, Some(c)) => detail.push_str(&format!(" claimed_pid={c} (not confirmed by the kernel)")),
            _ => {}
        }
        let host_pids: Vec<u32> = peer.into_iter().chain(claimed.filter(|c| Some(*c) != peer)).collect();
        let e = self.entry(&sid, "session.open", None, Some(detail), "ok");
        self.audit.append(e)?;
        self.next += 1;
        self.sessions.insert(sid.clone(), SessionState { name: name.to_string(), policy, host_pids, host_saturated: false });
        Ok(sid)
    }

    /// The risky-action mode that applies to `sid`'s next action now (taint escalation included): method `risky_mode`,
    /// which `run_steps` asks before a step a recipe marked `risky`.
    pub fn risky_mode(&mut self, sid: &str) -> Result<crate::RiskyMode, ErrorCode> {
        self.session(sid)?;
        self.engine.set_actor(sid);
        Ok(self.engine.effective_risky())
    }

    /// The kernel names this process as the one on the other end of the session's socket now. `LOCAL_PEERPID` is the
    /// last process to operate on the socket and the socket can be handed on, so it is read for every request, and a
    /// process not seen before is added to the ones this session is protected by (never one removed: a peer that is gone
    /// or the old one back changes nothing). At most `MAX_HOST_PIDS` are kept, and none is ever evicted to make room: a
    /// process that would be the ninth is not added, the session is marked saturated and refuses `quit_app` from then on
    /// (written to the audit log once), because a list that dropped a pid could let the host's own app be quit.
    pub fn note_session_peer(&mut self, sid: &str, pid: Option<u32>) {
        let Some(p) = pid.filter(|p| *p > 0 && *p <= i32::MAX as u32) else { return };
        let Some(s) = self.sessions.get_mut(sid) else { return };
        if s.host_pids.contains(&p) { return; }
        if s.host_pids.len() >= MAX_HOST_PIDS {
            if !s.host_saturated {
                s.host_saturated = true;
                self.log(sid, "session.peer", None, Some(format!("host_chain_saturated: more than {MAX_HOST_PIDS} processes have operated on this socket (peer_pid={p} was not added); quit_app is refused for this session from now on")), "ok");
            }
            return;
        }
        s.host_pids.push(p);
        self.log(sid, "session.peer", None, Some(format!("peer_pid={p} (the kernel now names another process on this socket; both are protected)")), "ok");
    }

    #[cfg(test)]
    pub(crate) fn session_host_pids(&self, sid: &str) -> Vec<u32> { self.sessions.get(sid).map(|s| s.host_pids.clone()).unwrap_or_default() }

    #[cfg(test)]
    pub(crate) fn remembers_undo(&self, sid: &str, app: &str) -> bool { self.engine.remembers_undo(sid, app) }

    #[cfg(test)]
    pub(crate) fn engine_mut(&mut self) -> &mut Engine<P> { &mut self.engine }

    #[cfg(test)]
    pub(crate) fn session_host_saturated(&self, sid: &str) -> bool { self.sessions.get(sid).is_some_and(|s| s.host_saturated) }

    /// Idempotent. Releases every lease the session holds.
    pub fn close_session(&mut self, sid: &str) {
        let Some(s) = self.sessions.remove(sid) else { return };
        self.open_batches.remove(sid);
        self.leases.retain(|_, l| l.owner != sid);
        self.drop_window_leases_of(sid); // R7.6
        self.release_browser_tabs(sid); // wave2/browser
        self.engine.forget_actor(sid);
        self.log(sid, "session.close", None, Some(format!("name={}", audit_name(&s.name))), "ok");
        if let Some(r) = self.recorder.as_mut() { r.closed(sid); }
    }

    /// wave2/browser: the session is over, so the tabs it opened are closed and the ones it took over are let
    /// go. The browser is not waited for (the hub lock is held), and the answer is logged, not returned.
    fn release_browser_tabs(&mut self, sid: &str) {
        self.engine.platform.set_session(Some(sid));
        for (app, tab) in self.browser_tabs.remove(sid).unwrap_or_default() {
            let req = crate::Capability::Browser { app: app.clone(), op: crate::BrowserOp::ReleaseTab { tab } };
            let r = self.engine.platform.capability(&req);
            self.log(sid, "browser.release_tab", Some(&app), Some(format!("tab {tab}")), code_of(&r));
        }
    }

    /// Take (or renew) the lease on `app`. Returns the lease length actually granted, in ms.
    pub fn lease(&mut self, sid: &str, app: &str, ttl_ms: Option<u64>) -> Result<u64, ErrorCode> {
        let r = self.lease_inner(sid, app, ttl_ms);
        self.log(sid, "lease.acquire", Some(app), None, code_of(&r));
        r
    }

    fn lease_inner(&mut self, sid: &str, app: &str, ttl_ms: Option<u64>) -> Result<u64, ErrorCode> {
        self.engine.clear_detail();
        self.check_session_policy(sid, app)?;
        // the daemon's policy too, as every tool that touches the app: a lease on an app the policy denies is refused like a read of it
        self.engine.check(app)?;
        let ttl = ttl_ms.unwrap_or(DEFAULT_LEASE_MS).clamp(MIN_LEASE_MS, MAX_LEASE_MS);
        self.drop_if_expired(app);
        if let Some(l) = self.leases.get(lease_key(app)) {
            if l.owner != sid {
                let (d, owner) = (format!("{} holds the lease on {}", self.holder_of(&l.owner), crate::shown(app)), l.owner.clone());
                self.refuse_held_by(d, &owner); // R7.6: marks a take-back of the person's
                return Err(ErrorCode::Locked);
            }
        }
        self.window_conflict_for_app(sid, app)?; // R7.6: another session's window is a lease on part of the app
        self.fold_window_leases(sid, app); // the whole app covers what this session held of its windows
        let expires_ms = self.clock.now_ms() + ttl;
        self.leases.insert(lease_key(app).to_string(), Lease { owner: sid.to_string(), expires_ms, ttl_ms: ttl });
        Ok(ttl)
    }

    pub fn release(&mut self, sid: &str, app: &str) -> Result<(), ErrorCode> {
        let r = self.release_inner(sid, app);
        self.log(sid, "lease.release", Some(app), None, code_of(&r));
        r
    }

    fn release_inner(&mut self, sid: &str, app: &str) -> Result<(), ErrorCode> {
        self.session(sid)?;
        self.drop_if_expired(app);
        match self.leases.get(lease_key(app)) {
            Some(l) if l.owner == sid => { self.leases.remove(lease_key(app)); self.engine.platform.lease_ended(lease_key(app), sid); Ok(()) } // wave2/browser
            _ => Err(ErrorCode::NoLease),
        }
    }

    // ---- shadow policy (wave 2) ----
    /// Write what stricter shadow rules would have refused in the call that just ran as `shadow` events:
    /// `rule: what`, result `would_block`. Nothing was refused. Counted, not returned, if the write fails.
    fn log_shadow(&mut self, sid: &str) {
        let hits = self.engine.take_shadow_hits();
        self.log_shadow_hits(sid, hits);
    }

    fn log_shadow_hits(&mut self, sid: &str, hits: Vec<ShadowHit>) {
        for h in hits {
            let app = (!h.app.is_empty()).then(|| h.app.clone());
            self.log(sid, "shadow", app.as_deref(), Some(h.detail()), "would_block");
        }
    }
    // ---- end shadow policy ----

    /// Add a line to the audit log on behalf of an extension (plugins). Counted, not returned,
    /// if the write fails: whatever is being recorded has already happened.
    pub fn record(&mut self, sid: &str, event: &str, app: Option<&str>, detail: Option<String>, result: &str) {
        self.log(sid, event, app, detail, result);
    }

    /// The underlying platform (read-only), e.g. to reach a `FakePlatform`'s bus in tests.
    pub fn platform(&self) -> &P { &self.engine.platform }

    /// Who holds the lease on `app` right now, if anyone (for status and tests).
    pub fn lease_holder(&mut self, app: &str) -> Option<String> {
        self.drop_if_expired(app);
        self.leases.get(lease_key(app)).map(|l| l.owner.clone())
    }

    pub fn tree(&mut self, sid: &str, app: &str) -> Result<Node, ErrorCode> { self.tree_view(sid, app, true) }

    /// Start (or stop, with `None`) copying every read and action to a recording.
    pub fn set_recorder(&mut self, r: Option<Box<dyn StepSink>>) {
        self.engine.keep_reads(r.is_some());
        self.recorder = r;
    }

    pub fn tree_view(&mut self, sid: &str, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        match self.read_here(sid, app, menus, ReadMode::View)? {
            ReadAnswer::View(n) | ReadAnswer::Versioned(TreeRead::Full { tree: n, .. }) => Ok(n),
            ReadAnswer::Versioned(_) => Err(ErrorCode::Unsupported), // a bare read is never numbered
        }
    }

    /// `tree_view`, numbered, with only what changed since an earlier read by this session when asked.
    pub fn tree_read(&mut self, sid: &str, app: &str, menus: bool, since: Option<Base>) -> Result<TreeRead, ErrorCode> {
        match self.read_here(sid, app, menus, ReadMode::Versioned(since))? {
            ReadAnswer::Versioned(r) => Ok(r),
            ReadAnswer::View(tree) => Ok(TreeRead::Full { version: None, tree }), // a numbered read is never bare
        }
    }

    /// A whole read with the platform call made here, under whatever lock the caller holds: what `tree_view` and
    /// `tree_read` are, and what a caller does for a backend that gave no `LiveSource`.
    pub fn read_here(&mut self, sid: &str, app: &str, menus: bool, mode: ReadMode) -> Result<ReadAnswer, ErrorCode> {
        match self.read_start(sid, app, menus, mode) {
            ReadStart::Done(r) => r,
            ReadStart::Fetch(job) => self.read_run_here(job),
        }
    }

    /// The platform call of a started read, made here under the caller's lock (what a read always was), then finished.
    pub fn read_run_here(&mut self, job: ReadJob) -> Result<ReadAnswer, ErrorCode> {
        let t0 = Instant::now();
        let result = self.engine.platform.tree_view(&job.app, job.menus);
        let f = Fetched { result, took: t0.elapsed(), unlocked: false, pixels: None };
        self.read_finish(job, f)
    }

    /// The first half of a read (R5.5): the session, policy and budget checks, audited like any refusal, and nothing
    /// asked of the platform yet. A caller that can wait for the platform without holding the hub (the daemon, for a
    /// backend with a `LiveSource`) calls `ReadJob::fetch` after dropping its lock, then takes it again for `read_finish`.
    pub fn read_start(&mut self, sid: &str, app: &str, menus: bool, mode: ReadMode) -> ReadStart {
        if matches!(mode, ReadMode::View) { self.engine.clear_detail(); }
        self.engine.set_actor(sid);
        self.scope(sid); // wave2/browser
        match self.check_session_policy(sid, app).and_then(|()| self.engine.read_begin(app, menus)) {
            Ok(ticket) => ReadStart::Fetch(ReadJob { sid: sid.to_string(), app: app.to_string(), menus, mode, ticket, source: self.live.clone().filter(|s| s.serves(app)) }),
            Err(e) => {
                let r = Err(e);
                self.telemetry.record("read_tree", code_of(&r), 0.0, false);
                self.log(sid, "tree", Some(app), None, code_of(&r));
                self.log_shadow(sid);
                ReadStart::Done(self.record_read(sid, app, &ReadMode::View, r))
            }
        }
    }

    /// The second half: the platform's answer becomes the hub's. The calling session may have closed, and other calls
    /// have run in between, so what a read leaves behind (which session, which backend scope) is set again first.
    pub fn read_finish(&mut self, job: ReadJob, fetched: Fetched) -> Result<ReadAnswer, ErrorCode> {
        let ReadJob { sid, app, menus, mode, mut ticket, .. } = job;
        let Fetched { result, took, unlocked, pixels } = fetched;
        ticket.set_pixel_read(pixels);
        let alive = self.session(&sid).is_ok();
        let result = if alive { result } else { Err(ErrorCode::NoSession) }; // the session closed meanwhile: nothing is kept for it
        self.engine.set_actor(&sid);
        self.scope(&sid);
        if unlocked && alive { self.engine.metrics.unlocked_reads += 1; }
        let r = self.engine.read_finish(ticket, result, took).and_then(|node| match &mode {
            ReadMode::View => Ok(ReadAnswer::View(node)),
            ReadMode::Versioned(since) => self.engine.number_read(&app, menus, node, *since).map(ReadAnswer::Versioned),
        });
        self.telemetry.record("read_tree", code_of(&r), took.as_secs_f64() * 1000.0, false);
        self.log(&sid, "tree", Some(&app), None, code_of(&r));
        self.log_shadow(&sid);
        self.record_read(&sid, &app, &mode, r)
    }

    /// Copy a finished read to the live recording, when there is one.
    fn record_read(&mut self, sid: &str, app: &str, mode: &ReadMode, r: Result<ReadAnswer, ErrorCode>) -> Result<ReadAnswer, ErrorCode> {
        let who = self.sessions.get(sid).map(|s| (s.name.clone(), self.clock.now_ms()));
        match mode {
            ReadMode::View => {
                if let (Some(rec), Some((name, now_ms))) = (self.recorder.as_mut(), who) {
                    let res = match &r { Ok(ReadAnswer::View(n)) | Ok(ReadAnswer::Versioned(TreeRead::Full { tree: n, .. })) => Ok(n), Ok(_) => return r, Err(e) => Err(*e) };
                    rec.tree(&StepWho { sid, name: &name, now_ms }, app, res);
                }
            }
            ReadMode::Versioned(_) => {
                if self.recorder.is_some() {
                    // a delta does not hold the whole tree, and replay finds ids in the whole tree: the engine kept it
                    let full = self.engine.take_last_read();
                    if let (Some(rec), Some((name, now_ms))) = (self.recorder.as_mut(), who) {
                        // an ok read always left its tree; if it somehow did not, there is nothing true to write down
                        let res = match (&r, full.as_ref()) { (Ok(_), Some(t)) => Some(Ok(t)), (Ok(_), None) => None, (Err(e), _) => Some(Err(*e)) };
                        if let Some(res) = res { rec.tree(&StepWho { sid, name: &name, now_ms }, app, res); }
                    }
                }
            }
        }
        r
    }

    /// Every platform call under the whole hub lock again, as before R5.5 and F5: the backend's live handle is dropped, so nothing is made
    /// without the lock (and no turn is queued for one). An escape hatch for a backend or an app that misbehaves when called from
    /// several threads; the daemon turns it on with `DESKHAND_HUB_LOCK=whole`.
    pub fn with_whole_lock(mut self) -> Self { self.live = None; self }

    /// The backend's handle for calls that need no hub lock, if it has one.
    pub fn live_source(&self) -> Option<Arc<dyn LiveSource>> { self.live.clone() }

    /// Before an action is taken to the engine (R5.5): the handle to probe `app` with, outside the hub lock, when a probe
    /// makes sense: the backend has one, the session exists and may use the app, holds its lease, and the action goes through the app's accessibility elements. Nothing here counts, audits or reads the app, so a refusal that follows still comes from the real checks.
    pub fn act_probe(&mut self, sid: &str, app: &str, action: &Action) -> Option<Arc<dyn LiveSource>> {
        let src = self.live.clone().filter(|s| s.serves(app))?;
        // only what goes through the app's own accessibility elements: a key, a typed text or a pointer action can work on an app that answers nothing
        if !matches!(action, Action::Click(_) | Action::AppendText(..) | Action::SetValue(..) | Action::Perform(..) | Action::Menu { .. } | Action::Undo) { return None; }
        let session_policy = self.sessions.get(sid)?.policy.clone();
        let daemon_policy = self.engine.policy.clone();
        if !self.engine.permits(&session_policy, app) || !self.engine.permits(&daemon_policy, app) { return None; }
        self.drop_if_expired(app);
        if !self.holds_any(sid, app) { return None; } // R7.6: a window's holder is probed too
        Some(src)
    }

    /// The app did not answer the probe: refuse the action as `unavailable`, with a line in the audit log, without sending anything.
    pub fn refuse_unresponsive(&mut self, sid: &str, app: &str, action: &Action) -> ErrorCode {
        let what = describe(action);
        self.engine.metrics.hung_app_refusals += 1;
        self.telemetry.record(crate::action_tool_name(action), ErrorCode::Unavailable.as_str(), 0.0, true);
        self.engine.set_detail(format!("{app} did not answer within the backend's time limit; nothing was sent. It may be hung: try again later"));
        self.log(sid, "act", Some(app), Some(format!("{what} (app did not answer a probe)")), ErrorCode::Unavailable.as_str());
        ErrorCode::Unavailable
    }

    /// Before an action is decided (F5, the decision's own reads): what the decision is going to read of the app, to read first without the
    /// hub lock. `None` when nothing is to be read, the backend makes no call without the lock for this app, or the session may not
    /// use the app or holds no lease on it (the same gate as the probe: an app this session may not touch is never asked anything). The
    /// reads are only a head start: a decision that finds one stale or missing reads the platform itself, as it always did.
    pub fn act_prefetch(&mut self, sid: &str, app: &str, action: &Action) -> Option<PrefetchPlan> {
        let src = self.live.clone().filter(|s| s.serves(app) && s.can_act(app))?;
        let session_policy = self.sessions.get(sid)?.policy.clone();
        let daemon_policy = self.engine.policy.clone();
        if !self.engine.permits(&session_policy, app) || !self.engine.permits(&daemon_policy, app) { return None; }
        self.drop_if_expired(app);
        if !self.holds_any(sid, app) { return None; }
        self.engine.set_actor(sid);
        // nothing is read for a decision that is going to refuse first (stopped, tainted, out of budget): a read of an app has side effects
        // of its own on some platforms (macOS turns accessibility on in Chromium and Electron)
        if self.engine.refuses_before_reading(app) { return None; }
        let reads = self.engine.decide_reads(app, action);
        // a window of the app is leased: the lease check (`authorize`) lists the app's windows, so that list is made here too
        let windows = (reads.windows || self.window_leases.any(lease_key(app))) && src.can_capability(&crate::Capability::Windows { app: app.to_string() });
        let pixels = if reads.pixels { self.engine.pixels_for(app) } else { None };
        if reads.views.is_empty() && !windows && pixels.is_none() { return None; }
        Some(PrefetchPlan { src, sid: sid.to_string(), app: app.to_string(), views: reads.views, windows, pixels, look_for: None, lease_gen: self.window_leases.generation(lease_key(app)) })
    }

    /// An action, whole: `act_start`, the platform call made here under the caller's lock, `act_finish`. What an in-process
    /// caller and a backend without a `LiveSource` get; the daemon cuts the same three steps apart (see `handle_line_shared`).
    ///
    /// On a hub shared between threads whose backend can act without the lock, use `act_shared`: this one runs its platform call
    /// under the caller's lock, so it refuses (`unavailable`, audited, nothing sent) rather than run in an app that another thread's
    /// action is in without the lock.
    pub fn act(&mut self, sid: &str, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        if self.session(sid).is_ok() && self.lane_busy(app, action) {
            self.engine.set_detail(format!("another action on {app} is still in the platform; nothing was sent. Try again in a moment"));
            self.log(sid, "act", Some(app), Some(format!("{} (another action on this app is still running)", describe(action))), ErrorCode::Unavailable.as_str());
            self.telemetry.record(crate::action_tool_name(action), ErrorCode::Unavailable.as_str(), 0.0, true); // r7.8: a refused action is one too
            return Err(ErrorCode::Unavailable);
        }
        match self.act_start(sid, app, action) {
            ActBegun::Done(r) => r,
            ActBegun::Run(job) => {
                let ran = self.act_run_here(&job);
                self.act_finish(job, ran)
            }
        }
    }

    /// The lane an action on `app` waits in (F5), when the backend can make its platform calls without this lock: the daemon takes
    /// the turn, without the hub lock, before `act_start`, so two actions on one app never interleave while an action on another
    /// app goes by. `None` for a backend that cannot (every action is then made under the lock, which is a lane of its own).
    /// An action that uses what every app shares (the front, the keyboard focus) also waits for the front lane (`FRONT_LANE`).
    fn lane_busy(&self, app: &str, action: &Action) -> bool {
        let Some(src) = self.live.as_ref().filter(|s| s.serves(app)) else { return false };
        (src.can_act(app) && self.lanes.depth(&self.engine.lane_key(app)) > 0) || (self.expects_front(src.as_ref(), app, action) && self.lanes.depth(crate::FRONT_LANE) > 0)
    }

    fn expects_front(&self, src: &dyn LiveSource, app: &str, action: &Action) -> bool {
        action.wants_front() || matches!(action, Action::Quit) || src.uses_front(app, action)
    }

    /// The lane `app`'s unlocked calls are made in, when the backend makes any (`None`: every call about it is made under the hub lock,
    /// which is a lane of its own). What the person's `lease.take_back` waits on, without the hub lock, so that a call decided under the
    /// lease they take back has returned before the lease is taken.
    pub fn lane_of_app(&self, app: &str) -> Option<(Arc<Lanes>, String)> {
        self.live.as_ref().filter(|s| s.serves(app) && s.can_act(app))?;
        Some((Arc::clone(&self.lanes), self.engine.lane_key(app)))
    }

    /// The lanes an `act` or a `capability` about `app` waits in before the hub lock (see `lane_busy`): the app's own, which every one
    /// takes, and the front's for an action that uses what every app shares. `None` when the call is not made without the lock.
    pub fn act_lane(&mut self, sid: &str, app: &str) -> Option<(Arc<Lanes>, String)> {
        self.sessions.get(sid)?;
        self.live.clone().filter(|s| s.serves(app) && s.can_act(app))?;
        Some((Arc::clone(&self.lanes), self.engine.lane_key(app)))
    }

    /// `act_lane` for an action, with whether it also needs the front lane. `None` when the backend makes no call of this action
    /// without the lock (a quit or a secret on a backend that cannot, for example): the plain path, under the whole lock.
    pub fn act_lane_for(&mut self, sid: &str, app: &str, action: &Action) -> Option<ActLane> {
        self.sessions.get(sid)?;
        let src = self.live.clone().filter(|s| s.serves(app))?;
        let can = match action { Action::Quit => src.can_quit(app), Action::TypeSecret { .. } => src.can_type_secret(app), _ => src.can_act(app) };
        if !can { return None; }
        let front = self.expects_front(src.as_ref(), app, action);
        Some(ActLane { lanes: Arc::clone(&self.lanes), key: Some(self.engine.lane_key(app)), front })
    }

    /// A `run_steps` batch of `planned` steps begins for this session (R3.4): one line in the audit log, and the recording (if
    /// any) starts one segment. The steps are audited one by one as they run. A batch still open from before is ended first,
    /// as cut short, so its segment is never lost.
    pub fn batch_begin(&mut self, sid: &str, planned: usize, rollback: bool) -> Result<(), ErrorCode> {
        self.session(sid)?;
        if let Some(old) = self.open_batches.remove(sid) {
            self.batch_finish(sid, &crate::BatchSummary { planned: old, cut_short: true, ..Default::default() });
        }
        let detail = format!("steps={planned} rollback={rollback}");
        let e = self.entry(sid, "batch.begin", None, Some(detail), "ok");
        self.audit.append(e)?; // fails closed, like the intent line of an action: nothing runs that the log could not record
        self.open_batches.insert(sid.to_string(), planned);
        if let (Some(rec), Some((name, now_ms))) = (self.recorder.as_mut(), self.sessions.get(sid).map(|s| (s.name.clone(), self.clock.now_ms()))) {
            rec.batch_begin(&StepWho { sid, name: &name, now_ms }, planned, rollback);
        }
        Ok(())
    }

    /// The batch ended: its line in the audit log (counts and step numbers, no text) and its segment in the recording.
    pub fn batch_end(&mut self, sid: &str, summary: &crate::BatchSummary) -> Result<(), ErrorCode> {
        self.session(sid)?;
        if self.open_batches.remove(sid).is_none() { return Err(ErrorCode::InvalidInput); } // an end with no begin
        // `cut_short` is the daemon's word, never the client's
        self.batch_finish(sid, &crate::BatchSummary { cut_short: false, ..summary.clone() });
        Ok(())
    }

    fn batch_finish(&mut self, sid: &str, summary: &crate::BatchSummary) {
        self.log(sid, "batch.end", None, Some(summary.detail()), "ok");
        if let (Some(rec), Some((name, now_ms))) = (self.recorder.as_mut(), self.sessions.get(sid).map(|s| (s.name.clone(), self.clock.now_ms()))) {
            rec.batch_end(&StepWho { sid, name: &name, now_ms }, summary);
        }
    }

    /// The first half of an action (the decision), audited and gated as `act` always was: the session, the policy, the lease, the
    /// intent line, and then every check of the engine, up to (not including) the platform call. `Run` holds the rest.
    pub fn act_start(&mut self, sid: &str, app: &str, action: &Action) -> ActBegun { self.act_start_with(sid, app, action, None) }

    /// `act_start`, given the reads the decision is going to make, taken without the hub lock just before (`act_prefetch`): the decision
    /// uses them instead of reading while it holds the lock, for as long as they are fresh, and asks the platform for anything else.
    pub fn act_start_with(&mut self, sid: &str, app: &str, action: &Action, prefetched: Option<Prefetch>) -> ActBegun {
        self.act_start_in(sid, app, action, prefetched, true)
    }

    /// `act_start_with`, told whether the caller holds the app's turn (`queued`). A caller that holds none (the lane was skipped because the
    /// backend did not serve the app when the lane was asked for) gets a job whose call is made under the hub lock, where no other call
    /// can be in the app: an unlocked call is only ever made inside a turn.
    pub fn act_start_in(&mut self, sid: &str, app: &str, action: &Action, prefetched: Option<Prefetch>, queued: bool) -> ActBegun {
        let t0 = Instant::now();
        if let Some(p) = prefetched { self.engine.install_prefetch(p); }
        let begun = self.act_decide(sid, app, action, t0, queued);
        self.engine.clear_prefetch();
        match begun {
            ActBegun::Done(r) => { self.record_act(sid, app, action, &r, t0); ActBegun::Done(r) }
            run => run,
        }
    }

    /// The platform call of a started action, made here under the caller's lock.
    pub fn act_run_here(&mut self, job: &HubActJob) -> ActRan { self.engine.act_run_here(&job.job) }

    /// What every finished action leaves, once, whichever way it ended (refused at the decision, made under the lock, or made
    /// without it): its line in the telemetry (r7.8: tool name, outcome kind, latency; never text or app names) and a copy to the
    /// live recording, when there is one. `t0` is when the decision began; a made action reports the time the platform took.
    fn record_act(&mut self, sid: &str, app: &str, action: &Action, r: &Result<Outcome, ErrorCode>, t0: Instant) {
        let ms = match r {
            Ok(o) => o.elapsed_ms as f64,
            Err(_) => t0.elapsed().as_secs_f64() * 1000.0,
        };
        self.telemetry.record(crate::action_tool_name(action), crate::outcome_kind(r), ms, true);
        if let (Some(rec), Some((name, now_ms))) = (self.recorder.as_mut(), self.sessions.get(sid).map(|s| (s.name.clone(), self.clock.now_ms()))) {
            rec.act(&StepWho { sid, name: &name, now_ms }, app, action, r.as_ref().map_err(|e| *e));
        }
        if self.recorder.is_some() { let _ = self.engine.take_last_read(); } // an act's own reads are not recorded: do not hold the tree
    }

    fn act_decide(&mut self, sid: &str, app: &str, action: &Action, started: Instant, queued: bool) -> ActBegun {
        macro_rules! done { ($e:expr) => { return ActBegun::Done(Err($e)) }; }
        if let Err(e) = self.session(sid) { done!(e); }
        self.engine.clear_detail();
        let what = describe(action);
        if let Err(e) = self.check_session_policy(sid, app) {
            self.log(sid, "act", Some(app), Some(what), e.as_str());
            done!(e);
        }
        self.drop_if_expired(app);
        if let Err(e) = self.authorize(sid, app, action) { // R7.6: the app's lease, or the lease of the window the action lands in
            let why = self.take_refusal_audit().map(|d| format!("{what} ({d})")).unwrap_or(what);
            self.log(sid, "act", Some(app), Some(why), e.as_str());
            done!(e);
        }
        // Write the intent first: if we cannot record it, we do not act.
        let intent = self.entry(sid, "act.request", Some(app), Some(what.clone()), "pending");
        if let Err(e) = self.audit.append(intent) { done!(e); }

        self.engine.set_actor(sid);
        let Ok(session) = self.session(sid) else { done!(ErrorCode::NoSession) };
        let (policy, host, saturated) = (session.policy.clone(), session.host_pids.clone(), session.host_saturated);
        self.engine.set_actor_policy(Some(policy)); // names in a focus note follow this session's policy
        self.engine.set_actor_host(host); // zoom and quit_app
        self.engine.set_approver_present(self.can_ask(sid)); // r4.2 approvals: nobody to ask means `ask` refuses
        self.engine.set_actor_host_saturated(saturated);
        self.scope(sid); // wave2/browser
        match self.engine.act_begin(app, action) {
            ActStart::Done(r) => ActBegun::Done(self.act_close(sid, app, &what, r, vec![])),
            ActStart::Run(mut job) => {
                // the decision is made: what the call needs is in the job, so the engine's per-call state is let go as it was after an action
                self.engine.set_actor_policy(None);
                self.engine.set_actor_host(vec![]);
                self.engine.set_actor_host_saturated(false);
                self.log_approvals(); // r4.2 approvals: a request parked, an approval used or lapsed, before the act's own line
                // shadow hits this decision made are this action's: taken now, so that no other call's log can write them as its own
                let shadow = self.engine.take_shadow_hits();
                // the call is made without the lock when the backend says it can make this kind of call for this app from any thread
                let source = self.live.clone().filter(|s| queued && s.serves(app) && match job.call() { ActCall::Plain => s.can_act(app), ActCall::Quit => s.can_quit(app), ActCall::Secret => s.can_type_secret(app) });
                // a secret that is typed without the lock is loaded here, under it, for the one call (and never logged)
                let secret = (source.is_some() && job.call() == ActCall::Secret).then(|| self.engine.load_secret(&mut job));
                ActBegun::Run(HubActJob { sid: sid.to_string(), app: app.to_string(), action: action.clone(), what, job, source, shadow, started, secret, holds_front: false })
            }
        }
    }

    /// The second half of an action (the record): the platform's answer becomes the hub's. The calling session may have closed and
    /// other calls have run since `act_start`, so what an action leaves behind (who is acting, which backend scope) is set again.
    pub fn act_finish(&mut self, job: HubActJob, ran: ActRan) -> Result<Outcome, ErrorCode> {
        let HubActJob { sid, app, action, what, job, shadow, started, .. } = job;
        let alive = self.session(&sid).is_ok();
        self.engine.set_actor(&sid);
        self.scope(&sid);
        let r = self.engine.act_finish(job, ran); // puts back the actor's policy and process chain from the job
        let r = self.act_close(&sid, &app, &what, r, shadow);
        if !alive { self.engine.forget_actor(&sid); } // the session closed meanwhile: nothing is kept for it (undo, budget, what it read)
        self.record_act(&sid, &app, &action, &r, started);
        r
    }

    /// What follows the engine's answer, in the order it always did: approvals, an app brought forward, the lease renewed by
    /// activity, the act's own line, the shadow lines. `shadow` is what the decision half already saw.
    fn act_close(&mut self, sid: &str, app: &str, what: &str, r: Result<Outcome, ErrorCode>, shadow: Vec<ShadowHit>) -> Result<Outcome, ErrorCode> {
        self.engine.set_actor_policy(None);
        self.engine.set_actor_host(vec![]);
        self.log_approvals(); // r4.2 approvals: a request parked, an approval used or lapsed, before the act's own line
        // the foreground rule: an app brought forward for this action is a line of its own, before the act's
        for b in self.engine.take_brought_forward() { self.log(sid, "foreground.bring", Some(&b.app), Some(b.detail), &b.result); }
        self.engine.set_actor_host_saturated(false);
        if r.is_ok() {
            let now = self.clock.now_ms();
            // activity renews: for as long as was asked if that is longer than the default, else the default; only the holder's own lease
            // (another session may have taken the app while this action was in the platform)
            if let Some(l) = self.leases.get_mut(lease_key(app)).filter(|l| l.owner == sid) { l.expires_ms = now + l.ttl_ms.max(DEFAULT_LEASE_MS); }
            self.renew_window_leases(sid, app); // R7.6
        }
        let detail = match &r {
            Ok(o) if o.healed_from.is_some() => format!("{what} (self-heal: asked for {})", o.healed_from.as_deref().unwrap_or("?")),
            // why it was refused (the gate's rule, a budget's retry time): the label in it is escaped, never typed text
            Err(ErrorCode::RiskyBlocked | ErrorCode::RateLimited | ErrorCode::Tainted) => match self.engine.peek_detail() { Some(d) => format!("{what} ({d})"), None => what.to_string() },
            _ => what.to_string(),
        };
        self.log(sid, "act", Some(app), Some(detail), code_of(&r));
        self.log_shadow_hits(sid, shadow);
        self.log_shadow(sid);
        r
    }

    /// What `act` would do with this action, changing nothing: a read, so no lease is needed, but the
    /// session's own policy and another session's lease show up as a refused plan, as they would for the act.
    /// Audited as `plan`.
    pub fn plan(&mut self, sid: &str, app: &str, action: &Action) -> Result<Plan, ErrorCode> { self.plan_with(sid, app, action, None) }

    /// Before a plan is made (F5): what it is going to read of the app, to read first without the hub lock. `None` when nothing is to be
    /// read, the backend makes no read without the lock for this app, or the plan is going to be answered without reading (the session may
    /// not use the app, another session holds it or the window the action lands in, the person stopped, a taint or a spent read budget).
    pub fn plan_prefetch(&mut self, sid: &str, app: &str, action: &Action) -> Option<PrefetchPlan> {
        let src = self.live.clone().filter(|s| s.serves(app))?;
        let session_policy = self.sessions.get(sid)?.policy.clone();
        if !self.engine.permits(&session_policy, app) { return None; }
        self.drop_if_expired(app);
        if self.leases.get(lease_key(app)).is_some_and(|l| l.owner != sid) { return None; }
        // a window of the app leased by anyone: whether the action lands in one held by another session is judged under the lock
        // (`plan_conflict`), with the window list made here, without it (a read of the app needs no lease, so reading it for a plan
        // that the window's holder then refuses is no more than a `tree` call would do)
        let window_leased = self.window_leases.any(lease_key(app));
        self.engine.set_actor(sid);
        if self.engine.plan_refuses_before_reading(app) { return None; }
        let (reads, look_for) = self.engine.plan_reads(app, action);
        let windows = (reads.windows || window_leased) && src.can_capability(&crate::Capability::Windows { app: app.to_string() });
        let pixels = if reads.pixels { self.engine.pixels_for(app) } else { None };
        if reads.views.is_empty() && !windows && pixels.is_none() { return None; }
        Some(PrefetchPlan { src, sid: sid.to_string(), app: app.to_string(), views: reads.views, windows, pixels, look_for, lease_gen: self.window_leases.generation(lease_key(app)) })
    }

    /// `plan`, judged with the reads `plan_prefetch` made without the lock (each used only while fresh, as an action's decision uses them).
    pub fn plan_with(&mut self, sid: &str, app: &str, action: &Action, prefetched: Option<Prefetch>) -> Result<Plan, ErrorCode> {
        if let Some(p) = prefetched { self.engine.install_prefetch(p); }
        let r = self.plan_judged(sid, app, action);
        self.engine.clear_prefetch();
        r
    }

    fn plan_judged(&mut self, sid: &str, app: &str, action: &Action) -> Result<Plan, ErrorCode> {
        self.session(sid)?;
        let what = describe(action);
        self.engine.set_actor(sid);
        self.drop_if_expired(app);
        let r = if self.check_session_policy(sid, app).is_err() {
            Ok(Plan::refused(app, action, ErrorCode::PolicyBlocked, "this session's policy does not allow this app; it was not read"))
        } else if self.leases.get(lease_key(app)).is_some_and(|l| l.owner != sid) {
            let by = self.leases.get(lease_key(app)).map(|l| self.holder_of(&l.owner)).unwrap_or_default();
            Ok(Plan::refused(app, action, ErrorCode::Locked, format!("{by} holds this app")))
        } else if let Some(why) = self.plan_conflict(sid, app, action) {
            Ok(Plan::refused(app, action, ErrorCode::Locked, why)) // R7.6: another holder has the window the action lands in
        } else {
            let policy = self.session(sid)?.policy.clone();
            self.engine.set_actor_policy(Some(policy));
            self.engine.set_actor_host(self.session(sid)?.host_pids.clone()); // zoom and quit_app
            self.engine.set_approver_present(self.can_ask(sid)); // r4.2 approvals: only to word the forecast
            self.engine.set_actor_host_saturated(self.session(sid)?.host_saturated);
            let held = self.holds_any(sid, app);
            self.scope(sid); // wave2/browser
            let r = self.engine.plan(app, action);
            self.engine.set_actor_policy(None);
            self.engine.set_actor_host(vec![]);
            self.log_approvals();
            self.engine.set_actor_host_saturated(false);
            r.map(|mut p| {
                if !held { p.notes.push("this session holds no lease on the app yet: acting needs one (the client takes it on the first action)".into()); }
                p
            })
        };
        self.log(sid, "plan", Some(app), Some(what), code_of(&r));
        r
    }

    /// Start streaming `app`'s change events to `sink`. Read-only, so no lease is needed;
    /// both the daemon's and the session's policy apply.
    pub fn subscribe(&mut self, sid: &str, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        let sink = self.revocable(sid, app, sink);
        match self.subscribe_start(sid, app) {
            Err(r) => r,
            Ok(_) => {
                let r = self.engine.platform.subscribe(app, sink);
                self.subscribe_finish(sid, app, r, None)
            }
        }
    }

    /// The first half of `subscribe` (F5): both policies, nothing asked of the app. `Err` holds the refusal, audited already; `Ok` the
    /// backend's handle to start the watch with, without the hub lock, when it can (starting a watch asks the app for its elements).
    pub fn subscribe_start(&mut self, sid: &str, app: &str) -> Result<Option<Arc<dyn LiveSource>>, Result<Subscription, ErrorCode>> {
        // R4.1: a watch is a read: the `read` capability applies (`check_read`), here where every watch starts (subscribe, subscribe_shared)
        match self.check_session_policy(sid, app).and_then(|()| self.engine.check_read(app)) {
            Ok(()) => Ok(self.live.clone().filter(|s| s.serves(app) && s.can_subscribe(app))),
            Err(e) => Err(self.subscribe_finish(sid, app, Err(e), None)),
        }
    }

    /// The second half of `subscribe`: what starting the watch answered becomes the hub's (the taint note, the audit line). A session that
    /// closed meanwhile gets nothing, and the watch it would have had is stopped here.
    pub fn subscribe_finish(&mut self, sid: &str, app: &str, started: Result<Subscription, ErrorCode>, detail: Option<String>) -> Result<Subscription, ErrorCode> {
        let r = if self.session(sid).is_ok() { started } else { Err(ErrorCode::NoSession) }; // (dropping the guard stops the watch)
        if matches!(r, Err(ErrorCode::Unavailable)) && self.engine.peek_detail().is_none() {
            if let Some(d) = detail.or_else(|| self.engine.platform.unavailable_detail(app)) {
                self.engine.set_detail(d);
            }
        }
        if r.is_ok() {
            // events carry values: a watch is a read of the app (taint guard, wave 2)
            self.engine.set_actor(sid);
            self.engine.note_events_read(app);
        }
        self.log(sid, "subscribe", Some(app), None, code_of(&r));
        self.log_shadow(sid);
        r
    }

    /// Record that a subscription ended (the guard itself is dropped by the caller).
    pub fn note_unsubscribed(&mut self, sid: &str, app: &str) {
        self.log(sid, "unsubscribe", Some(app), None, "ok");
    }

    pub fn diagnostics(&mut self, sid: &str) -> Result<Vec<Check>, ErrorCode> {
        self.session(sid)?;
        let mut checks = self.engine.diagnostics_now();
        checks.push(match self.audit.chain_break() {
            None => Check::new("audit chain", true, "intact"),
            Some(why) => Check::new("audit chain", false, why),
        });
        Ok(checks)
    }

    /// Lift a user stop (Escape twice) so actions are accepted again. This is the person's call, not an
    /// agent's: the RPC layer only reaches it from a connection that has not opened a session (what an
    /// agent's MCP bridge always does), so there is no session to name and the log says `person`.
    pub fn resume_by_person(&mut self) {
        let was = self.engine.resume();
        self.log("person", "resume", None, Some(format!("was_stopped={was}")), "ok");
    }

    /// Record that a session tried to resume and was refused.
    pub fn note_resume_refused(&mut self, sid: &str) {
        self.log(sid, "resume", None, None, ErrorCode::PolicyBlocked.as_str());
    }

    /// What the last refused call can add to its error code, once.
    pub fn take_detail(&mut self) -> Option<String> { self.engine.take_detail() }

    /// r4.2 approvals: the approval id the next action of the caller names (for that call only), and the typed answer
    /// behind the last `approval_required`.
    pub fn set_approval_id(&mut self, id: Option<String>) { self.engine.set_approval_id(id); }
    pub fn take_approval_notice(&mut self) -> Option<crate::ApprovalNotice> { self.engine.take_approval_notice() }

    /// Running apps, minus whatever the daemon's policy or this session's policy blocks.
    pub fn apps(&mut self, sid: &str) -> Result<Vec<String>, ErrorCode> {
        self.session(sid)?;
        let listed = self.engine.platform.apps();
        self.apps_finish(sid, listed, None)
    }

    /// Before a listing of the running apps (F5): the backend's handle to list them with, without the hub lock, when it can. `Err` for a
    /// call without a session (answered as `apps` answers it).
    pub fn apps_start(&mut self, sid: &str) -> Result<Option<Arc<dyn LiveSource>>, ErrorCode> {
        self.session(sid)?;
        Ok(self.live.clone().filter(|s| s.can_list_apps()))
    }

    /// The second half of `apps`: the platform's answer (made already, maybe on another thread) becomes the hub's, with both policies and
    /// the audit line. A session that closed meanwhile gets nothing.
    pub fn apps_finish(&mut self, sid: &str, listed: Result<Vec<String>, ErrorCode>, detail: Option<String>) -> Result<Vec<String>, ErrorCode> {
        let policy = self.session(sid)?.policy.clone();
        let r = self.engine.apps_from(listed, detail).map(|mut names| {
            names.retain(|n| self.engine.permits(&policy, n));
            names
        });
        self.log(sid, "apps", None, None, code_of(&r));
        r
    }

    /// `apps` with what the backend knows of each (bundle id, pid, window count). The same apps, the same two
    /// policies, audited as `apps`.
    pub fn app_infos(&mut self, sid: &str) -> Result<Vec<crate::AppInfo>, ErrorCode> {
        self.session(sid)?;
        let listed = self.engine.platform.app_infos();
        self.app_infos_finish(sid, listed, None)
    }

    /// The second half of `app_infos` (see `apps_finish`).
    pub fn app_infos_finish(&mut self, sid: &str, listed: Result<Vec<crate::AppInfo>, ErrorCode>, detail: Option<String>) -> Result<Vec<crate::AppInfo>, ErrorCode> {
        let policy = self.session(sid)?.policy.clone();
        let r = self.engine.app_infos_from(listed, detail).map(|mut infos| {
            infos.retain(|i| self.engine.permits(&policy, &i.name));
            infos
        });
        self.log(sid, "apps", None, None, code_of(&r));
        r
    }

    /// Clipboard and screenshots for a session: the daemon's clipboard mode and policy, and this session's
    /// own policy for a screenshot's app. Audited by kind and size, never by content.
    pub fn capability(&mut self, sid: &str, req: &crate::Capability) -> Result<crate::CapResult, ErrorCode> {
        match self.capability_start(sid, req) {
            CapBegun::Done(r) => r,
            CapBegun::Run(job) => {
                let ran = self.capability_run_here(&job);
                self.capability_finish(job, ran)
            }
        }
    }

    /// The call of a started capability, made here under the caller's lock.
    pub fn capability_run_here(&mut self, job: &HubCapJob) -> CapRan { self.engine.capability_run_here(&job.job) }

    /// The first half of a `capability` (F5): the session's policy, the lease and the intent line for a change, and every check of the engine,
    /// audited as ever; nothing asked of the platform yet.
    pub fn capability_start(&mut self, sid: &str, req: &crate::Capability) -> CapBegun { self.capability_start_in(sid, req, true) }

    /// `capability_start`, told whether the caller holds the turns the request needs (`queued`): one that needs a lane and holds none gets
    /// a job whose call is made under the hub lock (see `act_start_in`).
    pub fn capability_start_in(&mut self, sid: &str, req: &crate::Capability, queued: bool) -> CapBegun {
        let started = Instant::now();
        match self.capability_decide(sid, req) {
            Ok(job) => {
                // a text read from pixels is the engine's own provider: made without the lock whenever the daemon makes calls that way
                let source = self.live.clone().filter(|s| queued && (job.is_pixel_read() || (job.is_platform_call() && s.can_capability(job.request()))));
                CapBegun::Run(HubCapJob { sid: sid.to_string(), req: req.clone(), job, source, started, browser_write: self.is_browser_write(req) })
            }
            Err(e) => {
                let r = Err(e);
                self.record_capability(req, &r, started);
                CapBegun::Done(r)
            }
        }
    }

    fn is_browser_write(&self, req: &crate::Capability) -> bool {
        // a tab operation changes the browser and a file chosen in another app's Open panel changes that app: both need the lease
        matches!(req, crate::Capability::Browser { op, .. } if op.is_write()) || matches!(req, crate::Capability::FilePickerChoose { .. })
    }

    /// The lanes a `capability` waits in before the hub lock, when its call is made without it: the app's own (a tab or file write must not
    /// run in the middle of an action in the same app) and, for opening something, the front's (it puts an app in front).
    /// `None` when the call is made under the lock.
    pub fn capability_lane(&mut self, sid: &str, req: &crate::Capability) -> Option<ActLane> {
        self.sessions.get(sid)?;
        let src = self.live.clone()?;
        // a text read from pixels changes nothing and reads no element: like a read of the tree it takes no turn (reads of pixels wait
        // for each other in the provider, `PixelSource`)
        if matches!(req, crate::Capability::Ocr { .. }) { return None; }
        let unlocked = src.can_capability(req);
        // an app's own lane is taken whenever actions on it are made without the lock, even for a request made under it: it must not run in
        // the middle of one
        let key = req.app().filter(|a| src.serves(a) && (src.can_act(a) || unlocked)).map(|a| self.engine.lane_key(a));
        let front = unlocked && matches!(req, crate::Capability::OpenResource { .. });
        if key.is_none() && !front { return None; } // about no app and opens nothing (the clipboard, the displays): one call, no state of an app to protect
        Some(ActLane { lanes: Arc::clone(&self.lanes), key, front })
    }

    /// The second half of a `capability`: the platform's answer becomes the hub's. The calling session may have closed and other calls have
    /// run since `capability_start`, so who is acting and the backend's session scope are set again first.
    pub fn capability_finish(&mut self, job: HubCapJob, ran: CapRan) -> Result<crate::CapResult, ErrorCode> {
        let HubCapJob { sid, req, job, started, browser_write, .. } = job;
        self.engine.set_actor(&sid);
        self.scope(&sid);
        let r = self.engine.capability_finish(job, ran);
        self.log_approvals();
        if browser_write && r.is_ok() {
            self.note_browser_tabs(&sid, &req, r.as_ref().ok());
            if self.session(&sid).is_err() { self.release_browser_tabs(&sid); } // the session closed while the call was out: a tab it took is let go at once
        }
        self.close_capability(&sid, &req, &r);
        self.record_capability(&req, &r, started);
        r
    }

    fn record_capability(&mut self, req: &crate::Capability, r: &Result<crate::CapResult, ErrorCode>, started: Instant) {
        self.telemetry.record(crate::capability_tool_name(req), crate::outcome_kind(r), started.elapsed().as_secs_f64() * 1000.0, true);
    }

    fn capability_decide(&mut self, sid: &str, req: &crate::Capability) -> Result<crate::CapJob, ErrorCode> {
        let policy = self.session(sid)?.policy.clone();
        self.engine.clear_detail();
        self.engine.set_actor(sid);
        if let Some(app) = req.app() {
            if !self.engine.permits(&policy, app) { self.log(sid, "capability", Some(app), Some(req.describe()), "policy_blocked"); return Err(ErrorCode::PolicyBlocked); }
        }
        // wave2/browser: a tab operation changes the browser, so like an action it needs the lease, and its
        // intent is written down before it runs (no record, no change)
        // a file chosen in another app's Open panel changes that app, so it needs the lease and writes its intent first, as a tab change does
        let browser_write = self.is_browser_write(req);
        if browser_write {
            let app = req.app().unwrap_or_default().to_string();
            self.drop_if_expired(&app);
            if self.leases.get(lease_key(&app)).is_none_or(|l| l.owner != sid) {
                self.log(sid, "capability", Some(&app), Some(req.describe()), ErrorCode::NoLease.as_str());
                return Err(ErrorCode::NoLease);
            }
            let intent = self.entry(sid, "capability.request", Some(&app), Some(req.describe()), "pending");
            self.audit.append(intent)?;
        }
        // opening an address or a file changes what is open on the machine: its intent is written down before it runs (no record, no
        // change), under no lease: it belongs to no app
        if matches!(req, crate::Capability::OpenResource { .. }) {
            let intent = self.entry(sid, "capability.request", req.app(), Some(req.describe()), "pending");
            self.audit.append(intent)?;
        }
        self.engine.set_approver_present(self.can_ask(sid)); // r4.2 approvals
        self.scope(sid); // wave2/browser
        let r = self.engine.capability_begin(req);
        self.log_approvals();
        match r {
            crate::CapStart::Run(job) => Ok(job),
            crate::CapStart::Done(Err(e)) => {
                let r: Result<crate::CapResult, ErrorCode> = Err(e);
                self.close_capability(sid, req, &r);
                Err(e)
            }
            // the engine answers a request itself only with a refusal today: should one be answered, it is closed the same way
            crate::CapStart::Done(Ok(_)) => Err(ErrorCode::Unsupported),
        }
    }

    /// What follows a request's answer in the audit log: the line of the capability itself (unless it is a poll that is still open), and
    /// what the shadow rules would have said.
    fn close_capability(&mut self, sid: &str, req: &crate::Capability, r: &Result<crate::CapResult, ErrorCode>) {
        // a request for credentials that is still open is polled: only how it started and how it ended are worth a line
        let polled = matches!(req, crate::Capability::Browser { op: crate::BrowserOp::CredentialsStatus { .. }, .. }) && matches!(r, Ok(crate::CapResult::Credentials { outcome: crate::CredentialOutcome::Pending, .. }));
        // which site the person was asked on, and how it ended (never a value: the engine has none): the start and the end of a request
        let detail = match (req, r) {
            (crate::Capability::Browser { op: crate::BrowserOp::RequestCredentials { .. } | crate::BrowserOp::CredentialsStatus { .. }, .. }, Ok(crate::CapResult::Credentials { origin, outcome, .. })) => {
                let word = serde_json::to_value(outcome).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                format!("{} {word} on {origin}", req.describe())
            }
            _ => req.describe(),
        };
        if !polled { self.log(sid, "capability", req.app(), Some(detail), code_of(r)); }
        self.log_shadow(sid);
    }

    /// wave2/browser: keep the list of tabs this session must let go of, and renew its lease (activity does).
    fn note_browser_tabs(&mut self, sid: &str, req: &crate::Capability, answer: Option<&crate::CapResult>) {
        let crate::Capability::Browser { app, op } = req else { return };
        // activity renews the holder's own lease and no one else's (another session, or the person taking the app back, may hold it now:
        // this call may have been in the browser while that happened)
        let now = self.clock.now_ms();
        if let Some(l) = self.leases.get_mut(lease_key(app)).filter(|l| l.owner == sid) { l.expires_ms = now + l.ttl_ms.max(DEFAULT_LEASE_MS); }
        let mine = self.browser_tabs.entry(sid.to_string()).or_default();
        match (op, answer) {
            (crate::BrowserOp::OpenTab { .. } | crate::BrowserOp::SelectTab { .. }, Some(crate::CapResult::Tab(t))) if t.owner.is_some() => {
                if !mine.iter().any(|(a, id)| a == app && *id == t.id) { mine.push((app.clone(), t.id)); }
            }
            (crate::BrowserOp::CloseTab { tab } | crate::BrowserOp::ReleaseTab { tab } | crate::BrowserOp::HandBack { tab }, _) => mine.retain(|(a, id)| !(a == app && id == tab)),
            _ => {}
        }
    }

    // ---- r4.2 approvals ----
    /// Write what the engine says happened to approvals as audit lines, under the session the request belongs to.
    /// Counted, not returned, if the write fails: it has already happened.
    fn log_approvals(&mut self) {
        for ev in self.engine.take_approval_events() {
            match ev {
                ApprovalEvent::Requested { view, audit } => {
                    let app = (!view.app.is_empty()).then(|| view.app.clone());
                    self.log(&view.session, "approval.request", app.as_deref(), Some(format!("id={} {audit} ({})", view.id, view.why)), "pending");
                }
                ApprovalEvent::Used(v) => {
                    let app = (!v.app.is_empty()).then(|| v.app.clone());
                    self.log(&v.session, "approval.used", app.as_deref(), Some(format!("id={}", v.id)), "ok");
                }
                ApprovalEvent::Expired(v) => {
                    let app = (!v.app.is_empty()).then(|| v.app.clone());
                    self.log(&v.session, "approval.expire", app.as_deref(), Some(format!("id={}", v.id)), "expired");
                }
                ApprovalEvent::Withdrawn(v) => {
                    let app = (!v.app.is_empty()).then(|| v.app.clone());
                    self.log(&v.session, "approval.withdrawn", app.as_deref(), Some(format!("id={} ({})", v.id, v.decided_by.as_deref().unwrap_or("policy reload"))), "approval_denied");
                }
            }
        }
    }

    /// Register a connection as an approver and return the name the audit log knows it by. Fails closed: if the
    /// log cannot record it, nobody is an approver. `client` is the caller's own label (`cli`, `menubar`): shown
    /// in the log next to the name, never trusted for anything.
    pub fn attach_approver(&mut self, client: &str) -> Result<String, ErrorCode> {
        self.attach_approver_for(client, None)
    }

    /// `attach_approver`, optionally for one session only (`for_session`: its id). A scoped approver makes that session's
    /// `ask` park and nobody else's: another session with no approver of its own is still refused at once, instead of
    /// waiting out the whole TTL for a decision this approver will never make. The session must exist. Scoping only ever
    /// narrows what a connection may do: a bare connection can be an unscoped approver anyway.
    pub fn attach_approver_for(&mut self, client: &str, for_session: Option<&str>) -> Result<String, ErrorCode> {
        if let Some(sid) = for_session {
            if !self.sessions.contains_key(sid) { return Err(ErrorCode::NoSession); }
        }
        let who = format!("approver-{}", self.next_approver);
        let label: String = client.chars().filter(|c| !c.is_control()).take(40).collect();
        let scope = for_session.map(|s| format!(" for session {}", audit_name(s))).unwrap_or_default();
        let e = self.entry(&who, "approver.attach", None, Some(format!("client={label}{scope}")), "ok");
        self.audit.append(e)?;
        self.next_approver += 1;
        self.approvers.insert(who.clone(), label);
        if let Some(sid) = for_session { self.approver_scope.insert(who.clone(), sid.to_string()); }
        Ok(who)
    }

    /// Write down that the browser bridge turned a peer away (B1: it was not this user's installed native host, or did not know the
    /// session secret). Under the session name `bridge`; `detail` is what the bridge says about the peer, never anything the peer
    /// sent. Counted, not returned, if the write fails: the peer is already refused.
    pub fn note_bridge_peer_refused(&mut self, code: &str, detail: &str, peer_pid: Option<u32>, suppressed: u64) {
        let pid = peer_pid.map(|p| format!(" peer_pid={p}")).unwrap_or_default();
        let more = if suppressed > 0 { format!(" ({suppressed} more refused since the last one written)") } else { String::new() };
        let detail: String = detail.chars().filter(|c| !c.is_control()).take(300).collect();
        self.log("bridge", "bridge.peer_refused", None, Some(format!("{code}: {detail}{pid}{more}")), ErrorCode::PolicyBlocked.as_str());
    }

    // ---- R4.1 policy hot reload ----
    /// A change of the policy file (see `PolicyReloader`): swapped in whole (a file that cannot be used blocks everything), written
    /// to the audit log with the old and the new hash, and every request parked on `ask` judged again (one the new policy refuses
    /// is withdrawn, and that is written down too). Returns how many were withdrawn.
    pub fn apply_policy_reload(&mut self, r: &crate::Reload) -> usize {
        let (eff, result) = match &r.outcome {
            crate::ReloadOutcome::Applied(e) => (Some(e), "ok"),
            crate::ReloadOutcome::Invalid(_) => (None, ErrorCode::PolicyBlocked.as_str()),
        };
        let withdrawn = self.engine.apply_policy(eff, r.note());
        self.revoke_watches();
        let detail = if withdrawn > 0 { format!("{} ({withdrawn} waiting approval(s) withdrawn)", r.audit_detail()) } else { r.audit_detail() };
        self.log("policy", "policy.reload", None, Some(detail), result);
        self.log_approvals();
        withdrawn
    }

    /// `sink`, wrapped so a reload can stop it: events stop reaching it once its flag is set (see `revoke_watches`).
    fn revocable(&mut self, sid: &str, app: &str, sink: EventSink) -> EventSink {
        use std::sync::atomic::{AtomicBool, Ordering};
        self.watches.retain(|(_, _, w)| w.strong_count() > 0);
        let stop = Arc::new(AtomicBool::new(false));
        self.watches.push((sid.to_string(), app.to_string(), Arc::downgrade(&stop)));
        Arc::new(move |ev| if !stop.load(Ordering::SeqCst) { sink(ev) })
    }

    /// After a reload: every running watch whose app the new policy may not read (the app refused, `read` denied, or the policy
    /// broken) is stopped, and that is written down (`watch.revoked`, under the session that watched). A watch is a read: one the
    /// rules would refuse to start does not go on either.
    fn revoke_watches(&mut self) {
        use std::sync::atomic::Ordering;
        self.watches.retain(|(_, _, w)| w.strong_count() > 0);
        let live: Vec<_> = self.watches.iter().filter_map(|(sid, app, w)| w.upgrade().map(|f| (sid.clone(), app.clone(), f))).collect();
        for (sid, app, flag) in live {
            if flag.load(Ordering::SeqCst) { continue; }
            self.engine.set_actor(&sid);
            if self.engine.check_read(&app).is_err() {
                flag.store(true, Ordering::SeqCst);
                let why = self.engine.take_detail().unwrap_or_else(|| "the policy does not allow this app".into());
                self.log(&sid, "watch.revoked", Some(&app), Some(format!("policy reload: {why}")), ErrorCode::PolicyBlocked.as_str());
            }
        }
    }
    // ---- end R4.1 policy hot reload ----

    /// Idempotent. When the last approver goes, a new `ask` is refused again (what is parked stays until it lapses).
    pub fn detach_approver(&mut self, who: &str) {
        self.approver_scope.remove(who);
        if self.approvers.remove(who).is_some() {
            self.log(who, "approver.detach", None, None, "ok");
        }
    }

    pub fn approver_count(&self) -> usize { self.approvers.len() }

    /// Whether anyone who can decide is connected. In prompt mode that is the prompt alone: a socket watcher cannot decide, so
    /// with the prompt gone nobody can be asked and `ask` is refused at once instead of waiting for a decision that cannot come.
    /// An approver scoped to one session (`attach_approver_for`) counts for that session only.
    fn can_ask(&self, sid: &str) -> bool {
        match &self.decider {
            Some(d) => self.approvers.contains_key(d),
            None => self.approvers.keys().any(|who| self.approver_scope.get(who).is_none_or(|s| s == sid)),
        }
    }

    /// Prompt mode (r4.2): register the daemon's own on-screen prompt as the only approver whose decisions count, and
    /// return the name the audit log knows it by. From here on, `approvals.decide` from a socket connection is refused.
    /// Fails closed like `attach_approver`: with no audit record there is no prompt.
    pub fn attach_prompt_approver(&mut self) -> Result<String, ErrorCode> {
        let who = self.attach_approver("prompt")?;
        self.decider = Some(who.clone());
        Ok(who)
    }

    /// Whether decisions are taken from the on-screen prompt alone.
    pub fn prompt_only(&self) -> bool { self.decider.is_some() }

    fn check_approver(&mut self, who: &str) -> Result<(), ErrorCode> {
        if self.approvers.contains_key(who) { Ok(()) } else { Err(ErrorCode::PolicyBlocked) }
    }

    /// A session (an agent) asked to list or decide approvals: refused, and logged, like a resume it should not make.
    pub fn note_approver_refused(&mut self, sid: &str, what: &str) {
        self.log(sid, what, None, None, ErrorCode::PolicyBlocked.as_str());
    }

    /// The requests waiting for a person, or every record still kept with `all`, after `since`. Not audited: a watcher polls.
    pub fn approvals_list(&mut self, who: &str, since: Option<u64>, all: bool) -> Result<Vec<ApprovalView>, ErrorCode> {
        self.check_approver(who)?;
        let mut v = self.engine.approvals_list(since, all);
        if let Some(sid) = self.approver_scope.get(who) { v.retain(|a| &a.session == sid); }
        self.log_approvals();
        Ok(v)
    }

    /// A person's decision. The audit line is written first and the decision only takes effect if it was: no record, no decision.
    pub fn approvals_decide(&mut self, who: &str, id: &str, approve: bool) -> Result<ApprovalView, ErrorCode> {
        self.approvals_decide_with_reason(who, id, approve, None)
    }

    /// `approvals_decide`, optionally recording a sanitized human reason (e.g. from MCP elicitation) in the audit entry.
    pub fn approvals_decide_with_reason(&mut self, who: &str, id: &str, approve: bool, reason: Option<&str>) -> Result<ApprovalView, ErrorCode> {
        self.check_approver(who)?;
        // prompt mode: only the on-screen prompt decides; any other connection is told so, on the record
        if self.decider.as_deref().is_some_and(|d| d != who) {
            self.log(who, "approval.decision", None, Some(format!("id={id} refused: this daemon takes decisions from its on-screen prompt only")), ErrorCode::PolicyBlocked.as_str());
            return Err(ErrorCode::PolicyBlocked);
        }
        // a scoped approver (MCP elicitation) decides its own session's requests and nothing else, on the record
        if let Some(scope) = self.approver_scope.get(who).cloned() {
            if self.engine.approval_view(id).is_some_and(|v| v.session != scope) {
                self.log(who, "approval.decision", None, Some(format!("id={} refused: this approver decides for session {} only", crate::quote(id), audit_name(&scope))), ErrorCode::PolicyBlocked.as_str());
                return Err(ErrorCode::PolicyBlocked);
            }
        }
        let result = match self.engine.approval_view(id) {
            Some(v) if v.state == ApprovalState::Pending => {
                let verdict = if approve { "approved" } else { "denied" };
                let client = self.approvers.get(who).cloned().unwrap_or_default();
                let app = (!v.app.is_empty()).then(|| v.app.clone());
                let mut detail = format!("id={id} by {who} (client {client}) for session {}", v.session);
                if let Some(r) = reason_field(reason) { detail.push_str(&r); }
                let e = self.entry(who, "approval.decision", app.as_deref(), Some(detail), verdict);
                self.audit.append(e)?;
                let r = self.engine.decide_approval(id, approve, who);
                if let Err(c) = &r {
                    // it lapsed in the instant between the record and the decision: say so on the record
                    self.log(who, "approval.decision", app.as_deref(), Some(format!("id={id} not applied")), c.as_str());
                }
                r
            }
            // lapsed, decided already, used, or unknown: the engine says which, and nothing is recorded as a decision
            _ => self.engine.decide_approval(id, approve, who),
        };
        self.log_approvals();
        result
    }
    // ---- end r4.2 approvals ----

    fn collect_metrics(&mut self) -> Metrics {
        let mut m = self.engine.metrics_now();
        m.audit_chain_broken = self.audit.chain_break().is_some();
        m.lane_waits = self.lanes.waits();
        m.front_lane_waits = self.lanes.front_waits();
        m.active_sessions = self.sessions.len() as u64;
        m.uptime_ms = self.clock.now_ms().saturating_sub(self.boot_ms);
        m.last_action = self.telemetry.last_action().map(str::to_string);
        m.last_outcome = self.telemetry.last_outcome().map(str::to_string);
        m.hub_lock = self.lock_holds.snapshot();
        m
    }

    /// A hold of the hub lock on `path` ended after `held` (`lockhold::HubHold` calls this as it lets go).
    pub fn note_lock_hold(&mut self, path: &'static str, held: Duration) { self.lock_holds.record(path, held); }

    pub fn metrics(&mut self, sid: &str) -> Result<Metrics, ErrorCode> {
        self.session(sid)?;
        Ok(self.collect_metrics())
    }

    /// Snapshot of counters and per-action latency histograms for the opt-in OTLP exporter (R7.8).
    pub fn telemetry_snapshot(&mut self) -> crate::observability::TelemetrySnapshot {
        let m = self.collect_metrics();
        self.telemetry.snapshot(m)
    }
}

/// An action on a hub shared behind a mutex (F5), for every caller that is not holding the lock already: the daemon's connections and
/// the plugin host. It waits for the app's turn without the lock, decides under it (`setup` runs first, in the same hold), makes
/// the platform call without it when the backend can (`LiveSource::act`) and the action is a plain call, and records under it again;
/// `done` turns the result into the caller's reply while the hold lasts, so it can take the refusal's detail. A backend that cannot
/// act without the lock takes no turn and holds the lock throughout, as an action always did.
pub fn act_shared<P: Platform, T>(
    hub: &std::sync::Mutex<Hub<P>>,
    sid: &str,
    app: &str,
    action: &Action,
    setup: impl FnOnce(&mut Hub<P>),
    done: impl FnOnce(&mut Hub<P>, Result<Outcome, ErrorCode>) -> T,
) -> T {
    use crate::lockhold::{hold, hold_noting_wait, path};
    let lane = hold(hub, path::ACT_QUEUE).act_lane_for(sid, app, action);
    let turn = lane.map(|l| l.acquire()); // the wait for an earlier action on this app, and for the front when this one uses it: no hub lock held
    // what the decision is going to read of the app, read first without the lock (a hung app holds up this thread and nobody else)
    let plan = hold(hub, path::ACT_QUEUE).act_prefetch(sid, app, action);
    let prefetched = plan.map(|p| p.fetch());
    // a decision that had to wait for the hub lock judges by a read taken before the wait: it is not used, the decision reads for itself
    let (mut h, contended) = hold_noting_wait(hub, path::ACT_DECIDE);
    let prefetched = prefetched.filter(|_| !contended);
    setup(&mut h);
    let r = match h.act_start_in(sid, app, action, prefetched, turn.is_some()) {
        ActBegun::Done(r) => r, // refused before the platform was asked: answered under this one hold
        ActBegun::Run(job) if !job.is_unlocked() => { h.relabel(path::ACT_WHOLE); let ran = h.act_run_here(&job); h.act_finish(job, ran) } // the backend makes no such call without the lock: the whole hub, as always
        ActBegun::Run(mut job) => {
            if turn.as_ref().is_some_and(|t| t.holds_front()) { job.hold_front(); }
            if !job.front_ok() {
                // the decision found a use of the front that was not expected (so the front lane is not held): nothing is sent
                let ran = job.refuse_front();
                h.act_finish(job, ran)
            } else {
                drop(h);
                // the wait: no hub lock held, so a hung app holds up this thread and the actions queued on this app, and nobody else
                let ran = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.fetch())) {
                    Ok(ran) => ran,
                    Err(panic) => {
                        let lost = job.lost();
                        let _ = hold(hub, path::ACT_RECORD).act_finish(job, lost); // the intent line gets its closing line, the lane its turn back
                        std::panic::resume_unwind(panic)
                    }
                };
                h = hold(hub, path::ACT_RECORD);
                h.act_finish(job, ran)
            }
        }
    };
    done(&mut h, r)
}

/// A `capability` on a hub shared between threads (F5): the same as `act_shared`. The request waits for its app's turn (and the front's for
/// opening something) without the hub lock, is decided under it, made without it when the backend says it can make this request from any
/// thread (a screenshot, the clipboard, a window or menu list, a file panel, a tab operation), and recorded under it again.
pub fn capability_shared<P: Platform, T>(
    hub: &std::sync::Mutex<Hub<P>>,
    sid: &str,
    req: &crate::Capability,
    setup: impl FnOnce(&mut Hub<P>),
    done: impl FnOnce(&mut Hub<P>, Result<crate::CapResult, ErrorCode>) -> T,
) -> T {
    use crate::lockhold::{hold, path};
    let lane = hold(hub, path::CAPABILITY_QUEUE).capability_lane(sid, req);
    let turn = lane.map(|l| l.acquire()); // no hub lock held while waiting
    let mut h = hold(hub, path::CAPABILITY_DECIDE);
    setup(&mut h);
    // a request that needs a turn and holds none (the lane was skipped while the backend did not serve the app) is made under the lock
    let queued = turn.is_some() || h.capability_lane(sid, req).is_none();
    let r = match h.capability_start_in(sid, req, queued) {
        CapBegun::Done(r) => r,
        CapBegun::Run(job) if !job.is_unlocked() => { h.relabel(path::CAPABILITY_WHOLE); let ran = h.capability_run_here(&job); h.capability_finish(job, ran) }
        CapBegun::Run(mut job) => {
            drop(h);
            let ran = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.fetch())) {
                Ok(ran) => ran,
                Err(panic) => {
                    let lost = job.lost();
                    let _ = hold(hub, path::CAPABILITY_RECORD).capability_finish(job, lost); // the intent line gets its closing line, the turn is given back
                    std::panic::resume_unwind(panic)
                }
            };
            h = hold(hub, path::CAPABILITY_RECORD);
            h.capability_finish(job, ran)
        }
    };
    done(&mut h, r)
}

/// A read on a hub shared between threads (R5.5, F5): decided under the hub lock (`setup` runs first, in the same hold), the platform call made
/// without it when the backend can (`LiveSource::tree_view`, and the empty-tree fallback from the app's pixels with it), recorded under it
/// again. What the daemon's connections and the plugin host run. A backend without a `LiveSource` is read under one hold, as always.
pub fn read_shared<P: Platform, T>(
    hub: &std::sync::Mutex<Hub<P>>,
    sid: &str,
    app: &str,
    menus: bool,
    mode: ReadMode,
    setup: impl FnOnce(&mut Hub<P>),
    done: impl FnOnce(&mut Hub<P>, Result<ReadAnswer, ErrorCode>) -> T,
) -> T {
    use crate::lockhold::{hold, path};
    let mut h = hold(hub, path::TREE_DECIDE);
    setup(&mut h);
    match h.read_start(sid, app, menus, mode) {
        ReadStart::Done(r) => done(&mut h, r), // refused before the platform was asked: answered under this one hold
        ReadStart::Fetch(job) if !job.is_unlocked() => { h.relabel(path::TREE_WHOLE); let r = h.read_run_here(job); done(&mut h, r) } // an app the backend routes elsewhere: the plain way
        ReadStart::Fetch(job) => {
            drop(h);
            let fetched = job.fetch(); // the wait: no lock held, so a hung app holds up this thread and nobody else
            let mut h = hold(hub, path::TREE_RECORD);
            let r = h.read_finish(job, fetched);
            done(&mut h, r)
        }
    }
}

/// What `apps_shared` lists: the names (`apps`) or the apps with what the backend knows of each (`app_infos`).
pub enum AppsAnswer {
    Names(Vec<String>),
    Infos(Vec<crate::AppInfo>),
}

/// A listing of the running apps on a hub shared between threads (F5): the backend's call made without the hub lock when it can
/// (`LiveSource::apps`, `app_infos`; on Linux each app is asked its name, which a hung app does not answer), the policies and the audit line
/// under it.
pub fn apps_shared<P: Platform, T>(
    hub: &std::sync::Mutex<Hub<P>>,
    sid: &str,
    infos: bool,
    setup: impl FnOnce(&mut Hub<P>),
    done: impl FnOnce(&mut Hub<P>, Result<AppsAnswer, ErrorCode>) -> T,
) -> T {
    use crate::lockhold::{hold, path};
    let mut h = hold(hub, path::APPS_DECIDE);
    setup(&mut h);
    let src = match h.apps_start(sid) {
        Err(e) => return done(&mut h, Err(e)),
        Ok(None) => { // the backend lists under the lock: one hold, as always
            h.relabel(path::APPS_WHOLE);
            let r = if infos { h.app_infos(sid).map(AppsAnswer::Infos) } else { h.apps(sid).map(AppsAnswer::Names) };
            return done(&mut h, r);
        }
        Ok(Some(src)) => src,
    };
    drop(h);
    // why a listing was unavailable is asked on the thread that made the call
    let detail = |unavailable: bool| if unavailable { src.unavailable_detail("") } else { None };
    if infos {
        let listed = src.app_infos();
        let why = detail(matches!(listed, Err(ErrorCode::Unavailable)));
        let mut h = hold(hub, path::APPS_RECORD);
        let r = h.app_infos_finish(sid, listed, why).map(AppsAnswer::Infos);
        done(&mut h, r)
    } else {
        let listed = src.apps();
        let why = detail(matches!(listed, Err(ErrorCode::Unavailable)));
        let mut h = hold(hub, path::APPS_RECORD);
        let r = h.apps_finish(sid, listed, why).map(AppsAnswer::Names);
        done(&mut h, r)
    }
}

/// A watch on a hub shared between threads (F5): both policies under the hub lock, the watch started without it when the backend can
/// (`LiveSource::subscribe`: the macOS observer waits up to 5 s for a hung app), recorded under it again.
pub fn subscribe_shared<P: Platform, T>(
    hub: &std::sync::Mutex<Hub<P>>,
    sid: &str,
    app: &str,
    sink: EventSink,
    setup: impl FnOnce(&mut Hub<P>),
    done: impl FnOnce(&mut Hub<P>, Result<Subscription, ErrorCode>) -> T,
) -> T {
    use crate::lockhold::{hold, path};
    let mut h = hold(hub, path::SUBSCRIBE_DECIDE);
    setup(&mut h);
    let sink = h.revocable(sid, app, sink);
    let src = match h.subscribe_start(sid, app) {
        Err(r) => return done(&mut h, r),
        Ok(None) => { h.relabel(path::SUBSCRIBE_WHOLE); let r = h.engine.platform.subscribe(app, sink); let r = h.subscribe_finish(sid, app, r, None); return done(&mut h, r); }
        Ok(Some(src)) => src,
    };
    drop(h);
    src.scope(sid);
    let started = src.subscribe(app, sink);
    let why = if matches!(started, Err(ErrorCode::Unavailable)) { src.unavailable_detail(app) } else { None };
    let mut h = hold(hub, path::SUBSCRIBE_RECORD);
    // a watch started for a session that closed meanwhile is stopped, but after the lock is let go: stopping one can wait for the
    // platform (macOS joins the observer's thread)
    let (started, orphan) = match started {
        Ok(g) if h.session(sid).is_err() => (Err(ErrorCode::NoSession), Some(g)),
        r => (r, None),
    };
    let r = h.subscribe_finish(sid, app, started, why);
    let out = done(&mut h, r);
    drop(h);
    drop(orphan);
    out
}

/// A plan on a hub shared between threads (F5): what it is going to read of the app is read first without the hub lock (`plan_prefetch`),
/// then the plan is judged under it with those reads while they are fresh, as an action's decision is. A plan that had to wait for the hub
/// lock reads for itself, under it.
pub fn plan_shared<P: Platform, T>(
    hub: &std::sync::Mutex<Hub<P>>,
    sid: &str,
    app: &str,
    action: &Action,
    setup: impl FnOnce(&mut Hub<P>),
    done: impl FnOnce(&mut Hub<P>, Result<Plan, ErrorCode>) -> T,
) -> T {
    use crate::lockhold::{hold, hold_noting_wait, path};
    let plan = hold(hub, path::PLAN_QUEUE).plan_prefetch(sid, app, action);
    let prefetched = plan.map(|p| p.fetch()); // a hung app holds up this thread and nobody else
    let (mut h, contended) = hold_noting_wait(hub, path::PLAN_DECIDE);
    setup(&mut h);
    let r = h.plan_with(sid, app, action, prefetched.filter(|_| !contended));
    done(&mut h, r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FakePlatform, ManualClock, MemoryLog};

    fn append(id: &str, t: &str) -> Action { Action::AppendText(ElementId(id.into()), t.into()) }

    fn hub() -> (Hub<FakePlatform>, ManualClock, MemoryLog) {
        hub_with(Policy::deny(vec![]))
    }

    fn hub_with(daemon_policy: Policy) -> (Hub<FakePlatform>, ManualClock, MemoryLog) {
        let clock = ManualClock::new(1_000_000);
        let log = MemoryLog::new();
        let h = Hub::new(
            Engine::new(FakePlatform::new("TextEdit"), daemon_policy),
            Box::new(clock.clone()),
            Box::new(log.clone()),
        );
        (h, clock, log)
    }

    fn open(h: &mut Hub<FakePlatform>, name: &str) -> String {
        h.open_session(name, Policy::deny(vec![])).unwrap()
    }

    // --- app fingerprints: through the daemon, each session is told for itself and only for apps its own policy allows
    #[test]
    fn app_hints_follow_each_sessions_own_policy_and_are_told_per_session() {
        let (mut h, _, _) = hub();
        h.engine.platform.shipped_app_hints = true;
        let a = open(&mut h, "a");
        let b = open(&mut h, "b");
        let blocked = h.open_session("blocked", Policy::deny(vec!["TextEdit".into()])).unwrap();
        let note = |h: &mut Hub<FakePlatform>, who: &str| match h.tree_read(who, "TextEdit", false, None) {
            Ok(TreeRead::Full { tree, .. }) => Ok(tree.note),
            other => Err(other.map(|_| ())),
        };
        let shipped = "hint: cmd shortcuts need it in front; no scroll_to_visible/increment on some controls";
        assert_eq!(note(&mut h, &a), Ok(Some(shipped.to_string())));
        assert_eq!(note(&mut h, &a), Ok(None), "told once");
        assert_eq!(note(&mut h, &b), Ok(Some(shipped.to_string())), "b is told for itself");
        // the session whose policy blocks the app gets the refusal and nothing about the app
        assert_eq!(note(&mut h, &blocked), Err(Err(ErrorCode::PolicyBlocked)));
    }

    #[test]
    fn calls_need_a_session() {
        let (mut h, _, _) = hub();
        assert_eq!(h.tree("nope", "TextEdit").unwrap_err(), ErrorCode::NoSession);
        assert_eq!(h.act("nope", "TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::NoSession);
        assert_eq!(h.lease("nope", "TextEdit", None).unwrap_err(), ErrorCode::NoSession);
        assert_eq!(h.metrics("nope").unwrap_err(), ErrorCode::NoSession);
    }

    #[test]
    fn acting_needs_the_lease() {
        let (mut h, _, _) = hub();
        let a = open(&mut h, "a");
        assert_eq!(h.act(&a, "TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::NoLease);
        h.lease(&a, "TextEdit", None).unwrap();
        assert!(h.act(&a, "TextEdit", &append("0.1", "x")).unwrap().verified);
    }

    #[test]
    fn two_sessions_cannot_hold_the_same_app() {
        let (mut h, _, _) = hub();
        let (a, b) = (open(&mut h, "a"), open(&mut h, "b"));
        h.lease(&a, "TextEdit", None).unwrap();
        assert_eq!(h.lease(&b, "TextEdit", None).unwrap_err(), ErrorCode::Locked);
        assert_eq!(h.act(&b, "TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::NoLease);
        assert_eq!(h.lease_holder("TextEdit"), Some(a.clone()));
        // reads do not need the lease
        assert!(h.tree(&b, "TextEdit").is_ok());
        // the owner can renew
        assert!(h.lease(&a, "TextEdit", None).is_ok());
    }

    #[test]
    fn leases_expire_and_can_be_taken_over() {
        let (mut h, clock, _) = hub();
        let (a, b) = (open(&mut h, "a"), open(&mut h, "b"));
        h.lease(&a, "TextEdit", Some(5_000)).unwrap();
        clock.advance(4_999);
        assert_eq!(h.lease(&b, "TextEdit", None).unwrap_err(), ErrorCode::Locked);
        clock.advance(1);
        assert_eq!(h.lease_holder("TextEdit"), None);
        h.lease(&b, "TextEdit", None).unwrap();
        // a's lease is gone for good
        assert_eq!(h.act(&a, "TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::NoLease);
        assert!(h.act(&b, "TextEdit", &append("0.1", "x")).is_ok());
    }

    #[test]
    fn activity_renews_the_lease() {
        let (mut h, clock, _) = hub();
        let a = open(&mut h, "a");
        h.lease(&a, "TextEdit", Some(MIN_LEASE_MS)).unwrap();
        clock.advance(900);
        h.act(&a, "TextEdit", &append("0.1", "x")).unwrap(); // renews to the default 30 s
        clock.advance(5_000);
        assert!(h.act(&a, "TextEdit", &append("0.1", "y")).is_ok());
    }

    #[test]
    fn a_long_lease_is_not_cut_short_by_the_first_action() {
        let (mut h, clock, _) = hub();
        let a = open(&mut h, "a");
        let granted = h.lease(&a, "TextEdit", Some(10 * 60_000)).unwrap();
        assert_eq!(granted, 10 * 60_000);
        h.act(&a, "TextEdit", &append("0.1", "x")).unwrap();
        clock.advance(5 * 60_000); // far beyond the 30 s default
        assert!(h.act(&a, "TextEdit", &append("0.1", "y")).is_ok(), "the 10-minute lease is still held");
    }

    #[test]
    fn a_sessions_focus_note_follows_that_sessions_policy_and_is_not_shown_to_other_sessions() {
        use crate::FocusEvent;
        let (mut h, _, _) = hub();
        let a = h.open_session("a", Policy::deny(vec!["Zen".into()])).unwrap();
        let b = h.open_session("b", Policy::deny(vec![])).unwrap();
        h.lease(&a, "TextEdit", None).unwrap();
        h.act(&a, "TextEdit", &append("0.1", "x")).unwrap(); // action 1, by a
        h.platform().queue_focus_event(FocusEvent::Stolen { seq: 1, app: "TextEdit".into(), from: "Notes [pid 5]".into(), to: "Zen [pid 9]".into(), after_ms: 90 });
        // b cannot take a's lease, but it can ask about its own: nothing of a's is in what b is told
        assert_eq!(h.metrics(&b).unwrap().focus_steals, 1, "counted for the daemon");
        h.release(&a, "TextEdit").unwrap();
        h.lease(&b, "TextEdit", None).unwrap();
        let ob = h.act(&b, "TextEdit", &append("0.1", "y")).unwrap();
        assert!(!ob.summary.contains("[focus:"), "{}", ob.summary);
        h.release(&b, "TextEdit").unwrap();
        h.lease(&a, "TextEdit", None).unwrap();
        let oa = h.act(&a, "TextEdit", &append("0.1", "z")).unwrap();
        assert!(oa.summary.contains("another app came to the front 90 ms after the previous action (it had been Notes)"), "{}", oa.summary);
        assert!(!oa.summary.contains("Zen"), "{}", oa.summary);
    }

    #[test]
    fn a_stop_refuses_every_session_audits_it_and_only_the_person_resumes() {
        let (mut h, _, log) = hub();
        let (a, b) = (open(&mut h, "a"), open(&mut h, "b"));
        h.lease(&a, "TextEdit", None).unwrap();
        h.platform().press_escape_twice();
        assert_eq!(h.act(&a, "TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::Stopped);
        assert!(h.tree(&b, "TextEdit").is_ok(), "reads still work for everyone");
        assert!(h.diagnostics(&b).unwrap().iter().any(|c| c.name == "user stop" && !c.ok));
        assert!(log.records().iter().any(|r| r.event == "act" && r.result == "stopped"), "the refusal is in the log");
        h.resume_by_person();
        assert!(h.act(&a, "TextEdit", &append("0.1", "x")).is_ok());
        let r = log.records().into_iter().find(|r| r.event == "resume").expect("resume is audited");
        assert_eq!((r.session.as_str(), r.detail.as_deref()), ("person", Some("was_stopped=true")));
        assert_eq!(h.metrics(&a).unwrap().resumes, 1);
    }

    #[test]
    fn a_budget_is_per_session_and_the_audit_log_records_why_a_call_was_refused() {
        let clock = ManualClock::new(1_000_000);
        let log = MemoryLog::new();
        let engine = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]))
            .with_budgets(crate::Budgets { actions_per_minute: Some(1), ..Default::default() }).with_clock(Box::new(clock.clone()));
        let mut h = Hub::new(engine, Box::new(clock.clone()), Box::new(log.clone()));
        let (a, b) = (open(&mut h, "a"), open(&mut h, "b"));
        h.lease(&a, "TextEdit", None).unwrap();
        h.act(&a, "TextEdit", &append("0.1", "x")).unwrap();
        assert_eq!(h.act(&a, "TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::RateLimited);
        let why = h.take_detail().unwrap();
        assert!(why.contains("retry after 60000 ms"), "{why}");
        assert_eq!(h.take_detail(), None);
        let rec = log.records().into_iter().rev().find(|r| r.event == "act").unwrap();
        assert_eq!(rec.result, "rate_limited");
        assert!(rec.detail.unwrap().contains("retry after 60000 ms"));
        // b is a different session with its own allowance
        h.release(&a, "TextEdit").unwrap();
        h.lease(&b, "TextEdit", None).unwrap();
        assert!(h.act(&b, "TextEdit", &append("0.1", "y")).is_ok());
    }

    #[test]
    fn the_risky_gate_refusal_is_audited_with_the_rule_and_carries_a_detail() {
        let clock = ManualClock::new(1_000_000);
        let log = MemoryLog::new();
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![Node::new("", "AXButton").with_title("Delete all")])]);
        t.assign_ids();
        let engine = Engine::new(FakePlatform::with_tree("TextEdit", t), Policy::deny(vec![])).with_risky(crate::RiskyMode::Deny);
        let mut h = Hub::new(engine, Box::new(clock), Box::new(log.clone()));
        let a = open(&mut h, "a");
        h.lease(&a, "TextEdit", None).unwrap();
        assert_eq!(h.act(&a, "TextEdit", &Action::Click(ElementId("0.0".into()))).unwrap_err(), ErrorCode::RiskyBlocked);
        assert!(h.take_detail().unwrap().contains("\"delete\""));
        let rec = log.records().into_iter().rev().find(|r| r.event == "act").unwrap();
        assert_eq!(rec.result, "risky_blocked");
        assert!(rec.detail.unwrap().contains("\"Delete all\""));
    }

    #[test]
    fn ttl_is_clamped() {
        let (mut h, _, _) = hub();
        let a = open(&mut h, "a");
        assert_eq!(h.lease(&a, "TextEdit", Some(1)).unwrap(), MIN_LEASE_MS);
        assert_eq!(h.lease(&a, "TextEdit", Some(u64::MAX)).unwrap(), MAX_LEASE_MS);
    }

    #[test]
    fn closing_a_session_frees_its_leases() {
        let (mut h, _, _) = hub();
        let (a, b) = (open(&mut h, "a"), open(&mut h, "b"));
        h.lease(&a, "TextEdit", None).unwrap();
        h.close_session(&a);
        h.close_session(&a); // idempotent
        assert!(h.lease(&b, "TextEdit", None).is_ok());
        assert_eq!(h.tree(&a, "TextEdit").unwrap_err(), ErrorCode::NoSession);
    }

    #[test]
    fn release_only_works_for_the_owner() {
        let (mut h, _, _) = hub();
        let (a, b) = (open(&mut h, "a"), open(&mut h, "b"));
        h.lease(&a, "TextEdit", None).unwrap();
        assert_eq!(h.release(&b, "TextEdit").unwrap_err(), ErrorCode::NoLease);
        h.release(&a, "TextEdit").unwrap();
        assert!(h.lease(&b, "TextEdit", None).is_ok());
    }

    #[test]
    fn session_policy_can_only_narrow() {
        let (mut h, _, _) = hub_with(Policy::deny(vec!["Mail".into()]));
        // session tries to allow Mail; the daemon still denies it
        let s = h.open_session("wide", Policy::allow_only(vec!["Mail".into(), "TextEdit".into()])).unwrap();
        assert_eq!(h.tree(&s, "Mail").unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(h.tree(&s, "TextEdit").is_ok());
        // a narrower session cannot touch what the daemon allows
        let n = h.open_session("narrow", Policy::allow_only(vec!["Notes".into()])).unwrap();
        assert_eq!(h.tree(&n, "TextEdit").unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(h.lease(&n, "TextEdit", None).unwrap_err(), ErrorCode::PolicyBlocked);
    }

    #[test]
    fn audit_records_everything_and_never_the_text() {
        let (mut h, _, log) = hub();
        let a = open(&mut h, "agent-1");
        h.lease(&a, "TextEdit", None).unwrap();
        h.act(&a, "TextEdit", &append("0.1", "hunter2")).unwrap();
        h.tree(&a, "Nope").unwrap_err();
        h.close_session(&a);
        let r = log.records();
        let events: Vec<_> = r.iter().map(|x| x.event.as_str()).collect();
        assert_eq!(
            events,
            ["session.open", "lease.acquire", "act.request", "act", "tree", "session.close"]
        );
        assert_eq!(r.iter().map(|x| x.seq).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
        assert_eq!(r[3].detail.as_deref(), Some("append_text 0.1 (7 chars)"));
        assert_eq!(r[4].result, "not_found");
        assert!(!format!("{r:?}").contains("hunter2"));
    }

    #[test]
    fn a_key_is_audited_by_name_but_text_sent_as_a_key_is_not() {
        let (mut h, _, log) = hub();
        let a = open(&mut h, "agent-1");
        h.lease(&a, "TextEdit", None).unwrap();
        for k in ["cmd+a", "Return", "h", "hunter2", "correct horse battery staple"] {
            let _ = h.act(&a, "TextEdit", &Action::Key(k.into()));
        }
        let d: Vec<String> = log.records().iter().filter(|r| r.event == "act").filter_map(|r| r.detail.clone()).collect();
        assert_eq!(d, ["key cmd+a", "key Return", "key (1 char)", "key (7 chars)", "key (28 chars)"]);
        assert!(!format!("{:?}", log.records()).contains("hunter2"));
    }

    #[test]
    fn if_the_log_cannot_record_intent_the_action_does_not_run() {
        let (mut h, _, log) = hub();
        let a = open(&mut h, "a");
        h.lease(&a, "TextEdit", None).unwrap();
        log.set_failing(true);
        assert_eq!(h.act(&a, "TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::Unavailable);
        log.set_failing(false);
        assert_eq!(h.tree(&a, "TextEdit").unwrap().find_by_id("0.1").unwrap().value.as_deref(), Some(""));
        assert_eq!(h.metrics(&a).unwrap().actions, 0);
    }

    #[test]
    fn opening_a_session_fails_closed_without_a_log() {
        let (mut h, _, log) = hub();
        log.set_failing(true);
        assert_eq!(h.open_session("a", Policy::deny(vec![])).unwrap_err(), ErrorCode::Unavailable);
    }

    #[test]
    fn late_log_failures_are_counted_not_hidden() {
        let (mut h, _, log) = hub();
        let a = open(&mut h, "a");
        log.set_failing(true);
        let _ = h.tree(&a, "TextEdit"); // the read works; recording it fails
        log.set_failing(false);
        assert_eq!(h.metrics(&a).unwrap().audit_failures, 1);
    }

    /// A sink whose hash chain was found broken at open.
    struct BrokenChain(MemoryLog);
    impl AuditSink for BrokenChain {
        fn append(&mut self, e: NewEntry) -> Result<u64, ErrorCode> { self.0.append(e) }
        fn chain_break(&self) -> Option<String> { Some("broken at line 7".into()) }
    }

    #[test]
    fn a_broken_audit_chain_shows_in_doctor_and_metrics_but_does_not_stop_anything() {
        let (mut h, _c, _l) = hub();
        let a = open(&mut h, "a");
        assert!(h.diagnostics(&a).unwrap().iter().any(|c| c.name == "audit chain" && c.ok && c.detail == "intact"));
        assert!(!h.metrics(&a).unwrap().audit_chain_broken);

        let mut h = Hub::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])), Box::new(ManualClock::new(1)), Box::new(BrokenChain(MemoryLog::new())));
        let a = open(&mut h, "a");
        let checks = h.diagnostics(&a).unwrap();
        let c = checks.iter().find(|c| c.name == "audit chain").unwrap();
        assert!(!c.ok && c.detail == "broken at line 7");
        assert!(h.metrics(&a).unwrap().audit_chain_broken);
        assert!(h.tree(&a, "TextEdit").is_ok(), "reporting only: the daemon keeps working");
    }

    #[test]
    fn apps_respects_both_policies_is_audited_and_counts_no_blocks() {
        let (mut h, _, log) = hub_with(Policy::deny(vec!["Mail".into()]));
        let a = open(&mut h, "a");
        assert_eq!(h.apps(&a).unwrap(), ["TextEdit"]);
        let b = h.open_session("b", Policy::deny(vec!["TextEdit".into()])).unwrap();
        assert!(h.apps(&b).unwrap().is_empty(), "this session may not touch the only app");
        assert_eq!(h.apps("nope").unwrap_err(), ErrorCode::NoSession);
        assert_eq!(h.metrics(&a).unwrap().policy_blocks, 0);
        assert!(log.records().iter().any(|x| x.event == "apps" && x.result == "ok"));
    }

    #[test]
    fn subscribe_is_policy_checked_audited_and_needs_no_lease() {
        use crate::{Event, EventKind};
        use std::sync::{Arc, Mutex};
        let (mut h, _, log) = hub_with(Policy::deny(vec!["Mail".into()]));
        let bus = h.platform().bus();
        let a = open(&mut h, "a");
        let seen = Arc::new(Mutex::new(vec![]));
        let s2 = Arc::clone(&seen);
        let sub = h.subscribe(&a, "TextEdit", Arc::new(move |e| s2.lock().unwrap().push(e))).unwrap();
        bus.emit(Event::new("TextEdit", EventKind::TitleChanged).with_title("x"));
        assert_eq!(seen.lock().unwrap().len(), 1);
        drop(sub);
        bus.emit(Event::new("TextEdit", EventKind::TitleChanged));
        assert_eq!(seen.lock().unwrap().len(), 1, "no delivery after unsubscribe");

        let sink: EventSink = Arc::new(|_| {});
        assert_eq!(h.subscribe(&a, "Mail", Arc::clone(&sink)).err(), Some(ErrorCode::PolicyBlocked));
        assert_eq!(h.subscribe("nope", "TextEdit", Arc::clone(&sink)).err(), Some(ErrorCode::NoSession));
        let r = log.records();
        assert!(r.iter().any(|x| x.event == "subscribe" && x.result == "ok"));
        assert!(r.iter().any(|x| x.event == "subscribe" && x.result == "policy_blocked"));
    }

    #[test]
    fn a_plan_is_a_read_with_the_acts_checks_and_changes_nothing() {
        use crate::PlanVerdict;
        let (mut h, _, log) = hub();
        let (a, b) = (open(&mut h, "a"), open(&mut h, "b"));
        let set = |t: &str| Action::SetValue(ElementId("0.1".into()), t.into());
        // no lease is needed to plan, and it says so
        let p = h.plan(&a, "TextEdit", &set("secret words")).unwrap();
        assert_eq!(p.verdict, PlanVerdict::Would);
        assert!(p.notes.iter().any(|n| n.contains("holds no lease")), "{p:?}");
        assert_eq!(h.platform().tree("TextEdit").unwrap().find_by_id("0.1").unwrap().value.clone().unwrap_or_default(), "", "nothing was written");
        // another session's lease is a refusal, as it would be for the act
        h.lease(&b, "TextEdit", None).unwrap();
        let p = h.plan(&a, "TextEdit", &set("x")).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("locked")));
        assert_eq!(h.act(&a, "TextEdit", &set("x")).unwrap_err(), ErrorCode::NoLease);
        // the holder sees no lease note
        let p = h.plan(&b, "TextEdit", &set("x")).unwrap();
        assert!(p.notes.is_empty());
        // a session needs to exist
        assert_eq!(h.plan("nope", "TextEdit", &set("x")).unwrap_err(), ErrorCode::NoSession);
        // audited as `plan`, never with the text
        let r = log.records();
        let plans: Vec<_> = r.iter().filter(|x| x.event == "plan").collect();
        assert_eq!(plans.len(), 3);
        assert!(plans.iter().all(|x| !x.detail.clone().unwrap_or_default().contains("secret")));
        assert!(plans[0].detail.as_deref().unwrap().starts_with("set_value 0.1 (12 chars)"));
        assert!(!r.iter().any(|x| x.event == "act.request"), "no intent was written: nothing acted");
    }

    #[test]
    fn a_session_policy_applies_to_a_plan_as_to_an_act() {
        use crate::PlanVerdict;
        let (mut h, _, _) = hub();
        let a = h.open_session("a", Policy::deny(vec!["TextEdit".into()])).unwrap();
        let p = h.plan(&a, "TextEdit", &Action::Activate).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("policy_blocked")));
    }

    #[test]
    fn menu_and_undo_are_acts_that_need_the_lease_and_are_audited_without_the_values() {
        let (mut h, _, log) = hub();
        let a = open(&mut h, "a");
        let m = Action::Menu { path: vec!["File".into(), "Save".into()] };
        assert_eq!(h.act(&a, "TextEdit", &m).unwrap_err(), ErrorCode::NoLease);
        assert_eq!(h.act(&a, "TextEdit", &Action::Undo).unwrap_err(), ErrorCode::NoLease);
        h.lease(&a, "TextEdit", None).unwrap();
        h.act(&a, "TextEdit", &Action::SetValue(ElementId("0.1".into()), "private text".into())).unwrap();
        h.act(&a, "TextEdit", &Action::Undo).unwrap();
        assert_eq!(h.act(&a, "TextEdit", &m).unwrap_err(), ErrorCode::NotFound, "the fake has no menus");
        let details: Vec<String> = log.records().iter().filter(|x| x.event == "act").filter_map(|x| x.detail.clone()).collect();
        assert!(details.contains(&"undo".to_string()) && details.contains(&"menu File > Save".to_string()), "{details:?}");
        assert!(!details.iter().any(|d| d.contains("private")));
    }

    #[test]
    fn a_menu_list_is_a_read_that_follows_both_policies_and_is_audited() {
        use crate::fake::FakeMenu;
        use crate::{Capability, CapResult};
        let clock = ManualClock::new(1_000_000);
        let log = MemoryLog::new();
        let p = FakePlatform::new("TextEdit").with_menus(vec![FakeMenu::menu("File", vec![FakeMenu::item("Save")])]);
        let mut h = Hub::new(Engine::new(p, Policy::deny(vec![])), Box::new(clock), Box::new(log.clone()));
        let a = h.open_session("a", Policy::deny(vec![])).unwrap();
        let blocked = h.open_session("b", Policy::deny(vec!["TextEdit".into()])).unwrap();
        let req = Capability::MenuList { app: "TextEdit".into(), path: vec!["File".into()] };
        assert!(matches!(h.capability(&a, &req), Ok(CapResult::Menu { items, .. }) if items.len() == 1), "no lease needed");
        assert_eq!(h.capability(&blocked, &req).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(log.records().iter().any(|x| x.event == "capability" && x.detail.as_deref() == Some("menu_list File") && x.result == "ok"));
    }

    #[test]
    fn session_count_is_capped() {
        let (mut h, _, _) = hub();
        for i in 0..MAX_SESSIONS { h.open_session(&format!("s{i}"), Policy::deny(vec![])).unwrap(); }
        assert_eq!(h.open_session("one-too-many", Policy::deny(vec![])).unwrap_err(), ErrorCode::Unavailable);
    }

    // ---- sessions next to the newer features (added by the integration review) ----

    #[test]
    fn one_sessions_undo_cannot_reach_anothers_change_and_a_closed_session_leaves_none() {
        let (mut h, _, _) = hub();
        let (a, b) = (open(&mut h, "a"), open(&mut h, "b"));
        h.lease(&a, "TextEdit", None).unwrap();
        h.act(&a, "TextEdit", &append("0.1", "mine")).unwrap();
        h.release(&a, "TextEdit").unwrap();
        h.lease(&b, "TextEdit", None).unwrap();
        assert_eq!(h.act(&b, "TextEdit", &Action::Undo).unwrap_err(), ErrorCode::NotFound, "b has changed nothing in this app");
        assert_eq!(h.tree(&b, "TextEdit").unwrap().find_by_id("0.1").unwrap().value.as_deref(), Some("mine"));
        h.release(&b, "TextEdit").unwrap();
        h.lease(&a, "TextEdit", None).unwrap();
        assert!(h.act(&a, "TextEdit", &Action::Undo).is_ok(), "a's own change is still a's to undo");
        // a session that closes takes its undo stack with it: a new one under the same name starts empty
        h.act(&a, "TextEdit", &append("0.1", "again")).unwrap();
        h.close_session(&a);
        let a2 = open(&mut h, "a");
        h.lease(&a2, "TextEdit", None).unwrap();
        assert_eq!(h.act(&a2, "TextEdit", &Action::Undo).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn a_launch_that_turns_out_to_be_an_app_the_session_may_not_use_is_refused_by_the_session_policy() {
        let p = FakePlatform::new("Visual Studio Code").with_launch_alias("Code");
        let mut h = Hub::new(Engine::new(p, Policy::deny(vec![])), Box::new(ManualClock::new(1_000_000)), Box::new(MemoryLog::new()));
        let a = h.open_session("a", Policy::deny(vec!["Code".into()])).unwrap();
        h.lease(&a, "Visual Studio Code", None).unwrap();
        assert_eq!(h.act(&a, "Visual Studio Code", &Action::Launch { activate: false }).unwrap_err(), ErrorCode::PolicyBlocked);
        // and the name it now answers to is refused for everything after
        assert_eq!(h.tree(&a, "Visual Studio Code").unwrap_err(), ErrorCode::PolicyBlocked);
    }

    #[test]
    fn a_read_budget_is_per_session_on_every_read_path_and_the_dry_run_is_one_of_them() {
        use crate::{Budgets, Capability};
        let clock = ManualClock::new(1_000_000);
        let engine = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]))
            .with_budgets(Budgets { read_bytes_per_minute: Some(10), ..Default::default() }).with_clock(Box::new(clock.clone()));
        let mut h = Hub::new(engine, Box::new(clock), Box::new(MemoryLog::new()));
        let (a, b) = (open(&mut h, "a"), open(&mut h, "b"));
        let shot = Capability::Screenshot { app: "TextEdit".into(), max_side: None };
        let click = Action::Click(ElementId("0.0".into()));
        // a goes into debt by a versioned read, and is then refused on each other way to read
        h.tree_read(&a, "TextEdit", false, None).unwrap();
        assert_eq!(h.tree_view(&a, "TextEdit", false).unwrap_err(), ErrorCode::RateLimited);
        assert_eq!(h.tree_read(&a, "TextEdit", false, None).unwrap_err(), ErrorCode::RateLimited);
        assert_eq!(h.plan(&a, "TextEdit", &click).unwrap_err(), ErrorCode::RateLimited);
        assert_eq!(h.capability(&a, &shot).unwrap_err(), ErrorCode::RateLimited);
        // others are untouched on all of them (each read puts its own session in debt, so one session each)
        let (b2, b3) = (open(&mut h, "b2"), open(&mut h, "b3"));
        assert!(h.plan(&b, "TextEdit", &click).is_ok(), "b's dry run is its own read");
        assert!(h.capability(&b2, &shot).is_ok());
        assert!(h.tree_read(&b3, "TextEdit", false, None).is_ok());
    }

    #[test]
    fn a_dry_run_is_audited_as_a_plan_and_never_as_an_act_even_when_it_is_refused() {
        let log = MemoryLog::new();
        let engine = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])).with_risky(crate::RiskyMode::Deny);
        let mut h = Hub::new(engine, Box::new(ManualClock::new(1_000_000)), Box::new(log.clone()));
        let a = open(&mut h, "a");
        h.platform().press_escape_twice();
        let p = h.plan(&a, "TextEdit", &append("0.1", "private text")).unwrap();
        assert_eq!(p.code.as_deref(), Some("stopped"));
        let recs = log.records();
        assert!(recs.iter().any(|r| r.event == "plan" && r.result == "ok"));
        assert!(!recs.iter().any(|r| r.event == "act" || r.event == "act.request"), "a forecast is not an act");
        assert!(!recs.iter().any(|r| r.detail.as_deref().is_some_and(|d| d.contains("private"))), "never the text");
    }
}
