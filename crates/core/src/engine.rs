use crate::policy::SiteAsk;
use crate::caps::{Cap, Decision};
use crate::approvals::{self, ApprovalEvent, ApprovalNotice, ApprovalView, Approvals, Draft, Query, Resolution};
use crate::menu::{self, Goal, MenuError};
use crate::plan::{self, Facts, Heal};
use crate::undo::{self, Refusal, Stacks};
use crate::views::Views;
use crate::guards::Guards;
use crate::shadow::action_verb;
use crate::{ocr, Bounds, quote, shown, AppNames, Cross, ReadEffect, ShadowConfig, ShadowHit, Source, TaintConfig, TaintMode};
use crate::{ForegroundRule, risky_node, RiskyHit, Action, AnchorError, Fingerprints, Lesson, Pointer, Spot, Api, Base, Budgets, CapResult, Capability, Check, Clock, ClipboardMode, ElementId, ErrorCode, Event, EventSink, FocusEvent, Metrics, Node, Outcome, PixelProvider, Plan, Platform, Policy, Recv, Refusal as BudgetRefusal, RiskyMode, SessionBudget, SettleConfig, SettleReport, Settler, Subscription, SystemClock, TreeRead, UndoRecord, EVENT_BUFFER};
// ---- r4.5 secrets ----
use crate::secrets::{binding_allows, seal_outcome, valid_secret_name, Secret, Secrets};
// ---- end r4.5 secrets ----
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Wraps a `Platform` with policy, timing, focus-steal detection and metrics.
/// Every read and action goes through here, so the counters are honest.
/// A call about an app, as the engine tells its activity hook: it starts, then it ends (with the code if it was refused or failed).
/// The app is named as the caller gave it, so a hook that shows it must treat it as untrusted text.
///
/// `Pointer` is a pointer action that went out to the app at a screen point (points, top-left origin, the space the pointer tools
/// take), so the agent's pointer can be shown where it landed: only `click_at`, `hover`, `drag` (its start, then its end) and a
/// scroll at a point, only once every gate passed and the backend delivered it, never for `press`, `set_value` or another
/// accessibility action. It comes between the call's `Begin` and `End`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity<'a> { Begin(&'a str), End(&'a str, Option<ErrorCode>), Pointer { app: &'a str, x: i32, y: i32, kind: PointerKind } }

/// What a pointer action did at its point (see `Activity::Pointer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerKind { Move, Click, DoubleClick, Drag, Scroll }

impl PointerKind {
    /// The points a pointer action went to, in order, with what it did there. A spot named by an element id (its centre, found by
    /// the backend) has no point here and is left out: finding it would cost a read of the app just to draw a sign.
    pub fn points_of(p: &crate::Pointer) -> Vec<(i32, i32, PointerKind)> {
        use crate::{Pointer, Spot};
        let kind = match p {
            Pointer::Click { count, .. } if *count >= 2 => PointerKind::DoubleClick,
            Pointer::Click { .. } => PointerKind::Click,
            Pointer::Hover { .. } => PointerKind::Move,
            Pointer::Drag { .. } => PointerKind::Drag,
            Pointer::Scroll { .. } => PointerKind::Scroll,
        };
        p.spots().into_iter().filter_map(|s| match s { Spot::Point { x, y } => Some((*x, *y, kind)), _ => None }).collect()
    }
}

/// What `Engine::with_activity` takes. It runs on the calling thread inside every call, so it must return at once.
pub type ActivityHook = Box<dyn Fn(Activity<'_>) + Send>;

/// A read that passed its checks and waits for the platform's answer (see `Engine::read_begin`).
#[derive(Debug)]
pub struct ReadTicket {
    app: String,
    menus: bool,
    /// The pixel provider, when an empty tree is to be read from the app's pixels (F5: the read is made where the platform call is).
    pixels: Option<crate::PixelSource>,
    /// That read, made already (without the hub lock), for `read_finish` to use instead of making it.
    pixel_read: Option<crate::PixelAnswer>,
}

impl ReadTicket {
    pub fn app(&self) -> &str { &self.app }

    /// The empty-tree fallback of this read, made now, on this thread (no hub lock is needed): `None` when the platform's answer does not
    /// call for one (it failed, or the tree, cut to a dialog as `read_finish` will cut it, has something in it) or there is no provider.
    pub fn read_pixels_for(&self, fetched: &Result<Node, ErrorCode>) -> Option<crate::PixelAnswer> {
        let src = self.pixels.as_ref()?;
        let node = fetched.as_ref().ok()?;
        needs_pixels(node, self.menus).then(|| src.read(&self.app))
    }

    /// Hand `read_finish` the fallback read made by `read_pixels_for`.
    pub fn set_pixel_read(&mut self, read: Option<crate::PixelAnswer>) { self.pixel_read = read; }
    pub fn menus(&self) -> bool { self.menus }
}

/// An action that passed every check and waits for the platform's call (R5.5, F5). Made by `Engine::act_begin`; the call is made
/// by `act_run_here`, or, for a backend with a `LiveSource`, by the daemon without the hub lock; `Engine::act_finish` turns the
/// answer into the engine's own. It holds everything the second half needs, so no engine state has to survive the gap.
pub struct ActJob {
    app: String,
    action: Action,
    actor: String,
    actor_policy: Option<Policy>,
    actor_host: Vec<u32>,
    /// What the last refusal said so far, put back before the record half runs (other calls clear it in the gap).
    detail: Option<String>,
    warnings: Vec<String>,
    healed_from: Option<String>,
    anchored: Vec<String>,
    pixel_lines: Vec<String>,
    undoing: Option<UndoRecord>,
    /// The app that was in front, when this action brings its own app forward (`--foreground allow` or `ask`). The bring-forward
    /// itself is done by the call step (`act_run_here`, or the daemon's call without the hub lock), not by the decision.
    bring: Option<String>,
    /// What the rule was when the decision was made (the call step words its refusals with it).
    rule: ForegroundRule,
    /// The backend says the action only works with the app in front (so it shares the front with every other action that does).
    front_needed: bool,
    asked_before: bool,
    before: Option<String>,
    seq: u64,
    wants_front: bool,
    t0: Instant,
}

impl ActJob {
    pub fn app(&self) -> &str { &self.app }
    pub fn action(&self) -> &Action { &self.action }
    pub fn actor(&self) -> &str { &self.actor }

    pub fn host(&self) -> &[u32] { &self.actor_host }
    pub fn rule(&self) -> ForegroundRule { self.rule }

    /// What kind of platform call this action is, which decides what a backend must say yes to before it is made without the hub lock.
    pub fn call(&self) -> ActCall {
        match self.action {
            Action::Quit => ActCall::Quit,
            Action::TypeSecret { .. } => ActCall::Secret,
            _ => ActCall::Plain,
        }
    }

    /// Whether the action uses what every app shares: the front (it brings its app forward, is meant to put it in front, quits an
    /// app, or only works with its app in front). The daemon takes the front lane for these (`Lanes`, `FRONT_LANE`).
    pub fn uses_front(&self) -> bool { self.bring.is_some() || self.wants_front || self.front_needed || matches!(self.action, Action::Quit) }

    /// Whether this action brings its app forward before it acts (`--foreground allow`, or `ask` once approved).
    pub fn brings_forward(&self) -> bool { self.bring.is_some() }

    /// Say why the call was not made, for a decision that was taken and could not be carried out (the front was in use by another
    /// action, or a secret could not be loaded): what the record step reports as the last refusal's detail.
    pub fn set_detail(&mut self, d: Option<String>) { self.detail = d; }
}

/// The kinds of platform call an action ends in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActCall {
    /// `Platform::act`.
    Plain,
    /// `Platform::quit`, with the processes that run the session's client.
    Quit,
    /// `Platform::type_secret`, with a value the engine loads.
    Secret,
}

/// A `capability` that passed every check and waits for the platform's call (F5). Made by `Engine::capability_begin`; the call is
/// `capability_run_here`, or, for a backend with a `LiveSource` that says yes to it, the daemon's without the hub lock;
/// `capability_finish` turns the answer into the engine's own.
pub struct CapJob {
    req: Capability,
    presented: Option<String>,
    /// An `ask` rule held this request before it ran (it was approved): nothing found afterwards is asked about again.
    asked: bool,
    credentials_ticket: bool,
    warning: Option<String>,
    actor: String,
    /// What the last refusal said so far, put back before the record half runs.
    detail: Option<String>,
    /// An `ocr` request: the engine's pixel provider, or why the app cannot be read from its pixels (no provider, or an app the browser
    /// tools read). Decided with the rest; answered by the call step, as the read always was.
    pixels: Option<Result<crate::PixelSource, String>>,
}

impl CapJob {
    pub fn request(&self) -> &Capability { &self.req }

    /// Whether the call is a plain `Platform::capability` call. A text read from pixels (`ocr`) is the engine's own pixel provider
    /// instead (`is_pixel_read`), which is handed to the call step and may be made without the hub lock too (F5).
    pub fn is_platform_call(&self) -> bool { !matches!(self.req, Capability::Ocr { .. }) }

    /// Whether the call is a read of the app's pixels (`ocr`), made through the engine's pixel provider with `read_pixels`.
    pub fn is_pixel_read(&self) -> bool { matches!(self.req, Capability::Ocr { .. }) }

    /// The `ocr` read: on the calling thread, with no hub lock needed. `under_lock`: the caller holds the hub lock, so the read does not wait
    /// for another read of pixels (it is refused `unavailable` instead, see `PixelSource::try_read`).
    pub fn read_pixels(&self, under_lock: bool) -> CapRan {
        let app = self.req.app().unwrap_or("");
        match &self.pixels {
            Some(Ok(src)) => {
                let a = if under_lock { src.try_read(app) } else { src.read(app) };
                match a.result {
                    Ok(read) => CapRan { result: Ok(CapResult::Pixels { tree: ocr::region(read, |i| format!("o{i}")) }), detail: None, unlocked: !under_lock },
                    Err(code) => CapRan { result: Err(code), detail: a.why, unlocked: !under_lock },
                }
            }
            Some(Err(why)) => CapRan { result: Err(ErrorCode::Unsupported), detail: Some(why.clone()), unlocked: !under_lock },
            None => CapRan { result: Err(ErrorCode::Unsupported), detail: None, unlocked: !under_lock },
        }
    }
}

/// What the platform answered to a `capability`.
pub struct CapRan {
    pub result: Result<CapResult, ErrorCode>,
    /// Why the call failed, when the call step knows (the reason a backend kept for the thread that made it, or what the engine said
    /// while making the call itself): replaces what the decision had said.
    pub detail: Option<String>,
    /// The call was made without the hub lock.
    pub unlocked: bool,
}

/// What `Engine::capability_begin` decided.
#[allow(clippy::large_enum_variant)] // one short-lived value, moved once from the decision to the record
pub enum CapStart {
    /// Refused (or answered) without the platform: counted and explained already.
    Done(Result<CapResult, ErrorCode>),
    /// The checks passed: make the platform call, then `capability_finish`.
    Run(CapJob),
}

/// How long a read made without the hub lock stays good for the decision it was made for. A decision that starts later asks the
/// platform itself, as it always did.
const PREFETCH_MAX_AGE: Duration = Duration::from_millis(150);

/// What an action's decision will read, as `Engine::decide_reads` guesses it: the views of the tree (`true`: everything, menus
/// included; `false`: the compact view) and whether it lists the app's windows.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DecideReads {
    pub views: Vec<bool>,
    pub windows: bool,
    /// A pointer action aimed at text read from pixels: the decision reads the app's pixels again to find it.
    pub pixels: bool,
}

impl DecideReads {
    pub fn is_empty(&self) -> bool { self.views.is_empty() && !self.windows && !self.pixels }
}

/// The reads of one app made for one decision, without the hub lock, and when (`Engine::install_prefetch`). A result that is an
/// error is what the decision sees, as it would have from the platform itself.
pub struct Prefetch {
    pub app: String,
    pub taken: Instant,
    pub trees: Vec<(bool, Result<Node, ErrorCode>)>,
    pub windows: Option<Result<CapResult, ErrorCode>>,
    /// The read of the app's pixels, for a pointer action aimed at text read from them. Judged fresh by its own stamp, not `taken`.
    pub pixels: Option<crate::PixelAnswer>,
    /// What the hub noted of its own state when it planned these reads (which windows of the app were leased), so it can tell whether they
    /// still hold for what it checks with them.
    pub tag: u64,
    used: std::cell::Cell<u64>,
}

impl Prefetch {
    pub fn new(app: &str, trees: Vec<(bool, Result<Node, ErrorCode>)>, windows: Option<Result<CapResult, ErrorCode>>) -> Self {
        Self { app: app.to_string(), taken: Instant::now(), trees, windows, pixels: None, tag: 0, used: std::cell::Cell::new(0) }
    }

    /// The read of the app's pixels made with the others.
    pub fn with_pixels(mut self, read: Option<crate::PixelAnswer>) -> Self { self.pixels = read; self }

    /// The hub's note (see `tag`).
    pub fn with_tag(mut self, tag: u64) -> Self { self.tag = tag; self }
}

/// What the platform answered to an action, and how long it took.
pub struct ActRan {
    pub result: Result<Outcome, ErrorCode>,
    pub ms: u64,
    /// The call was made without the hub lock.
    pub unlocked: bool,
    /// Why the backend said `unavailable`, when it said so and could explain: read on the thread that made the call (a backend's
    /// note about its last failure may be per thread), so it reaches the record even when another thread writes it.
    pub detail: Option<String>,
    /// How bringing the app forward went and what it said (`--foreground allow` or `ask`), when the call step did it.
    pub bring: Option<(Result<(), ErrorCode>, Option<String>)>,
}

/// What `Engine::act_begin` decided.
#[allow(clippy::large_enum_variant)] // one short-lived value, moved once from the decision to the record: a box would only add an allocation per action
pub enum ActStart {
    /// Refused without the platform: counted and explained already.
    Done(Result<Outcome, ErrorCode>),
    /// The checks passed: make the platform call, then `act_finish`.
    Run(ActJob),
}

pub struct Engine<P: Platform> {
    pub platform: P,
    /// Told when a call about an app starts and ends, so a person can be shown that an app is being used (see `Activity`).
    activity: Option<ActivityHook>,
    pub policy: Policy,
    pub metrics: Metrics,
    /// Short names for the elements this engine's own caller has read (R2.9); an RPC client keeps its own.
    pub refs: crate::refs::RefTable,
    self_heal: bool,
    /// How long to wait after a press before looking at the frontmost app once more (0 = do not).
    focus_settle: Duration,
    /// Numbers actions, so the platform can say which one a focus event belongs to.
    act_seq: u64,
    /// Actions whose steal was already counted when the action returned (so a later event is not a second one).
    counted_steals: Vec<u64>,
    /// Which actor started each recent action, so a focus event is told to that actor and nobody else.
    seq_actor: Vec<(u64, String)>,
    /// Focus events not yet told: (the actor whose action they belong to, the event).
    focus_pending: Vec<(String, FocusEvent)>,
    /// The acting session's own policy (set by the daemon per call), applied to the names in a note.
    actor_policy: Option<Policy>,
    /// The processes the acting session's client is, by the kernel and by its own word (zoom and quit_app): their ancestors are never quit.
    actor_host: Vec<u32>,
    /// The acting session saw more processes on its socket than its list can hold: no quit is judged safe (see the hub).
    actor_host_saturated: bool,
    /// The last tree this engine served for each app: what an id was *supposed* to mean.
    served: HashMap<(String, String), (Node, bool)>,
    /// The page version (`Platform::page_epoch`) each served tree was read at, when the backend counts them.
    served_epoch: HashMap<(String, String), u64>,
    /// What each session was shown by versioned reads (`tree_read`), so a later read can be a delta.
    views: Views,
    /// Whose reads `served` keeps apart: the daemon sets this to the session before each call, so one
    /// session's read is never the reference for another's ids.
    actor: String,
    pixels: Option<crate::PixelSource>,
    clipboard: ClipboardMode,
    /// The value changes each session made, for `Action::Undo`.
    undo: Stacks,
    /// The person pressed Escape twice (or `stop` was called): actions are refused until `resume`.
    stopped: bool,
    risky: RiskyMode,
    budgets: Budgets,
    /// One budget per actor (session), made when it first acts or reads.
    budget_state: HashMap<String, SessionBudget>,
    clock: Box<dyn Clock>,
    /// What the last refusal can add to its error code (see `Api::error_detail`).
    last_detail: Option<String>,
    /// A recording is on: the last full read is kept so the hub can hand it to the recorder (a delta read does not hold the whole tree).
    keep_read: bool,
    last_read: Option<Node>,
    /// What this process has learned about how each app behaves, boiled down to a hint (see `fingerprint`).
    fingerprints: Fingerprints,
    /// Taint guard and shadow policy state (wave 2): see `taint` and `shadow`.
    guards: Guards,
    // ---- wave3/windows ----
    /// The windows each session was last shown for each app, by `list_windows`: what a window id was meant to
    /// name, for `window::resolve`.
    windows_served: HashMap<(String, String), Vec<crate::WindowInfo>>,
    // ---- end wave3/windows ----
    // ---- wave4/ocr ----
    /// The texts each session was last shown that were read from pixels (`AXPixelText`), by the id they were
    /// shown under: (text, where). What a pixel id was meant to name; the engine finds it again by this in a
    /// fresh read before a pointer action, never from the old position alone. Path ids are the fallback
    /// read's (replaced by the next read of that app); `o0`, `o1`, ... are the `ocr` tool's.
    pixel_seen: HashMap<(String, String), HashMap<String, SeenText>>,
    /// The pixel targets of the pointer action being run now (set by `act`, read by the risky gate).
    pixel_ctx: Option<PixelCtx>,
    // ---- end wave4/ocr ----
    // ---- r4.5 secrets ----
    secrets: Secrets,
    // ---- end r4.5 secrets ----
    // ---- r4.2 approvals ----
    /// Actions parked for a person, and what was decided about them.
    approvals: Approvals,
    /// Whether anyone is connected to decide a new request (set by the hub from its approver connections; a
    /// bare engine has none, so `ask` fails closed there).
    approver_present: bool,
    /// The approval id the agent says it is retrying with, for the next action only.
    presented_approval: Option<String>,
    /// The typed answer behind the last `approval_required`, once.
    last_approval: Option<ApprovalNotice>,
    /// Sites a session was asked about and approved a tab on (by session and host), so that being in such a tab is not asked
    /// about again; see `tab_guard`.
    approved_hosts: HashMap<(String, String), u64>,
    /// The last listing of a browser's tabs for each (session, app) and when it was taken, and how long one is reused.
    tab_cache: std::cell::RefCell<TabCache>,
    /// Reads of the app an action is about to decide on, made by the daemon without the hub lock just before (F5: the decision's own
    /// reads). The decision uses one instead of asking the platform while the hub lock is held; see `Prefetch`.
    prefetch: std::cell::RefCell<Option<Prefetch>>,
    tab_cache_ms: u64,
    /// The approval clock: the wall and monotonic readings of the last look, and what the clock said then.
    approval_clock: std::cell::Cell<Option<(u64, u64, u64)>>,
    // ---- end r4.2 approvals ----
    /// What a pointer action or a `cmd` chord on an app that is not in front does (see `ForegroundRule`).
    foreground_rule: ForegroundRule,
    /// What the policy file and its last reload were (R4.1), for `doctor`; `None` with no policy file.
    policy_note: Option<String>,
    /// Files the agent may not open or hand to an app: the policy file (R4.1), the secrets file, the audit log and its family, the
    /// recording folder (see `protect`).
    protected: crate::Protected,
    /// Each time an app was brought forward for one action, for the audit log (taken by the hub).
    brought_forward: Vec<BroughtForward>,
    /// Fallback read-call counter when `Platform::platform_calls` returns `None`.
    boundary_calls: crate::CallCounter,
}

/// An app brought forward for one action by `--foreground allow` or `ask`: one audit line of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BroughtForward {
    pub app: String,
    /// What it was brought forward for and what happened to the front afterwards.
    pub detail: String,
    /// `ok`, or the code the bring-forward failed with.
    pub result: String,
}

/// A browser's tabs as last listed, by session and app, with when (or why not).
type TabCache = HashMap<(String, String), (u64, Result<Vec<crate::TabInfo>, ErrorCode>)>;

/// What an element looked like when it was read: enough to find it again.
struct Expected {
    role: String,
    title: String,
    /// What is above it, root first. A look-alike in another window is not the element.
    above: Vec<Above>,
    /// Which one of the `count` look-alikes (same role, title and ancestors), in tree order.
    nth: usize,
    count: usize,
}

/// One ancestor, as much of it as says it is the same ancestor later. Its name is the page's stable name for it when the
/// page gave one (`Node::anchor`: a container named by everything inside it has a title that changes with every word in it),
/// else its title. A web area (one tab's page) is the same page when its title is the same or its address is: a step of a
/// form changes the title and not the address, and a page that routes by address changes the address and not the title; when
/// both changed it is another page, and nothing on it is the element the agent meant.
#[derive(Clone, Debug)]
struct Above {
    role: String,
    name: String,
    /// Its title as it was shown.
    title: String,
    /// What else names the same ancestor: a web area's address.
    alt: Option<String>,
    /// For a container whose title is not its name (the page sent an `anchor`): the controls in it, (role, title). A name the
    /// page gave nothing to (an empty anchor) is no name: two unlabelled dialogs have the same one. So such a container is the
    /// same one only while half of what was in it is still in it (and at least two things were).
    kit: Vec<(String, String)>,
}

/// The labelled controls under `n`, at most `KIT_MAX`.
const KIT_MAX: usize = 64;
fn kit_of(n: &Node) -> Vec<(String, String)> {
    fn go(n: &Node, out: &mut Vec<(String, String)>) {
        if out.len() >= KIT_MAX { return; }
        if n.children.is_empty() && !n.title.is_empty() { out.push((n.role.clone(), n.title.clone())); }
        for c in &n.children { go(c, out); }
    }
    let mut out = vec![];
    go(n, &mut out);
    out
}

impl Above {
    fn of(n: &Node) -> Self {
        let web = n.role == "AXWebArea" && n.value.is_some();
        let unstable = n.anchor.as_ref().is_some_and(|a| *a != n.title);
        Self { role: n.role.clone(), name: n.anchor.clone().unwrap_or_else(|| n.title.clone()), title: n.title.clone(), alt: web.then(|| n.value.clone()).flatten(), kit: if unstable { kit_of(n) } else { vec![] } }
    }
    fn same(&self, o: &Above) -> bool {
        if self.role != o.role { return false; }
        if self.alt.as_ref().is_some_and(|a| o.alt.as_ref() == Some(a)) { return true; }
        if self.name != o.name { return false; }
        if self.title == o.title { return true; }
        // the title changed and the page's own name for it did not: the same container if most of it is still there
        let mut left = o.kit.clone();
        let kept = self.kit.iter().filter(|k| left.iter().position(|l| l == *k).map(|i| left.swap_remove(i)).is_some()).count();
        self.kit.len() >= 2 && kept * 2 >= self.kit.len()
    }
}

fn same_above(a: &[Above], b: &[Above]) -> bool { a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.same(y)) }

/// Every node with this role and title, in tree order, each with what is above it.
fn look_alikes<'a>(tree: &'a Node, role: &str, title: &str) -> Vec<(&'a Node, Vec<Above>)> {
    fn go<'a>(n: &'a Node, role: &str, title: &str, above: &mut Vec<Above>, out: &mut Vec<(&'a Node, Vec<Above>)>) {
        if n.role == role && n.title == title { out.push((n, above.clone())); }
        above.push(Above::of(n));
        for c in &n.children { go(c, role, title, above, out); }
        above.pop();
    }
    let mut out = vec![];
    go(tree, role, title, &mut vec![], &mut out);
    out
}

/// Where the element `exp` describes is in `fresh` now: the same one of its look-alikes in order, or the
/// only one if it was unique; `None` when there are several candidates and no way to tell which, and when
/// nothing with its role and title is left under what it was under (never another control).
fn heal_target<'a>(fresh: &'a Node, exp: &Expected) -> Option<&'a Node> {
    // only look-alikes under the same ancestors count: the same title in another window or
    // dialog is a different element
    let found: Vec<&Node> = look_alikes(fresh, &exp.role, &exp.title)
        .into_iter().filter(|(_, a)| same_above(a, &exp.above)).map(|(n, _)| n).collect();
    if found.len() == exp.count {
        found.get(exp.nth).copied() // the same set of look-alikes: take the same one in order
    } else if exp.count == 1 && found.len() == 1 {
        found.first().copied() // it was unique and still is: wherever it went within its parent, it is this one
    } else {
        None // several candidates and no way to tell which: do not guess
    }
}

/// The element a press or perform is aimed at.
fn risky_target(action: &Action) -> Option<&str> {
    match action {
        Action::Click(ElementId(i)) | Action::Perform(ElementId(i), _) => Some(i),
        _ => None,
    }
}

/// Where the risky-action gate looks: the element of a press or perform, and the spots of a pointer action that
/// can press. A pointer click is a press by another road (a right click only opens a menu); a drag's release
/// lands on a control and can press it, so both ends count. Hover and scroll press nothing.
///
/// A pointer end that names an element is judged twice: by the element's label, and at the element's centre
/// point, because that is where the backend presses and another control may be on top of it there.
enum Aim<'a> { Id(&'a str), PointerEl(&'a str), Point(i32, i32), Anchor(&'a crate::Anchor) }

fn aim_of(s: &Spot) -> Aim<'_> {
    match s { Spot::Element(ElementId(i)) => Aim::PointerEl(i), Spot::Point { x, y } => Aim::Point(*x, *y), Spot::Anchor(a) => Aim::Anchor(a) }
}

fn risky_aims(action: &Action) -> Vec<Aim<'_>> {
    if let Some(i) = risky_target(action) { return vec![Aim::Id(i)]; }
    match action {
        Action::Pointer(crate::Pointer::Click { at, button: crate::Button::Left, .. }) => vec![aim_of(at)],
        Action::Pointer(crate::Pointer::Drag { from, to }) => vec![aim_of(from), aim_of(to)],
        _ => vec![],
    }
}

/// What the risky gate found wrong with an action. `what` is the finding (it quotes the label, if any, escaped),
/// `refusal` finishes the sentence a refusal makes of it, `quotes_label` says the finding shows the model text
/// the app wrote (which counts as reading the app, for the taint guard), `hit` is the rule that matched when a
/// label did.
struct RiskyReason { what: String, refusal: &'static str, quotes_label: bool, hit: Option<RiskyHit> }

/// Why a pointer end that names an element cannot be judged at its centre point.
fn unjudgeable_end(id: &str) -> String {
    format!("the element {} is not in the app's read or reports no position, so deskhand cannot tell what a press at its centre would hit (with the gate on, a pointer press is refused unless the reported positions show what is there)", crate::token(id))
}

/// The ids the agent meant, per aim, before self-heal moves them (`None` for a point).
fn risky_meant(action: &Action) -> Vec<Option<String>> {
    risky_aims(action).into_iter().map(|a| match a { Aim::Id(i) | Aim::PointerEl(i) => Some(i.to_string()), Aim::Anchor(a) => Some(a.id.0.clone()), Aim::Point(..) => None }).collect()
}

/// Whether what an action returned to the model carries text the app wrote: the values before and after a
/// change, or the title of a menu item it chose. (Taint guard: anything model-visible that came from an
/// app's text counts as reading that app.)
fn outcome_shows_app_text(action: &Action, o: &Outcome) -> bool {
    o.before.is_some() || o.after.is_some() || matches!(action, Action::Menu { .. } | Action::Window { .. })
}

/// Whether a plan shows the model labels, values or menu titles from the app it read.
fn plan_shows_app_text(action: &Action, p: &Plan) -> bool {
    match action {
        Action::Menu { .. } | Action::Window { .. } => true, // a window's title is the app's text
        Action::Undo => !p.summary.starts_with("nothing to undo"),
        _ => p.target.is_some(),
    }
}

impl<P: Platform> Engine<P> {
    pub fn new(platform: P, policy: Policy) -> Self {
        let pixels = platform.pixel_provider().map(crate::PixelSource::new); // wave4/ocr: the backend's own fallback for an empty tree, if it has one
        Self { platform, activity: None, policy, metrics: Metrics::default(), refs: Default::default(), self_heal: false, focus_settle: Duration::ZERO, act_seq: 0, counted_steals: vec![], seq_actor: vec![], focus_pending: vec![], actor_policy: None, actor_host: vec![], actor_host_saturated: false, served: HashMap::new(), served_epoch: HashMap::new(), views: Views::default(), actor: String::new(), pixels, clipboard: ClipboardMode::Off, undo: Stacks::default(), stopped: false, risky: RiskyMode::Allow, budgets: Budgets::default(), budget_state: HashMap::new(), clock: Box::new(SystemClock), last_detail: None, keep_read: false, last_read: None, fingerprints: Fingerprints::default(), guards: Guards::default(), windows_served: HashMap::new(), pixel_seen: HashMap::new(), pixel_ctx: None, secrets: Secrets::none(), approvals: Approvals::default(), approver_present: false, presented_approval: None, last_approval: None, approved_hosts: Default::default(), tab_cache: Default::default(), prefetch: Default::default(), tab_cache_ms: 1_000, approval_clock: Default::default(), foreground_rule: ForegroundRule::Block, policy_note: None, protected: crate::Protected::default(), brought_forward: vec![], boundary_calls: Default::default() }
    }

    fn platform_tree(&self, app: &str) -> Result<Node, ErrorCode> {
        if self.platform.platform_calls().is_none() { self.boundary_calls.inc(); }
        if let Some(r) = self.prefetched_tree(app, true) { return r; }
        self.platform.tree(app)
    }

    fn platform_tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        if self.platform.platform_calls().is_none() { self.boundary_calls.inc(); }
        if let Some(r) = self.prefetched_tree(app, menus) { return r; }
        self.platform.tree_view(app, menus)
    }

    /// The read the daemon made without the hub lock for this decision, if it is for this app and view and is still fresh.
    fn prefetched_tree(&self, app: &str, menus: bool) -> Option<Result<Node, ErrorCode>> {
        let p = self.prefetch.borrow();
        let p = p.as_ref().filter(|p| p.app == app && p.taken.elapsed() < PREFETCH_MAX_AGE)?;
        let r = p.trees.iter().find(|(m, _)| *m == menus).map(|(_, r)| r.clone())?;
        p.used.set(p.used.get() + 1);
        Some(r)
    }

    /// The read of pixels made before the lock, judged fresh by its own stamp (it ends before the tree reads begin, so it is never
    /// judged by theirs; and a slow recogniser's read is never judged stale by the time it took itself).
    fn prefetched_pixels(&self, app: &str) -> Option<crate::PixelAnswer> {
        let p = self.prefetch.borrow();
        let p = p.as_ref().filter(|p| p.app == app)?;
        let r = p.pixels.clone().filter(|a| a.at.elapsed() < PREFETCH_MAX_AGE)?;
        p.used.set(p.used.get() + 1);
        Some(r)
    }

    /// The tag of the reads installed for this decision, if they are for this app.
    pub(crate) fn prefetch_tag(&self, app: &str) -> Option<u64> { self.prefetch.borrow().as_ref().filter(|p| p.app == app).map(|p| p.tag) }

    pub(crate) fn prefetched_windows(&self, app: &str) -> Option<Result<CapResult, ErrorCode>> {
        let p = self.prefetch.borrow();
        let p = p.as_ref().filter(|p| p.app == app && p.taken.elapsed() < PREFETCH_MAX_AGE)?;
        let r = p.windows.clone()?;
        p.used.set(p.used.get() + 1);
        Some(r)
    }

    /// What the decision of this action is going to read of the platform, so the daemon can read it first, without the hub lock
    /// (`Hub::act_prefetch`). A guess that errs on the side of reading more: a read that is not used is wasted, one that is missed is
    /// made under the lock as it always was. Only features that are off by default read in the decision: self-heal, the risky gate and
    /// the taint guard's warning or escalation, anchored pointer targets, an undo's check, and a window action's list.
    pub fn decide_reads(&self, app: &str, action: &Action) -> DecideReads {
        let mut r = DecideReads::default();
        let named = |a: &Action| match a {
            Action::Click(_) | Action::AppendText(..) | Action::SetValue(..) | Action::Perform(..) => true,
            Action::Pointer(p) => p.spots().into_iter().any(|s| s.element_id().is_some()),
            _ => false,
        };
        if self.self_heal && !matches!(action, Action::Undo) && named(action) {
            // heal reads the view the agent was served, when it was served one by this engine
            if let Some((_, menus)) = self.served.get(&self.key(app)) { r.views.push(*menus); }
        }
        let judged = !matches!(action, Action::Menu { .. } | Action::Quit | Action::TypeText(_) | Action::Key(_) | Action::TypeSecret { .. } | Action::Launch { .. } | Action::Activate | Action::Window { .. });
        if (self.risky != RiskyMode::Allow || self.guards.tracks()) && judged { r.views.push(true); }
        if let Action::Pointer(p) = action { if p.has_anchor() { r.views.push(false); } }
        if matches!(action, Action::Undo) { r.views.push(false); }
        if matches!(action, Action::Window { .. }) { r.windows = true; }
        if let Action::Pointer(p) = action { if self.pixels.is_some() && self.names_pixels(app, p) { r.pixels = true; } }
        r.views.sort_unstable();
        r.views.dedup();
        r
    }

    /// Whether the decision of this action is going to refuse before it reads anything (the person stopped, the session is tainted and may
    /// not act here, its action budget is spent), so that nothing is read for it. Spends and counts nothing but a stop, which the
    /// decision would find and count all the same. The actor is set first.
    pub fn refuses_before_reading(&mut self, app: &str) -> bool {
        if self.is_stopped() { return true; }
        if self.guards.tracks() && self.guards.taint.mode == TaintMode::Enforce && self.guards.state.check_act(&self.actor, &self.names_of(app)).is_some() { return true; }
        let now = self.clock.now_ms();
        self.session_budget().is_some_and(|b| b.would_refuse_action(now))
    }

    /// What `plan` is going to read of the platform (F5, `Hub::plan_prefetch`): the compact view for an action aimed at an element or an
    /// undo (and `look_for`, the id that, missing from it, makes the plan read the whole tree too), a window action's list, the pixels a
    /// pointer action aimed at text read from them is found again in. Nothing for what is judged without reading (a secret, a quit, a
    /// launch, an id read from pixels that only a pointer can aim at) and for a menu path, which is walked a level at a time.
    pub fn plan_reads(&self, app: &str, action: &Action) -> (DecideReads, Option<String>) {
        let mut r = DecideReads::default();
        match action {
            Action::TypeSecret { .. } | Action::Quit | Action::Launch { .. } | Action::Menu { .. } => return (r, None),
            Action::Window { .. } => { r.windows = true; return (r, None); }
            Action::Undo => {
                let Some(rec) = self.undo.last(&self.key(app)) else { return (r, None) };
                r.views.push(false);
                return (r, Some(rec.id.clone()));
            }
            _ => {}
        }
        if plan::target_of(action).is_some_and(|id| self.is_pixel_id(app, id)) { return (r, None); }
        if let Action::Pointer(p) = action {
            if self.names_pixels(app, p) { r.pixels = self.pixels.is_some(); return (r, None); }
        }
        let id = plan::target_of(action).or_else(|| match action {
            Action::Pointer(p) => p.spots().into_iter().find(|s| matches!(s, Spot::Anchor(_))).and_then(|s| s.element_id()),
            _ => None,
        });
        r.views.push(false);
        (r, id.map(str::to_string))
    }

    /// Whether `plan` is going to answer before it reads anything (the app is denied, the person stopped, the session is tainted and may
    /// not act here, its read budget is spent), so that nothing is read for it. Counts and spends nothing. The actor is set first.
    pub fn plan_refuses_before_reading(&mut self, app: &str) -> bool {
        if !self.permits(&self.policy, app) || self.is_stopped() { return true; }
        if self.capability_verdict(Some(app), Cap::Read).0 == Decision::Deny { return true; } // R4.1: a plan of an app it may not read reads nothing
        if self.guards.tracks() && self.guards.taint.mode == TaintMode::Enforce && self.guards.state.check_act(&self.actor, &self.names_of(app)).is_some() { return true; }
        let now = self.clock.now_ms();
        self.session_budget().is_some_and(|b| b.would_refuse_read(now))
    }

    /// Hand the decision the reads made for it. Dropped by `clear_prefetch`, which says how many the decision used.
    pub fn install_prefetch(&self, p: Prefetch) { *self.prefetch.borrow_mut() = Some(p); }

    /// Drop what `install_prefetch` gave, counting the reads the decision took from it.
    pub fn clear_prefetch(&mut self) {
        if let Some(p) = self.prefetch.borrow_mut().take() { self.metrics.unlocked_decide_reads += p.used.get(); }
    }

    /// Whose calls follow. Keeps each session's last read separate for self-heal.
    pub fn set_actor(&mut self, who: &str) {
        if self.actor != who { self.actor = who.to_string(); }
    }

    fn key(&self, app: &str) -> (String, String) { (self.actor.clone(), app.to_string()) }

    #[cfg(test)]
    pub(crate) fn remembers_undo(&self, who: &str, app: &str) -> bool { self.undo.last(&(who.to_string(), app.to_string())).is_some() }

    /// Forget what a session last read and any focus note it was owed (it closed).
    pub fn forget_actor(&mut self, who: &str) {
        self.served.retain(|(a, _), _| a != who);
        self.served_epoch.retain(|(a, _), _| a != who);
        self.budget_state.remove(who); // a new session starts with a full budget (the daemon cannot tell it is the same agent)
        self.views.forget(who);
        self.fingerprints.forget_session(who);
        self.focus_pending.retain(|(a, _)| a != who);
        self.seq_actor.retain(|(_, a)| a != who);
        self.undo.forget(who);
        self.guards.state.forget(who); // taint is per session and never outlives it
        self.guards.shadow_state.forget(who);
        self.windows_served.retain(|(a, _), _| a != who); // wave3/windows
        self.pixel_seen.retain(|(a, _), _| a != who); // wave4/ocr
        let now = self.approvals_now();
        self.approvals.forget_session(who, now); // r4.2 approvals: what a session asked ends with it
        self.approved_hosts.retain(|(a, _), _| a != who); // and the hosts it was let into
        self.tab_cache.borrow_mut().retain(|(a, _), _| a != who);
        self.sync_approval_metrics();
    }

    /// The policy of whoever is calling now, beyond the engine's own: a note about the front app names
    /// only apps this policy allows. `None` = no extra narrowing.
    pub fn set_actor_policy(&mut self, p: Option<Policy>) { self.actor_policy = p; }
    /// The process the acting session's client says it is, for the processes `quit_app` must never quit (zoom and quit_app).
    pub fn set_actor_host(&mut self, pids: Vec<u32>) { self.actor_host = pids; }
    /// Whether the session's list of client processes overflowed, so that a quit cannot be shown not to be of its host.
    pub fn set_actor_host_saturated(&mut self, yes: bool) { self.actor_host_saturated = yes; }

    /// Opt in to self-heal: before each element action, re-read the app and, if the element the
    /// agent meant has moved, act on it where it is now. Costs one extra tree read per action.
    /// Never guesses: if the element is gone or several candidates fit equally well, the action is refused.
    pub fn with_self_heal(mut self, on: bool) -> Self { self.self_heal = on; self }

    /// Turn focus restore on or off: after an action pulls another app to the front, bring the previous
    /// one back (only if the user has not touched the keyboard or mouse since). Backends that cannot
    /// watch the front ignore it.
    pub fn with_focus_restore(self, on: bool) -> Self {
        if on { self.platform.set_focus_restore(true); }
        self
    }

    /// Collect what the platform's focus watch saw since last time: count it, and queue it for the actor
    /// whose action it belongs to.
    fn absorb_focus(&mut self) {
        for e in self.platform.focus_events() {
            let seq = match &e {
                FocusEvent::Stolen { seq, .. } | FocusEvent::Restored { seq, .. }
                | FocusEvent::RestoreFailed { seq, .. } | FocusEvent::UserTookOver { seq } => *seq,
            };
            match &e {
                FocusEvent::Stolen { after_ms, app, to, .. } => {
                    if !self.counted_steals.contains(&seq) {
                        self.metrics.focus_steals += 1;
                        if *after_ms > 0 {
                            self.metrics.late_focus_steals += 1;
                            // --- app fingerprints: the app that was acted on came forward by itself, late
                            if to.split_once(" [").map_or(to.as_str(), |(n, _)| n).eq_ignore_ascii_case(app) { self.fingerprints.learn(app, Lesson::LateFront); }
                        }
                        self.counted_steals.push(seq);
                        if self.counted_steals.len() > 64 { self.counted_steals.remove(0); }
                    }
                }
                FocusEvent::Restored { .. } => self.metrics.focus_restored += 1,
                FocusEvent::RestoreFailed { .. } => self.metrics.focus_restore_failures += 1,
                FocusEvent::UserTookOver { .. } => continue,
            }
            // an event whose action is no longer remembered (or whose actor left) has nobody to tell
            if let Some((_, who)) = self.seq_actor.iter().find(|(s, _)| *s == seq) {
                self.focus_pending.push((who.clone(), e));
            }
        }
    }

    /// An app's name for a note, or "another app" if the actor is not allowed to know about it. The names a
    /// note carries are the front app's, which the actor could not otherwise see.
    fn visible_name(&self, identity: &str) -> String {
        let name = identity.split_once(" [").map_or(identity, |(n, _)| n);
        let allowed = self.permits(&self.policy, name) && self.actor_policy.as_ref().is_none_or(|p| self.permits(p, name));
        if allowed { crate::shown(name) } else { "another app".to_string() }
    }

    /// The notes owed to the current actor, taken out of the queue; other actors' stay for them.
    fn take_focus_notes(&mut self) -> Vec<String> {
        let me = self.actor.clone();
        let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.focus_pending).into_iter().partition(|(a, _)| *a == me);
        self.focus_pending = others;
        mine.into_iter().filter_map(|(_, e)| match e {
            FocusEvent::Stolen { from, to, after_ms, .. } => Some(format!(
                "{} came to the front {after_ms} ms after the previous action (it had been {})",
                self.visible_name(&to), self.visible_name(&from))),
            FocusEvent::Restored { to, .. } => Some(format!("the front was handed back to {}", self.visible_name(&to))),
            FocusEvent::RestoreFailed { to, .. } => Some(format!("could not hand the front back to {}", self.visible_name(&to))),
            FocusEvent::UserTookOver { .. } => None,
        }).collect()
    }

    /// After a press that did not visibly change which app is in front, wait this long and look once more.
    /// Some apps pull themselves forward a moment after the press returns, and the check made right away
    /// would say "no steal". Costs this much extra on every press (value writes never wait), so it is off
    /// by default; no late steal has been seen yet in the apps tried (TextEdit, Finder).
    pub fn with_focus_settle(mut self, wait: Duration) -> Self { self.focus_settle = wait; self }

    /// Let this engine's callers use the clipboard (default: not at all).
    pub fn with_clipboard(mut self, mode: ClipboardMode) -> Self { self.clipboard = mode; self }

    /// Refuse a press or perform on an element whose label means Send, Delete, Buy ... (default: allow).
    /// A heuristic on the label, not a security boundary: see `risky`.
    pub fn with_risky(mut self, mode: RiskyMode) -> Self { self.risky = mode; self }

    /// The risky-action mode that applies to the current actor now: the configured one, raised to `Deny` while the
    /// taint guard enforces on a tainted session (the rule `act` applies to a matched label). `run_steps` reads it to
    /// judge a step a recipe marked `risky`, whose label the gate would not have matched.
    pub fn effective_risky(&self) -> RiskyMode {
        if self.guards.escalated(&self.actor) { RiskyMode::Deny } else { self.risky }
    }

    /// What a pointer action or a `cmd` chord on an app that is not in front does (default `Block`: refused with
    /// `foreground_required`, exactly as before the rule existed). See `ForegroundRule`.
    pub fn with_foreground(mut self, rule: ForegroundRule) -> Self { self.foreground_rule = rule; self }

    /// The apps brought forward for one action since the last call, for the audit log.
    pub fn take_brought_forward(&mut self) -> Vec<BroughtForward> { std::mem::take(&mut self.brought_forward) }

    /// Limits per session (default: none). Each session (actor) has its own buckets.
    pub fn with_budgets(mut self, budgets: Budgets) -> Self { self.budgets = budgets; self }

    // ---- r4.5 secrets ----
    /// Where `type_secret` reads values and which apps may receive each name.
    pub fn with_secrets(mut self, secrets: Secrets) -> Self { self.secrets = secrets; self }

    /// How many secret values have been loaded. A dry run does not move this.
    pub fn secret_loads(&self) -> u32 { self.secrets.loads() }
    // ---- end r4.5 secrets ----

    /// The clock budgets run on (default: the system's). Tests move it by hand.
    pub fn with_clock(mut self, clock: Box<dyn Clock>) -> Self { self.clock = clock; self }
    /// Report each call that is about an app (a read, an action, a picture, a menu or window call) to `hook`: once as it starts and once
    /// as it ends, with the refusal if there was one. Meant for an on-screen sign that an app is being used. The hook sees the app's name as
    /// the caller gave it and nothing else, and must not block.
    pub fn with_activity(mut self, hook: ActivityHook) -> Self { self.activity = Some(hook); self }
    fn activity_begin(&self, app: &str) { if let Some(h) = &self.activity { h(Activity::Begin(app)); } }
    fn activity_end<T>(&mut self, app: &str, r: &Result<T, ErrorCode>) {
        // R6.6: an `unavailable` the backend can explain (a browser extension that is reconnecting) says why, unless something already did
        if matches!(r, Err(ErrorCode::Unavailable | ErrorCode::NotFound)) && self.last_detail.is_none() { self.last_detail = self.platform.unavailable_detail(app); }
        if let Some(h) = &self.activity { h(Activity::End(app, r.as_ref().err().copied())); }
    }
    fn activity_pointer(&self, app: &str, action: &Action) {
        let (Some(h), Action::Pointer(p)) = (&self.activity, action) else { return };
        for (x, y, kind) in PointerKind::points_of(p) { h(Activity::Pointer { app, x, y, kind }); }
    }

    /// Whether the session is stopped: the person pressed Escape twice (the platform's key sampler) or
    /// `stop` was called, and nobody has resumed since. Reads still work; every action is refused.
    pub fn is_stopped(&mut self) -> bool {
        self.poll_stop();
        self.stopped
    }

    /// Stop acting, as if the person had pressed Escape twice.
    pub fn stop(&mut self) {
        if !self.stopped { self.metrics.user_stops += 1; }
        self.stopped = true;
    }

    /// Accept actions again. A stop the platform saw but nobody has noticed yet is registered first, so it
    /// is counted, and then lifted with the rest. Returns whether the engine was stopped.
    pub fn resume(&mut self) -> bool {
        self.poll_stop();
        let was = std::mem::replace(&mut self.stopped, false);
        if was { self.metrics.resumes += 1; }
        was
    }

    fn poll_stop(&mut self) {
        if self.platform.take_user_stop() {
            self.metrics.user_stops += 1;
            self.stopped = true;
        }
    }

    /// Refuse if stopped. Called first by everything that acts.
    fn refuse_if_stopped(&mut self) -> Result<(), ErrorCode> {
        if self.is_stopped() {
            self.metrics.stopped_refusals += 1;
            Err(ErrorCode::Stopped)
        } else {
            Ok(())
        }
    }

    /// What the last refusal can add to its error code, once (taken, so it cannot leak into a later error).
    pub fn take_detail(&mut self) -> Option<String> { self.last_detail.take() }
    /// Keep each full read for `take_last_read` (a live recording asks for this).
    pub fn keep_reads(&mut self, on: bool) { self.keep_read = on; if !on { self.last_read = None; } }
    /// The full tree of the last read, once; `None` when it failed or reads are not kept.
    pub fn take_last_read(&mut self) -> Option<Node> { self.last_read.take() }
    pub fn clear_detail(&mut self) { self.last_detail = None; }
    pub fn set_detail(&mut self, d: String) { self.last_detail = Some(d); }
    pub fn peek_detail(&self) -> Option<&str> { self.last_detail.as_deref() }

    fn session_budget(&mut self) -> Option<&mut SessionBudget> {
        if self.budgets.is_unlimited() { return None; }
        let limits = self.budgets;
        Some(self.budget_state.entry(self.actor.clone()).or_insert_with(|| SessionBudget::new(limits)))
    }

    fn rate_limited(&mut self, r: BudgetRefusal) -> ErrorCode {
        self.metrics.rate_limited += 1;
        self.last_detail = Some(r.explain());
        ErrorCode::RateLimited
    }

    fn spend_action(&mut self) -> Result<(), ErrorCode> {
        let now = self.clock.now_ms();
        match self.session_budget().map(|b| b.before_action(now)) {
            Some(Err(r)) => Err(self.rate_limited(r)),
            _ => Ok(()),
        }
    }

    fn check_read_budget(&mut self) -> Result<(), ErrorCode> {
        let now = self.clock.now_ms();
        match self.session_budget().map(|b| b.before_read(now)) {
            Some(Err(r)) => Err(self.rate_limited(r)),
            _ => Ok(()),
        }
    }

    fn charge_read(&mut self, bytes: usize) {
        let now = self.clock.now_ms();
        if let Some(b) = self.session_budget() { b.after_read(now, bytes as u64); }
    }

    /// The risky-action rule `id`'s element hits, as it is now and as the agent last read it. The element
    /// the agent *meant* (from what it last read, when this engine served that read) and the element that
    /// will actually be hit (from a fresh read: ids are positions, so the tree the agent saw can have
    /// changed under it) are both judged. Returns the answer and how many tree reads it took (a read that
    /// fails is an error). Shared by the enforced gate and the shadow rule: it changes nothing.
    fn risky_lookup(&self, app: &str, intended: Option<&str>, target: &str) -> (Result<Option<RiskyHit>, ErrorCode>, u64) {
        let hit = intended.and_then(|id| {
            let (tree, _) = self.served.get(&self.key(app))?;
            risky_node(tree.find_by_id(id)?)
        });
        if hit.is_some() { return (Ok(hit), 0); }
        match self.platform_tree(app) {
            Ok(fresh) => (Ok(fresh.find_by_id(target).and_then(risky_node)), 1),
            Err(e) => (Err(e), 1),
        }
    }

    /// What the risky gate finds wrong with `action`, if anything, and how many tree reads it took (a read that
    /// fails is an error). It changes and counts nothing, so the enforced gate, the taint guard's warning and
    /// the shadow rule all share it. It judges, in order: a menu choice by its title (no read); for a press,
    /// a perform, or a pointer click or drag end that names an element, the element's label (`risky_lookup`:
    /// as the agent read it and as it is now); and each pointer end's point (an element's centre, an anchor's
    /// resolved point, or the point itself) with the point gate, which fails closed: when the app's reported
    /// positions cannot say what is there, the action is refused (see `risky_at_point`). `meant` is what
    /// `risky_meant` said before self-heal moved the ids.
    ///
    /// The tree reads made here are the gate's own: like the self-heal and undo reads, they are not charged to
    /// the read budget and not shown to the model, so they are not a read of the app for the taint guard. What
    /// a refusal quotes of the app (a label) is: `RiskyReason::quotes_label` tells the caller to count it.
    fn risky_verdict(&self, app: &str, action: &Action, meant: &[Option<String>]) -> (Result<Option<RiskyReason>, ErrorCode>, u64) {
        if let Action::Menu { path } = action {
            let hit = path.last().and_then(|t| crate::risky_title(t));
            return (Ok(hit.map(|h| RiskyReason { what: h.explain(), refusal: "Choosing it was refused", quotes_label: true, hit: Some(h) })), 0);
        }
        // ---- zoom and quit_app: a quit has no label of its own, so the app's name is what is judged (an app called
        // "Send Money" is not quit under the gate); nothing is read
        if let Action::Quit = action {
            return (Ok(crate::risky_title(app).map(|h| RiskyReason { what: h.explain(), refusal: "Quitting it was refused", quotes_label: true, hit: Some(h) })), 0);
        }
        // ---- end zoom and quit_app
        // ---- wave3/windows: a close is judged by the window's title and its close button's label
        if let Action::Window { id, title, op: crate::WindowOp::Close } = action {
            return match self.window_list(app) {
                Err(e) => (Err(e), 1),
                Ok(list) => match list.iter().find(|w| w.id == *id) {
                    None => (Err(ErrorCode::NotFound), 1),
                    Some(w) => (Ok(crate::close_risk(w, title.as_deref()).map(|r| RiskyReason { what: r.what, refusal: "Closing it was refused", quotes_label: true, hit: Some(r.hit) })), 1),
                },
            };
        }
        // ---- end wave3/windows
        let mut reads = 0u64;
        let mut fresh: Option<Node> = None;
        for (i, aim) in risky_aims(action).into_iter().enumerate() {
            let meant_id = meant.get(i).and_then(|m| m.as_deref());
            // ---- wave4/ocr: an end that was a text read from pixels is judged by that text, as the agent read it and as
            // it reads now, by everything read from pixels under the point, and by the app's own controls there
            if let (Aim::Point(x, y), Some(m)) = (&aim, meant_id) {
                if let Some(hit) = self.pixel_ctx.as_ref().and_then(|c| c.hits.get(m)) {
                    let (v, r) = self.pixel_verdict(app, hit, *x, *y);
                    reads += r;
                    match v { Err(e) => return (Err(e), reads), Ok(Some(why)) => return (Ok(Some(why)), reads), Ok(None) => continue }
                }
            }
            // ---- end wave4/ocr
            // the label of the element (a press or perform, a pointer end naming an element, or the element an
            // anchor that `act` has already turned into a point was aimed at)
            let label = match &aim {
                Aim::Id(id) | Aim::PointerEl(id) => Some((meant_id, *id)),
                Aim::Anchor(a) => Some((None, a.id.0.as_str())),
                Aim::Point(..) => meant_id.map(|m| (Some(m), m)),
            };
            if let Some((intended, target)) = label {
                let (hit, r) = self.risky_lookup(app, intended, target);
                reads += r;
                match hit {
                    Err(e) => return (Err(e), reads),
                    Ok(Some(h)) => return (Ok(Some(RiskyReason { what: h.explain(), refusal: "Pressing it was refused", quotes_label: true, hit: Some(h) })), reads),
                    Ok(None) => {}
                }
            }
            // the point the backend would press at: an element's centre, or the point itself
            let read_fresh = |fresh: &mut Option<Node>, reads: &mut u64| -> Result<(), ErrorCode> {
                if fresh.is_none() { *reads += 1; *fresh = Some(self.platform_tree(app)?); }
                Ok(())
            };
            let point = match &aim {
                Aim::Point(x, y) => Some((*x, *y)),
                Aim::PointerEl(id) => {
                    if let Err(e) = read_fresh(&mut fresh, &mut reads) { return (Err(e), reads); }
                    fresh.as_ref().and_then(|t| t.find_by_id(id)).and_then(|n| n.bounds).map(|b| b.center())
                }
                Aim::Id(_) | Aim::Anchor(_) => None,
            };
            let Some((x, y)) = point else {
                // a pointer end that names an element is pressed at its centre: with no element in the read, or
                // no position for it, there is no point to judge, so the press is refused rather than let through
                if let Aim::PointerEl(id) = &aim {
                    return (Ok(Some(RiskyReason { what: unjudgeable_end(id), refusal: "The action was refused", quotes_label: false, hit: None })), reads);
                }
                continue;
            };
            if let Err(e) = read_fresh(&mut fresh, &mut reads) { return (Err(e), reads); }
            match crate::risky_at_point(fresh.as_ref().expect("just read"), x, y) {
                crate::PointRisk::Clear => {}
                crate::PointRisk::Risky(h) => return (Ok(Some(RiskyReason { what: format!("a press at ({x}, {y}) lands on a control: {}", h.explain()), refusal: "The action was refused", quotes_label: true, hit: Some(h) })), reads),
                crate::PointRisk::Unplaced(why) => return (Ok(Some(RiskyReason { what: format!("{why}, so deskhand cannot tell what a press at ({x}, {y}) would hit (with the gate on, a coordinate click or drag is refused unless the app's reported positions show what is there)"), refusal: "The action was refused", quotes_label: false, hit: None })), reads),
            }
        }
        (Ok(None), reads)
    }

    /// The refusal, counted, with `why` and what the person can do about it as its detail. `by_taint`: the
    /// gate is on only because the taint guard raised it. A label the refusal quotes is the app's text.
    fn risky_refusal(&mut self, app: &str, r: &RiskyReason, by_taint: bool) -> ErrorCode {
        self.metrics.risky_blocks += 1;
        if r.quotes_label { self.note_app_text(app); }
        let why = format!("{}. {}", r.what, r.refusal);
        self.last_detail = Some(if by_taint {
            format!("{why} because this session read content from {} and the taint guard (--taint-guard enforce) raised the risky-action gate to deny; ask the person to do it, or to lift the guard with --taint-guard off or by starting a new session", self.guards.state.cross_names(&self.actor))
        } else {
            format!("{why} because the person turned the risky-action gate on (--risky deny); ask them to do it, or to allow it (`--risky allow` is their choice)")
        });
        ErrorCode::RiskyBlocked
    }

    /// The enforced gate: `risky_verdict`, and a refusal if it found something.
    fn risky_check(&mut self, app: &str, action: &Action, meant: &[Option<String>], by_taint: bool) -> Result<(), ErrorCode> {
        let (v, reads) = self.risky_verdict(app, action, meant);
        self.metrics.risky_reads += reads;
        match v? {
            None => Ok(()),
            Some(r) => Err(self.risky_refusal(app, &r, by_taint)),
        }
    }

    /// A hand-back of a tab the session took over (the browser says whose it is; when it cannot say, it is held like any write).
    fn gives_up_a_taken_over_tab(&self, req: &Capability) -> bool {
        let Capability::Browser { app, op: crate::BrowserOp::HandBack { tab } } = req else { return false };
        let Ok(CapResult::Tabs { tabs }) = self.platform.capability(&Capability::Browser { app: app.clone(), op: crate::BrowserOp::Tabs }) else { return false };
        tabs.iter().any(|t| t.id == *tab && t.owner == Some(crate::TabOwner::Adopted))
    }

    /// An `open_resource` judged: what is asked for must be a web address, a mail link or an existing file or folder (see `resource`),
    /// the app it is opened in (named, or the one the system would use) must be one the policy allows, and a program is not run by opening it with the default app or
    /// with an app that runs what it is given (a terminal, the Finder for a program). Answers the request with the resource spelled out (`~` and `file://` become the path).
    fn resolve_open_resource(&mut self, req: &Capability) -> Result<(Capability, Option<String>), ErrorCode> {
        let Capability::OpenResource { resource, app, activate } = req else { return Err(ErrorCode::InvalidInput) };
        let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default();
        // R4.1: a path that is not there is judged in full as if it were (every rule, the ask, the taint gate, the budget) and only
        // then answered not_found, so the answer to a missing path is the answer to an existing one (see `capability_decide`)
        let target = match crate::resource::resolve(resource, &home, |_| true) {
            Ok(t) => t,
            Err(crate::resource::Refusal::Invalid(why)) => { self.last_detail = Some(format!("open_resource: {why}")); return Err(ErrorCode::InvalidInput); }
            Err(crate::resource::Refusal::NotFound(why)) => { self.last_detail = Some(format!("open_resource: {why}")); return Err(ErrorCode::NotFound); }
        };
        let missing = match &target {
            crate::resource::ResourceTarget::File { path } if std::fs::metadata(path).is_err() => Some(format!("open_resource: no file or folder at {}", crate::browser::file_name_for_log(path))),
            _ => None,
        };
        // what is checked is what is opened: a path is handed on as the place it really is (a link swapped afterwards leads nowhere new),
        // and a missing one as the place it would be (its folders' links followed), so both read alike to the person and the hash
        let argument = match &target {
            crate::resource::ResourceTarget::File { path } => real_place(path),
            other => other.argument().to_string(),
        };
        let is_program = |t: &crate::resource::ResourceTarget| match t {
            crate::resource::ResourceTarget::File { path } => {
                let canonical = std::fs::canonicalize(path).ok().map(|c| c.to_string_lossy().into_owned());
                canonical.is_some_and(|c| crate::resource::runs_when_opened(&c, is_program_file(&c))) || crate::resource::runs_when_opened(path, is_program_file(path))
            }
            _ => false,
        };
        let is_file = matches!(target, crate::resource::ResourceTarget::File { .. });
        if is_file { self.refuse_protected("open_resource", &argument)?; } // R4.1: never one of deskhand's own files (see `protect`)
        // a link file goes where it points, and a page runs its scripts in any app but an editor: either way the site rules would be
        // skipped. Judged on the path as given and on the place it really is (a link named .txt that leads to a page is the page), and by
        // what the file starts with (a page called notes.txt is still a page). `who` is the app that will open it (None: not known)
        let reaches_the_web = |who: Option<&str>| match &target {
            crate::resource::ResourceTarget::File { path } => {
                let not_a_text_app = !who.is_some_and(crate::resource::app_shows_pages_as_text);
                let sniffed = not_a_text_app && std::fs::File::open(&argument).ok().is_some_and(|f| {
                    use std::io::Read;
                    let mut head = Vec::with_capacity(4096);
                    let _ = f.take(4096).read_to_end(&mut head);
                    crate::resource::looks_like_page(&head)
                });
                sniffed || [path.as_str(), argument.as_str()].iter().any(|p| crate::resource::is_link_file(p) || (crate::resource::is_page_file(p) && not_a_text_app))
            }
            _ => false,
        };
        let app = app.as_ref().map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
        if let Some(a) = &app {
            if a.len() > 200 || a.chars().any(|c| c.is_control()) || a.starts_with('-') { return Err(ErrorCode::InvalidInput); }
            self.check(a)?;
            self.check_actor(a)?;
            // an app that runs what it is given (a terminal, the Finder for a program) makes this starting a program; any other app is
            // the person's policy to judge: an editor shows a script, it does not run it
            let reaches_the_web = reaches_the_web(Some(a));
            if is_file && (reaches_the_web || crate::resource::app_runs_files(a) || (crate::resource::app_starts_programs(a) && is_program(&target))) {
                self.metrics.policy_blocks += 1;
                self.last_detail = Some("open_resource: that app would run the file or follow it to a site rather than show it: open it in an app that shows it, or ask the person".into());
                return Err(ErrorCode::PolicyBlocked);
            }
        } else {
            let opener = self.opener_of(&argument);
            if reaches_the_web(opener.as_deref()) {
                self.metrics.policy_blocks += 1;
                self.last_detail = Some("open_resource: the default app would follow it to a site or run it as a page: name an editor to open it in, or ask the person".into());
                return Err(ErrorCode::PolicyBlocked);
            }
            match opener {
                Some(opener) => { self.check(&opener)?; self.check_actor(&opener)?; }
                None => {
                    // the app the system would use is unknown: a policy that names apps (allowed, denied or asked about) cannot be kept by guessing
                    // (per-app capability entries name apps too: R4.1)
                    if self.judges().iter().any(|(_, p)| p.restricts() || p.has_ask() || p.has_app_capabilities()) {
                        self.metrics.policy_blocks += 1;
                        self.last_detail = Some("open_resource: the policy names apps and the app the system would open this with is not known here: name the app to open it in".into());
                        return Err(ErrorCode::PolicyBlocked);
                    }
                }
            }
            // the default app runs a program rather than showing it: that is starting an app, not opening a resource
            if is_program(&target) {
                self.metrics.policy_blocks += 1;
                self.last_detail = Some("open_resource: that is a program, and the default app would run it: name an app to open it in, or ask the person".into());
                return Err(ErrorCode::PolicyBlocked);
            }
        }
        Ok((Capability::OpenResource { resource: argument, app, activate: *activate }, missing))
    }

    /// A `file_picker_choose` judged: the file must pass the platform's file policy (none, unless the platform says so), and what is handed
    /// on is the place it really is. A cancel carries no file.
    fn resolve_file_picker(&mut self, req: &Capability) -> Result<Capability, ErrorCode> {
        let Capability::FilePickerChoose { app, picker_id, path, timeout_ms } = req else { return Err(ErrorCode::InvalidInput) };
        if picker_id.is_empty() || picker_id.len() > 64 || picker_id.chars().any(|c| !(c.is_ascii_alphanumeric() || c == '-')) { self.last_detail = Some("file_picker_choose: picker_id is the id file_picker_state gave".into()); return Err(ErrorCode::InvalidInput); }
        self.check(app)?;
        self.check_actor(app)?;
        // R4.1: the files capability before the file is looked at, so a refusal never says whether it exists
        self.refuse_denied_caps(Some(app), &crate::caps::caps_of_capability(req))?;
        // one of deskhand's own files is refused before the platform looks at the path, so the answer is the same whether it exists or
        // not (a rotation to come, a recording to come): never an oracle for which of them exist. The real place is judged again after.
        if let Some(p) = path { self.refuse_protected("file_picker_choose", p)?; }
        let path = match path {
            None => None,
            Some(p) => match self.platform.judge_file(p) {
                Ok(real) => { self.refuse_protected("file_picker_choose", &real)?; Some(real) }
                Err(c) => {
                    if c == ErrorCode::PolicyBlocked { self.metrics.policy_blocks += 1; self.last_detail = Some("file_picker_choose: that file may not be handed to an app: the person allows the folders files may come from (--upload-dirs, which needs the daemon started with --browser-bridge), and never a key or a credential".into()); }
                    else { self.last_detail = Some("file_picker_choose: that file is not usable (it is missing, a folder, a link to another kind of thing, or too large): the picker_id is not the problem".into()); }
                    return Err(c);
                }
            },
        };
        Ok(Capability::FilePickerChoose { app: app.clone(), picker_id: picker_id.clone(), path, timeout_ms: (*timeout_ms).clamp(1_000, 15_000) })
    }

    /// Clipboard and screenshot requests, after the checks that belong to the engine: the clipboard mode,
    /// a size limit on what is written, and the app policy for a screenshot.
    pub fn capability(&mut self, req: &Capability) -> Result<CapResult, ErrorCode> {
        match self.capability_begin(req) {
            CapStart::Done(r) => r,
            CapStart::Run(job) => {
                let ran = self.capability_run_here(&job);
                self.capability_finish(job, ran)
            }
        }
    }

    /// The first half of a `capability` (F5): every check up to the platform call, in the order they always ran. `Done` is a refusal (or
    /// an answer) that needed no call; `Run` holds what `capability_finish` needs. A caller that can make the call without the hub lock
    /// (the daemon, for a backend whose `LiveSource` says yes to this request) does so between the two.
    pub fn capability_begin(&mut self, req: &Capability) -> CapStart {
        if let Some(a) = req.app() { self.activity_begin(a); }
        match self.capability_decide(req) {
            Ok(job) => CapStart::Run(job),
            Err(e) => CapStart::Done(self.capability_close(req, Err(e))),
        }
    }

    /// The call of a started `capability`, made here under whatever lock the caller holds: what a capability always was.
    pub fn capability_run_here(&mut self, job: &CapJob) -> CapRan {
        if job.is_pixel_read() { return job.read_pixels(true); } // wave4/ocr: the engine's pixel provider, not the platform's capability
        let result = self.platform.capability(&job.req);
        CapRan { result, detail: self.last_detail.take(), unlocked: false }
    }

    /// What a request ends in once it is answered, whichever way it ended: the reason a listing could not be given, the activity's end.
    fn capability_close(&mut self, req: &Capability, r: Result<CapResult, ErrorCode>) -> Result<CapResult, ErrorCode> {
        // a listing the session cannot give says why when the backend knows (a Wayland session, R3.6), as an action does
        if matches!(req, Capability::Windows { .. }) && matches!(r, Err(ErrorCode::Unsupported)) && self.last_detail.is_none() {
            self.last_detail = self.platform.unsupported_detail(&Action::Window { id: String::new(), title: None, op: crate::WindowOp::Raise });
        }
        match req.app() {
            Some(a) => self.activity_end(a, &r),
            None if matches!(r, Err(ErrorCode::Unavailable)) && self.last_detail.is_none() => {
                self.last_detail = self.platform.unavailable_detail("");
            }
            None => {}
        }
        r
    }

    /// The second half of a `capability`: the answer becomes the engine's own, with every counter, charge and note it always had. Other
    /// calls may have run since `capability_begin`, so who is acting and what the last refusal said are set again first.
    pub fn capability_finish(&mut self, job: CapJob, ran: CapRan) -> Result<CapResult, ErrorCode> {
        self.set_actor(&job.actor);
        self.last_detail = ran.detail.clone().or_else(|| job.detail.clone());
        self.last_approval = None;
        if ran.unlocked { self.metrics.unlocked_capabilities += 1; }
        let req = job.req.clone();
        let r = self.capability_record(job, ran);
        self.capability_close(&req, r)
    }

    fn capability_decide(&mut self, req: &Capability) -> Result<CapJob, ErrorCode> {
        const MAX_CLIPBOARD_WRITE: usize = 1_000_000;
        self.last_detail = None;
        self.last_approval = None;
        let presented = self.presented_approval.take();
        // writing the clipboard changes what a later paste does, so it is an action; reading it and taking a picture are reads
        if matches!(req, Capability::ClipboardWrite { .. }) { self.refuse_if_stopped()?; }
        // wave2/browser: opening, closing, selecting a tab or navigating changes the browser, so a user stop holds it back too
        // handing back a tab the agent only took over gives up what it had: a stop, a taint or an empty budget never holds
        // it. A tab the agent opened would be left open after it goes, which is a change like any other.
        let hands_back = self.gives_up_a_taken_over_tab(req);
        // opening something changes what is open on the machine: a stop holds it, and what is opened is judged here, before anything
        // goes to the system's opener (which of the two, `req` or the resolved one, goes on is the one the person approves)
        let resolved_open;
        let mut missing_open: Option<String> = None;
        let req = if let Capability::OpenResource { .. } = req {
            self.refuse_if_stopped()?;
            self.refuse_open_before_resolving(req)?;
            let (resolved, missing) = self.resolve_open_resource(req)?;
            resolved_open = resolved;
            missing_open = missing;
            &resolved_open
        } else { req };
        // choosing a file in an app's Open panel hands that app a file: the file is judged here, before the platform is asked
        let resolved_pick;
        let req = if let Capability::FilePickerChoose { .. } = req {
            self.refuse_if_stopped()?;
            resolved_pick = self.resolve_file_picker(req)?;
            &resolved_pick
        } else { req };
        // asking how a request for credentials stands, and withdrawing it, cost no read and no action: they carry no page text and
        // change nothing, and a stop, a taint or an empty budget must never keep the person's window open (a stop still ends the wait)
        let credentials_ticket = matches!(req, Capability::Browser { op: crate::BrowserOp::CredentialsStatus { .. } | crate::BrowserOp::CredentialsCancel { .. }, .. });
        if matches!(req, Capability::Browser { op: crate::BrowserOp::CredentialsStatus { .. }, .. }) { self.refuse_if_stopped()?; }
        if matches!(req, Capability::Browser { op, .. } if op.is_write()) { if !hands_back { self.refuse_if_stopped()?; } self.tab_cache.borrow_mut().clear(); }
        match req {
            Capability::ClipboardRead if !self.clipboard.can_read() => { self.metrics.policy_blocks += 1; return Err(ErrorCode::PolicyBlocked); }
            Capability::ClipboardWrite { .. } if !self.clipboard.can_write() => { self.metrics.policy_blocks += 1; return Err(ErrorCode::PolicyBlocked); }
            Capability::ClipboardWrite { text } if text.len() > MAX_CLIPBOARD_WRITE => return Err(ErrorCode::InvalidInput),
            Capability::Screenshot { app, .. } | Capability::Zoom { app, .. } | Capability::Ocr { app } | Capability::MenuList { app, .. } | Capability::Browser { app, .. } | Capability::Windows { app } | Capability::FilePickerState { app, .. } | Capability::FilePickerChoose { app, .. } => self.check(app)?,
            _ => {} // (the app an open_resource names was judged in `resolve_open_resource`)
        }
        // R4.1: the capabilities the request needs (an open_resource is judged for the app it opens in, named or the default one)
        let req_caps = crate::caps::caps_of_capability(req);
        if !req_caps.is_empty() {
            let cap_app = self.capability_app(req);
            self.refuse_denied_caps(cap_app.as_deref(), &req_caps)?;
        }
        // an upload hands a file to a page: never one of deskhand's own (policy, secrets, audit log, recordings), as open_resource and
        // file_picker_choose refuse them
        if let Capability::Browser { op: crate::BrowserOp::UploadFile { paths, .. }, .. } = req {
            for p in paths { self.refuse_protected("browser_upload_file", p)?; }
        }
        // zoom: the numbers are judged here, once the policy has said the app may be looked at and before it costs a
        // read token or anything is photographed (whether the rectangle is inside the window is the platform's, which
        // is the one that knows the window's size)
        if let Capability::Zoom { x, y, w, h, .. } = req {
            if let Err(why) = crate::zoom::ZoomRect::new(*x, *y, *w, *h).validate() {
                self.last_detail = Some(format!("zoom: {why}"));
                return Err(ErrorCode::InvalidInput);
            }
        }
        // taint guard (wave 2): the clipboard belongs to no app, so a tainted session may not write it
        let warning = match req {
            Capability::ClipboardWrite { .. } => self.taint_gate_clipboard()?,
            // a tab change in the browser is an action in that app: the same cross-app rule as `act`
            Capability::Browser { app, op } if op.is_write() && !hands_back => self.taint_gate_named(app, "change a browser tab")?,
            Capability::FilePickerChoose { app, .. } => self.taint_gate_named(app, "choose a file in a dialog")?,
            Capability::OpenResource { app, resource, .. } => { let who = app.clone().or_else(|| self.opener_of(resource)).unwrap_or_else(|| "the default app".into()); self.taint_gate_named(&who, "open a resource")? }
            _ => None,
        };
        match req {
            Capability::Browser { op, .. } if op.is_write() && !hands_back => self.spend_action()?, // wave2/browser
            Capability::Browser { .. } if hands_back || credentials_ticket => {}
            Capability::Browser { .. } => self.check_read_budget()?, // wave2/browser
            Capability::ClipboardWrite { .. } | Capability::OpenResource { .. } | Capability::FilePickerChoose { .. } => self.spend_action()?,
            Capability::FilePickerState { .. } | Capability::ListDisplays | Capability::ClipboardRead | Capability::Screenshot { .. } | Capability::Zoom { .. } | Capability::Ocr { .. } | Capability::MenuList { .. } | Capability::Windows { .. } => self.check_read_budget()?,
        }
        // ---- r4.2 approvals: a clipboard write or a tab opened, selected or navigated, if a rule says ask
        let asked = match self.ask_capability_why(req) { Some(why) => { self.ask_capability_gate(req, why, presented.clone())?; true } None => false };
        // ---- end r4.2 approvals ----
        // R4.1: a path that is not there, now that everything an existing one goes through has been passed (rules, taint, the action
        // token, the ask): only now is it said not to be there
        if let Some(why) = missing_open { self.last_detail = Some(why); return Err(ErrorCode::NotFound); }
        if matches!(req, Capability::ClipboardWrite { .. }) { self.shadow_clipboard_write(); }
        let pixels = match req { Capability::Ocr { app } => Some(self.ocr_source(app)), _ => None };
        Ok(CapJob { req: req.clone(), presented, asked, credentials_ticket, warning, actor: self.actor.clone(), detail: self.last_detail.take(), pixels })
    }

    /// What follows the platform's answer to a request: see `capability_finish`.
    fn capability_record(&mut self, job: CapJob, ran: CapRan) -> Result<CapResult, ErrorCode> {
        let CapJob { req, presented, asked, credentials_ticket, warning, .. } = job;
        let req = &req;
        let mut r = match req {
            Capability::Zoom { .. } => match ran.result {
                // the platform knows the window's size, so it is the one that finds the rectangle outside it
                Err(ErrorCode::Conflict) => { self.last_detail = Some("zoom: the window moved or was resized while it was photographed, so the picture's scale cannot be trusted: try again".into()); return Err(ErrorCode::Conflict); }
                Err(ErrorCode::InvalidInput) => { self.last_detail = Some("zoom: the rectangle is not inside the window: x and y are measured from the window's top-left corner in points, and the window's size is in the screenshot's text".into()); return Err(ErrorCode::InvalidInput); }
                other => other?,
            },
            _ => ran.result?,
        };
        // wave4/ocr: what the `ocr` tool read is what its ids mean (made in the call step, which may have been without the hub lock)
        if let (Capability::Ocr { app }, CapResult::Pixels { tree }) = (req, &r) {
            self.metrics.pixel_reads += 1;
            self.remember_pixels(app, tree, true);
        }
        // r4.2 approvals: where a tab landed can differ from where it was sent
        if let (Capability::Browser { .. }, CapResult::Tab(t)) = (req, &r) { self.ask_landing(req, t, presented)?; }
        // R4.1: opening something may have started the app under the name it really runs by (as a launch can): judged again by
        // every name it goes by now, rules and capabilities. It cannot be taken back, so it is not reported as done
        if let Capability::OpenResource { .. } = req {
            if let Some(who) = self.capability_app(req) {
                self.check(&who)?;
                self.check_actor(&who)?;
                self.refuse_denied_caps(Some(&who), &crate::caps::caps_of_capability(req))?;
                // an ask that holds it by that name, which could not be known before: not left looking approved (as a launch)
                if !asked {
                    if let Some(why) = self.ask_policy_why(&who, "").or_else(|| self.ask_capability_why(req)) {
                        self.metrics.approval_refusals += 1;
                        self.last_detail = Some(format!("{} was opened, and the app turned out to be one that {why}: nothing has been approved for it. Every action in it from now on needs a person's approval first. Do not look for another way to use it", shown(&who)));
                        return Err(ErrorCode::ApprovalDenied);
                    }
                }
            }
        }
        match req {
            Capability::ClipboardRead => self.metrics.clipboard_reads += 1,
            Capability::ClipboardWrite { .. } => self.metrics.clipboard_writes += 1,
            Capability::Screenshot { .. } | Capability::Zoom { .. } => self.metrics.screenshots += 1,
            Capability::MenuList { .. } | Capability::Windows { .. } | Capability::Ocr { .. } | Capability::OpenResource { .. } | Capability::FilePickerState { .. } | Capability::FilePickerChoose { .. } | Capability::ListDisplays => {}
            Capability::Browser { op, .. } => { // wave2/browser
                if matches!(op, crate::BrowserOp::Screenshot { .. }) { self.metrics.screenshots += 1; }
            }
        }
        match &r {
            CapResult::Text { text } if matches!(req, Capability::ClipboardRead | Capability::Browser { .. } | Capability::FilePickerState { .. } | Capability::ListDisplays) => self.charge_read(text.len()),
            CapResult::Image(i) => self.charge_read(i.png_b64.len()),
            CapResult::Pixels { tree } => self.charge_read(tree.render().len()), // wave4/ocr
            CapResult::PageText { head, challenges, body } => self.charge_read(head.len() + crate::format_challenges_block(challenges, |id| id.to_string()).len() + body.len()),
            CapResult::Menu { path, items } => self.charge_read(menu::render(path, items).len()),
            CapResult::Windows { windows } => { // wave3/windows: what this session was shown is what its ids mean
                if let Capability::Windows { app } = req {
                    self.charge_read(crate::window::render(app, windows).len());
                    let k = self.key(app);
                    self.windows_served.insert(k, windows.clone());
                }
            }
            CapResult::Form { fields, title, url, .. } => self.charge_read(title.len() + url.len() + fields.iter().map(|f| 60 + f.name.len() + f.value.as_ref().map_or(0, String::len) + f.options.iter().map(|o| 8 + o.value.len() + o.label.len()).sum::<usize>()).sum::<usize>()),
            CapResult::Frames { frames, .. } => self.charge_read(frames.iter().map(|f| 40 + f.title.len() + f.origin.len() + f.path.len()).sum()),
            CapResult::Tabs { tabs } => self.charge_read(tabs.iter().map(|t| 40 + t.title.as_ref().map_or(0, String::len) + t.url.as_ref().map_or(0, String::len)).sum()), // wave2/browser
            _ => {}
        }
        // taint guard and shadow policy (wave 2): what was read counts as read; a warning rides on the result
        match req {
            Capability::ClipboardRead => self.note_read(Source::Clipboard),
            // tab titles, addresses and page pictures are the page's text: reading them counts as reading the browser
            Capability::Browser { .. } if credentials_ticket => {} // no page text in it
            Capability::Screenshot { app, .. } | Capability::Zoom { app, .. } | Capability::Ocr { app } | Capability::MenuList { app, .. } | Capability::Browser { app, .. } | Capability::Windows { app } | Capability::FilePickerState { app, .. } => self.after_read_of(app),
            Capability::ClipboardWrite { .. } | Capability::OpenResource { .. } | Capability::FilePickerChoose { .. } | Capability::ListDisplays => {} // displays: no app content in it
        }
        if let (Some(w), CapResult::Done { summary, .. }) = (&warning, &mut r) { *summary = format!("{summary} [{w}]"); }
        Ok(r)
    }

    /// Register a fallback for apps whose accessibility tree comes back empty.
    pub fn with_pixels(mut self, provider: Box<dyn PixelProvider>) -> Self { self.pixels = Some(crate::PixelSource::new(provider)); self }

    /// The pixel provider, when `app` may be read from its pixels at all (F5: handed to a call made without the hub lock).
    /// The pixel reader for `app`, when its window's picture may be read: the platform allows it and (R4.1) the `screenshot`
    /// capability is `allow` for it now. Everything that photographs ahead of the hub lock (reads, plans, actions) asks here, so
    /// under `deny` or `ask` no picture is taken and nothing is recognised.
    pub(crate) fn pixels_for(&self, app: &str) -> Option<crate::PixelSource> {
        self.pixels.clone().filter(|_| self.platform.pixels_allowed(app)).filter(|_| self.capability_verdict(Some(app), Cap::Screenshot).0 == Decision::Allow)
    }

    fn expected(&self, app: &str, id: &str) -> Option<Expected> {
        let (tree, _) = self.served.get(&self.key(app))?;
        let node = tree.find_by_id(id)?;
        let all = look_alikes(tree, &node.role, &node.title);
        let above = all.iter().find(|(n, _)| n.id == node.id)?.1.clone();
        let same: Vec<_> = all.iter().filter(|(_, a)| same_above(a, &above)).collect();
        let nth = same.iter().position(|(n, _)| n.id == node.id)?;
        Some(Expected { role: node.role.clone(), title: node.title.clone(), above, nth, count: same.len() })
    }

    /// Work out which id to act on. `Ok(None)` = unchanged; `Ok(Some(new))` = healed to `new`.
    fn heal(&mut self, app: &str, id: &str) -> Result<Option<String>, ErrorCode> {
        let Some(exp) = self.expected(app, id) else { return Ok(None) }; // never read through us: nothing to compare with
        self.metrics.heal_reads += 1;
        // read it the way it was served, so the look-alike counts are comparable
        let menus = self.served.get(&self.key(app)).is_none_or(|(_, m)| *m);
        let fresh = self.platform_tree_view(app, menus)?;
        // only look-alikes under the same ancestors count: the same title in another window or
        // dialog is a different element
        let target = heal_target(&fresh, &exp);
        let result = match target {
            Some(n) if n.id == id => None,
            Some(n) => Some(n.id.clone()),
            None => {
                self.metrics.heal_refusals += 1;
                let d = self.stale_detail(app, id, &exp);
                self.last_detail = Some(d);
                return Err(ErrorCode::NotFound);
            }
        };
        // `served` is deliberately left alone: it is what the *agent* last saw, and the agent keeps
        // using ids from that read until it reads again. Only a real `tree()` call moves that frame.
        Ok(result)
    }

    /// Why an id was refused as stale, said so the agent reads the page again instead of retrying: what the id named, which
    /// version of the page it was read from and which one it is now (a backend that counts page changes says it; see
    /// `Platform::page_epoch`). The label is the page's text and is quoted.
    fn stale_detail(&mut self, app: &str, id: &str, exp: &Expected) -> String {
        let then = self.served_epoch.get(&self.key(app)).copied();
        let now = self.platform.page_epoch(app);
        let page = match (then, now) {
            (Some(t), Some(n)) if n > t => format!("it was read from page version {t} and the page is at version {n} now ({} change{} since)", n - t, if n - t == 1 { "" } else { "s" }),
            (Some(t), Some(_)) => format!("it was read from page version {t}, which is still the page's version, but the control is not where it was"),
            _ => "the page changed since it was read".to_string(),
        };
        let name = if exp.title.is_empty() { exp.role.clone() } else { format!("{} {}", exp.role, crate::quote_title(&exp.title)) };
        format!("{} is stale: it named {name}, {page}, and no control with that role and label is left in the same place on the page. It was not aimed at anything else; read the page again", self.refs.name(app, id))
    }

    /// One line on what is known about how an app behaves (shipped facts and what this process has learned),
    /// or `None`. The same line `tree_read` puts on a session's first read of the app.
    pub fn app_hint(&self, app: &str) -> Option<String> { self.fingerprints.hint(app, self.platform.shipped_app_hints()) }

    /// Daemon-level policy check (counts a block). Used by callers that go around `tree`/`act`.
    pub fn check(&mut self, app: &str) -> Result<(), ErrorCode> {
        if self.permits(&self.policy, app) {
            Ok(())
        } else {
            self.metrics.policy_blocks += 1;
            Err(ErrorCode::PolicyBlocked)
        }
    }

    /// The acting session's own policy (set by the daemon per call), on every name the app goes by now.
    fn check_actor(&mut self, app: &str) -> Result<(), ErrorCode> {
        if self.actor_policy.as_ref().is_none_or(|p| self.permits(p, app)) {
            Ok(())
        } else {
            self.metrics.policy_blocks += 1;
            Err(ErrorCode::PolicyBlocked)
        }
    }

    /// Every name the app goes by, for a deny or an ask (matched generously), and the names an allow may match (strictly): the
    /// name asked for and the app's own bundle name, never an outer app's or a helper's.
    fn policy_names(&self, app: &str) -> (Vec<String>, Vec<String>) {
        let aliases = self.platform.aliases(app);
        // `Name#pid` is one instance of `Name`: a deny of the app reaches it, whether or not that process is there to be looked up
        let (base, pid) = crate::split_instance(app);
        // and a rule written for one instance by another name of the app (`Microsoft Teams#5` for `MSTeams#5`) holds it too
        let per_instance: Vec<String> = pid.map(|p| aliases.iter().map(|a| format!("{a}#{p}")).collect()).unwrap_or_default();
        let deny: Vec<String> = std::iter::once(app.to_string()).chain((base != app).then(|| base.to_string())).chain(aliases).chain(per_instance).collect();
        let allow: Vec<String> = std::iter::once(app.to_string()).chain(self.platform.own_name(app)).collect();
        (deny, allow)
    }

    /// Whether `policy` lets this app through, judged on every name the app goes by.
    pub fn permits(&self, policy: &Policy, app: &str) -> bool {
        let (deny, allow) = self.policy_names(app);
        let (deny, allow): (Vec<&str>, Vec<&str>) = (deny.iter().map(String::as_str).collect(), allow.iter().map(String::as_str).collect());
        // a bare name reaches whichever instance runs: while a deny is written for one instance of it, the bare name is refused too
        if crate::split_instance(app).1.is_none() && policy.deny_for_an_instance_of(&deny).is_some() { return false; }
        policy.allows_names(&deny, &allow)
    }

    // ---- R4.1 capability matrix ----
    /// One capability of `app` (`None`: a request about no app, such as the clipboard) under every policy that judges the call (the
    /// daemon's and the acting session's): the strictest answer, with the rule that gave it in words.
    pub fn capability_verdict(&self, app: Option<&str>, cap: Cap) -> (Decision, String) {
        self.capability_verdicts(app, &[cap]).pop().unwrap_or((Decision::Allow, String::new()))
    }

    /// `capability_verdict` for several capabilities of one app, with the app's names looked up once (not once a capability).
    fn capability_verdicts(&self, app: Option<&str>, caps: &[Cap]) -> Vec<(Decision, String)> {
        let judges: Vec<(&'static str, &Policy)> = self.judges().into_iter().filter(|(_, p)| p.has_capabilities()).collect();
        if judges.is_empty() { return caps.iter().map(|c| (Decision::Allow, format!("no rule names {c}: allow (the v1 default)"))).collect(); }
        let names = app.map(|a| self.policy_names(a));
        let (deny, allow): (Vec<&str>, Vec<&str>) = names.as_ref().map_or((vec![], vec![]), |(d, a)| (d.iter().map(String::as_str).collect(), a.iter().map(String::as_str).collect()));
        caps.iter().map(|&cap| {
            let mut best: Option<(Decision, String)> = None;
            for (who, p) in &judges {
                let v = p.capability(cap, &deny, &allow);
                if best.as_ref().is_none_or(|(d, _)| v.decision.strictness() > d.strictness()) { best = Some((v.decision, format!("{who}: {}", v.rule()))); }
            }
            best.unwrap_or((Decision::Allow, String::new()))
        }).collect()
    }

    /// Refuse (`policy_blocked`, counted, with the rule in the detail) when the policy denies any of `caps` for `app`.
    fn refuse_denied_caps(&mut self, app: Option<&str>, caps: &[Cap]) -> Result<(), ErrorCode> {
        for (&c, (d, rule)) in caps.iter().zip(self.capability_verdicts(app, caps)) {
            if d == Decision::Deny {
                self.metrics.policy_blocks += 1;
                self.last_detail = Some(format!("the policy denies the {c} capability{}: {rule}. Nothing was done. Do not look for another way to do it; `deskhand policy explain` says why", app.map_or(String::new(), |a| format!(" for {}", shown(a)))));
                return Err(ErrorCode::PolicyBlocked);
            }
        }
        Ok(())
    }

    /// The rule that asks about one of `caps` for `app`, in words; `None` when none does.
    fn capability_ask_why(&self, app: Option<&str>, caps: &[Cap]) -> Option<String> {
        caps.iter().zip(self.capability_verdicts(app, caps)).find_map(|(&c, (d, rule))| (d == Decision::Ask).then(|| format!("{rule} (the {c} capability)")))
    }

    /// The foreground rule for this app: the stricter of `--foreground` (and the file's `foreground`) and the `foreground`
    /// capability. A capability `allow` never widens the rule; `deny` makes it `block`, `ask` makes it `ask`.
    fn fg_rule(&self, app: &str) -> ForegroundRule {
        if !self.judges().iter().any(|(_, p)| p.has_capabilities()) { return self.foreground_rule; }
        let as_rule = match self.capability_verdict(Some(app), Cap::Foreground).0 { Decision::Deny => ForegroundRule::Block, Decision::Ask => ForegroundRule::Ask, Decision::Allow => ForegroundRule::Allow };
        self.foreground_rule.stricter(as_rule)
    }

    /// Every step of the decision for one capability of `app` (`None`: no app, the clipboard), decided with the functions every call is
    /// judged with: `permits` (the app rules, on every name the platform knows the app by), `capability_verdict` (the matrix), the
    /// `ask` gates' own question for each action kind of that capability, and the engine's gates (`--clipboard`, the foreground
    /// rule for this app). The decision is the strictest that some call of that capability can get: with `ask.actions` naming
    /// `type_text`, `input` is `ask` (a `press_key` is not asked about; the step says which kinds are).
    pub fn explain(&self, app: Option<&str>, cap: Cap) -> crate::Explanation {
        let names = app.map(|a| self.policy_names(a));
        let (deny, allow): (Vec<&str>, Vec<&str>) = names.as_ref().map_or((vec![], vec![]), |(d, a)| (d.iter().map(String::as_str).collect(), a.iter().map(String::as_str).collect()));
        let mut steps = self.policy.describe(cap, &deny, &allow);
        let mut d = match app {
            Some(a) if !self.permits(&self.policy, a) => Decision::Deny,
            Some(a) if self.actor_policy.as_ref().is_some_and(|p| !self.permits(p, a)) => { steps.push("this session's policy refuses the app: deny".into()); Decision::Deny }
            None if self.policy.is_broken() => Decision::Deny,
            _ => Decision::Allow,
        };
        let (cd, rule) = self.capability_verdict(app, cap);
        if self.actor_policy.is_some() { steps.push(format!("capability, all policies: {rule}")); }
        d = d.stricter(cd);
        let asked: Vec<String> = crate::ASK_KINDS.iter().filter(|k| crate::caps::caps_of_kind(k).contains(&cap)).filter_map(|k| self.ask_why_for_kind(app, k).map(|w| format!("{k} ({w})"))).collect();
        if !asked.is_empty() {
            steps.push(format!("ask rules: these actions of this capability are asked about: {}", asked.join(", ")));
            d = d.stricter(Decision::Ask);
        }
        match cap {
            Cap::Clipboard => match (self.clipboard.can_read(), self.clipboard.can_write()) {
                (false, false) => { steps.push("engine: --clipboard off (the default): the clipboard is off whatever the policy says: deny".into()); d = Decision::Deny; }
                (true, false) => steps.push("engine: --clipboard read: clipboard_write is refused whatever the policy says".into()),
                (false, true) => steps.push("engine: --clipboard write: clipboard_read is refused whatever the policy says".into()),
                (true, true) => steps.push("engine: --clipboard both".into()),
            },
            Cap::Foreground => steps.push(format!("engine: a bring-forward for a pointer action or chord in this app follows --foreground {} (the stricter of the flag and this capability)", app.map_or(self.foreground_rule, |a| self.fg_rule(a)))),
            Cap::Act if self.risky != RiskyMode::Allow => steps.push(format!("engine: the risky-action gate is on: a press on a control labelled Send, Delete, Buy ... is {}", if self.risky == RiskyMode::Deny { "refused" } else { "asked about" })),
            _ => {}
        }
        steps.push(format!("result: {d} (deny beats ask beats allow)"));
        crate::Explanation { cap, decision: d, steps }
    }

    /// The question the act and capability gates ask about one action kind (see `ask_policy_why` and `ask_capability_why`): a zoom
    /// is a read, held only by a rule that names it; a request about no app only by a rule on its kind.
    fn ask_why_for_kind(&self, app: Option<&str>, kind: &str) -> Option<String> {
        match app {
            Some(a) if kind != "zoom" => self.ask_policy_why(a, kind),
            _ => self.judges().into_iter().find(|(_, p)| p.asks_kind(kind)).map(|(who, _)| format!("{who} asks about {kind}")),
        }
    }

    /// A read of an app (a watch, which goes around `tree`): the app policy and the `read` capability.
    pub fn check_read(&mut self, app: &str) -> Result<(), ErrorCode> {
        self.check(app)?;
        self.refuse_denied_caps(Some(app), &[Cap::Read])
    }

    /// What `check_read` would answer, with nothing counted or said: for a listing that leaves out what the caller may not read.
    pub fn may_read(&self, app: &str) -> bool {
        self.permits(&self.policy, app) && self.capability_verdict(Some(app), Cap::Read).0 != Decision::Deny
    }

    /// Swap in a new policy (R4.1 hot reload): `Some` is a valid file merged with the flags, `None` a file that cannot be used,
    /// which blocks everything. One step: no call sees half of each. Requests parked on `ask` that the new policy refuses are
    /// withdrawn (see `recheck_approvals`); the number withdrawn is returned. `note` is what `doctor` shows from now on.
    pub fn apply_policy(&mut self, eff: Option<&crate::Effective>, note: String) -> usize {
        match eff {
            Some(e) => {
                self.policy = e.policy();
                self.risky = e.risky;
                self.foreground_rule = e.foreground;
            }
            None => self.policy = Policy::broken(),
        }
        self.policy_note = Some(note);
        // ids read from a window's picture were served under the old rules: none is aimed at again without a new read
        self.pixel_seen.clear();
        self.recheck_approvals()
    }

    /// The risky-action gate in force (a reload can raise it: `ask.risky`).
    pub fn risky_mode(&self) -> RiskyMode { self.risky }

    /// The foreground rule in force (`--foreground` and the file's `foreground`, before the capability).
    pub fn foreground_rule(&self) -> ForegroundRule { self.foreground_rule }

    /// The note `doctor` shows about the policy file (set at startup and by every reload).
    pub fn set_policy_note(&mut self, note: Option<String>) { self.policy_note = note; }

    /// The same, when the engine is built.
    pub fn with_policy_note(mut self, note: Option<String>) -> Self { self.policy_note = note; self }

    /// The policy file, which the agent may never open (`open_resource`), choose in an Open panel (`file_picker_choose`) or upload
    /// (`browser_upload_file`): it is read again while running, so an agent that could edit it could change its own rules.
    pub fn with_protected_file(self, path: &str) -> Self { self.with_protected(crate::ProtectedKind::PolicyFile, Some(path)) }

    /// `with_protected_file` for an optional path.
    pub fn with_protected_files(self, path: Option<&str>) -> Self { self.with_protected(crate::ProtectedKind::PolicyFile, path) }

    /// Another of deskhand's own files the agent may never open, choose or upload, of `kind` (see `protect`); nothing for `None`.
    pub fn with_protected(mut self, kind: crate::ProtectedKind, path: Option<&str>) -> Self {
        if let Some(p) = path { self.protected.add(kind, p); }
        self
    }

    /// Whether `path` (as the engine is about to hand it on) is one of the protected files; sets the detail when it is. The detail says
    /// what kind of file it is and never its path (the caller supplied the path; nothing more is told).
    fn refuse_protected(&mut self, tool: &str, path: &str) -> Result<(), ErrorCode> {
        if let Some(kind) = self.protected.hit(path) {
            self.metrics.policy_blocks += 1;
            self.last_detail = Some(format!("{tool}: that is {}, which the agent may not open or hand to an app. Nothing was done; ask the person", kind.reason()));
            return Err(ErrorCode::PolicyBlocked);
        }
        Ok(())
    }

    /// Judge every waiting request and every unspent approval again under the daemon's policy as it is now: one whose app it
    /// refuses, or one of whose capabilities it denies, is withdrawn (denied by `policy reload`). Never approves anything.
    pub fn recheck_approvals(&mut self) -> usize {
        let now = self.approvals_now();
        let open = self.approvals.open_requests(now);
        let mut out: Vec<(String, String)> = vec![];
        for (view, caps) in open {
            let reason = if self.policy.is_broken() {
                Some("the policy file is not valid, so everything is blocked".to_string())
            } else if !view.app.is_empty() && !self.permits(&self.policy, &view.app) {
                Some(format!("the policy no longer allows {}", shown(&view.app)))
            } else {
                let app = (!view.app.is_empty()).then_some(view.app.as_str());
                let judged: Vec<(Decision, String)> = caps.iter().map(|&c| self.policy_capability(app, c)).collect();
                judged.into_iter().find(|(d, _)| *d == Decision::Deny).map(|(_, r)| format!("the policy now denies it ({r})"))
            };
            if let Some(r) = reason { out.push((view.id, r)); }
        }
        let n = out.len();
        for (id, why) in out { self.approvals.withdraw(now, &id, &format!("policy reload: {why}")); }
        self.sync_approval_metrics();
        n
    }

    /// One capability under the daemon's own policy only (a reload changes that one, not a session's).
    fn policy_capability(&self, app: Option<&str>, cap: Cap) -> (Decision, String) {
        let names = app.map(|a| self.policy_names(a));
        let (deny, allow): (Vec<&str>, Vec<&str>) = names.as_ref().map_or((vec![], vec![]), |(d, a)| (d.iter().map(String::as_str).collect(), a.iter().map(String::as_str).collect()));
        let v = self.policy.capability(cap, &deny, &allow);
        (v.decision, v.rule())
    }
    // ---- end R4.1 capability matrix ----

    pub fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { self.tree_view(app, true) }

    /// The tree with menus closed unless `menus`.
    pub fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        let ticket = self.read_begin(app, menus)?;
        let t0 = Instant::now();
        let fetched = self.platform.tree_view(app, menus);
        self.read_finish(ticket, fetched, t0.elapsed())
    }

    /// The first half of a read (R5.5): the checks (policy, budget) that must pass before the platform is asked
    /// anything. A caller that can make the platform call without holding the engine (the hub, with a
    /// `LiveSource`) does it between this and `read_finish`; `tree_view` is both halves with the call between them.
    /// `Err` here has already ended the activity the begin announced, exactly as a failed `tree_view` did.
    pub fn read_begin(&mut self, app: &str, menus: bool) -> Result<ReadTicket, ErrorCode> {
        self.activity_begin(app);
        self.last_detail = None;
        self.last_read = None;
        match self.check(app).and_then(|()| self.refuse_denied_caps(Some(app), &[Cap::Read])).and_then(|()| self.check_read_budget()) {
            Ok(()) => Ok(ReadTicket { app: app.to_string(), menus, pixels: self.pixels_for(app), pixel_read: None }),
            Err(e) => { self.activity_end::<()>(app, &Err(e)); Err(e) }
        }
    }

    /// The second half: what the platform answered (`fetched`, which took `platform_time`), turned into the engine's
    /// own answer with every counter, note, hint and guard the read always had.
    pub fn read_finish(&mut self, ticket: ReadTicket, fetched: Result<Node, ErrorCode>, platform_time: Duration) -> Result<Node, ErrorCode> {
        if self.platform.platform_calls().is_none() { self.boundary_calls.inc(); }
        let app = ticket.app.clone();
        let r = self.tree_view_after(&ticket.app, ticket.menus, fetched, platform_time, ticket.pixel_read.clone());
        self.activity_end(&app, &r);
        r
    }

    fn tree_view_after(&mut self, app: &str, menus: bool, fetched: Result<Node, ErrorCode>, platform_time: Duration, pre: Option<crate::PixelAnswer>) -> Result<Node, ErrorCode> {
        let t0 = Instant::now();
        let mut node = fetched?;
        // --- app fingerprints: begin (what this read says about the app; no content is looked at)
        if node.children.is_empty() { self.fingerprints.learn(app, Lesson::EmptyTree); }
        { let platform = &self.platform; self.fingerprints.probe_electron(app, || platform.is_electron(app)); }
        // --- app fingerprints: end
        // reading with menus asks for everything; the compact view is the one that follows the dialog
        if !menus { if let Some(d) = node.dialog_scoped() { node = d; self.metrics.dialog_scoped += 1; } }
        // ---- wave4/ocr: the platform sees nothing: ask the fallback, and say clearly where the answer came from.
        // A fallback that cannot read (no permission, no window) leaves the tree empty, with the reason in a note:
        // an empty tree was never an error, and it is not one now.
        let mut from_pixels = false;
        // R4.1: text read from the window's picture is a picture of the app: the `screenshot` capability must allow it (an `ask`
        // cannot be held inside a read, so it skips the fallback too; `pixels_for` took no picture ahead of the lock either)
        let pixels_refused = (node.children.is_empty() && self.pixels.is_some()).then(|| self.capability_verdict(Some(app), Cap::Screenshot)).filter(|(d, _)| *d != Decision::Allow);
        if let Some((d, rule)) = &pixels_refused {
            node.note = Some(format!("no accessibility tree, and the text on the window's picture was not read: the policy says {d} for the screenshot capability ({rule})"));
        }
        if node.children.is_empty() && pixels_refused.is_none() {
            // made already, without the hub lock, when the daemon read the app that way (F5); else here, never waiting for another read of pixels
            let answer = pre.or_else(|| self.pixels_for(app).map(|p| p.try_read(app)));
            if let Some(crate::PixelAnswer { result: read, why, .. }) = answer {
                self.metrics.pixel_reads += 1;
                match read {
                    Ok(read) => {
                        node.children = vec![ocr::region(read, |_| String::new())];
                        node.assign_ids();
                        self.metrics.pixel_fallbacks += 1;
                        from_pixels = true;
                    }
                    Err(ErrorCode::PermissionDenied) => node.note = Some("no accessibility tree, and reading the window's picture needs Screen Recording for the app that runs deskhand: the person can switch it on in System Settings > Privacy & Security > Screen Recording and restart that app (`deskhand doctor --fix` opens the page)".to_string()),
                    Err(code) => node.note = Some(match why {
                        Some(why) => format!("no accessibility tree, and reading the pixels failed: {code}: {why}"),
                        None => format!("no accessibility tree, and reading the pixels failed: {code}"),
                    }),
                }
            }
        }
        if from_pixels { self.remember_pixels(app, &node.children[0], false); } else { self.forget_pixels(app, false); }
        // ---- end wave4/ocr
        // ---- r4.9 diagnostics: attach likely cause + fix step on suspicious reads (never on healthy reads)
        if crate::is_empty_or_near_empty(&node) {
            let cause = self.platform.empty_tree_cause(app)
                .or_else(|| self.fingerprints.learned_electron(app).then_some(crate::EmptyTreeCause::ElectronOptIn));
            if let Some(c) = cause {
                crate::append_note(&mut node, crate::empty_tree_note(c));
            }
        }
        if !menus {
            // also inside a dialog the read was cut down to: a long list in it is cut like any other
            crate::attach_visible_rows_notes(&mut node);
        }
        // ---- end r4.9 diagnostics
        if self.keeps_served() {
            let k = self.key(app);
            match self.platform.page_epoch(app) { Some(e) => { self.served_epoch.insert(k.clone(), e); } None => { self.served_epoch.remove(&k); } }
            self.served.insert(k, (node.clone(), menus));
        }
        let bytes = node.render().len();
        self.metrics.reads += 1;
        self.metrics.read_ms += (platform_time + t0.elapsed()).as_millis() as u64;
        self.metrics.read_bytes += bytes as u64;
        self.charge_read(bytes);
        self.after_read_of(app); // taint guard and shadow policy (wave 2)
        if self.keep_read { self.last_read = Some(node.clone()); }
        Ok(node)
    }

    /// A read that is numbered: the version goes with the tree, and `since` (a version this session was given,
    /// or its latest read) turns the answer into only what changed when that is smaller. The read itself,
    /// policy check and counters are `tree_view`'s; what is kept is what the caller is shown, per session.
    pub fn tree_read(&mut self, app: &str, menus: bool, since: Option<Base>) -> Result<TreeRead, ErrorCode> {
        let tree = self.tree_view(app, menus)?;
        self.number_read(app, menus, tree, since)
    }

    /// `tree_read` after the read: the version, the delta against what the session was shown, the app hint.
    pub fn number_read(&mut self, app: &str, menus: bool, tree: Node, since: Option<Base>) -> Result<TreeRead, ErrorCode> {
        let key = self.key(app);
        let mut read = self.views.read(key, menus, tree, since);
        // --- app fingerprints: the first full read of an app in a session (and a later one, if more has been
        // learned since) says in one short line what is known about it; a delta is never the first read
        if let TreeRead::Full { tree, .. } = &mut read {
            if let Some(hint) = self.fingerprints.hint_for(&self.actor, app, self.platform.shipped_app_hints()) {
                let hint = format!("hint: {hint}");
                tree.note = Some(match tree.note.take() { Some(n) => format!("{n}; {hint}"), None => hint });
            }
        }
        // --- app fingerprints: end
        Ok(read)
    }

    /// An action, whole: `act_begin`, the platform call made here, `act_finish`. What an in-process caller uses; the daemon cuts the same
    /// three steps apart so that the platform call is made without the hub lock (R5.5, F5).
    pub fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        match self.act_begin(app, action) {
            ActStart::Done(r) => r,
            ActStart::Run(job) => {
                let ran = self.act_run_here(&job);
                self.act_finish(job, ran)
            }
        }
    }

    /// The first half of an action (the decision): everything up to the platform call. Policy, stop flag, taint, secrets, budget,
    /// self-heal, the risky gate, approvals, the foreground rule and the focus watch's start are all here, in the order they always
    /// ran. `Done` is a refusal (or an answer) that needed no platform call; `Run` carries everything `act_finish` needs.
    pub fn act_begin(&mut self, app: &str, action: &Action) -> ActStart {
        self.activity_begin(app);
        match self.act_decide(app, action) {
            Ok(job) => ActStart::Run(job),
            Err(e) => {
                let r = Err(e);
                self.activity_end(app, &r);
                ActStart::Done(r)
            }
        }
    }

    /// The platform call of a started action, made here under whatever lock the caller holds: what an action always was. An app that
    /// is to come forward for this one action (`--foreground allow` or `ask`) is brought forward first.
    pub fn act_run_here(&mut self, job: &ActJob) -> ActRan {
        let (app, action) = (job.app.as_str(), &job.action);
        let bring = job.bring.as_ref().map(|_| {
            let r = self.bring_forward(app, action);
            (r, self.last_detail.take())
        });
        // ---- r4.5 secrets: type_secret loads the value here and never puts it on `action`
        let result = if let Some((Err(e), _)) = bring { Err(e) }
            else if let Action::TypeSecret { name } = action { self.dispatch_secret(app, name) }
            else if let Action::Quit = action { self.platform.quit(app, &self.actor_host) } // zoom and quit_app: the platform repeats its check with the session's chain
            else { self.platform.act(app, action) };
        // ---- end r4.5 secrets ----
        ActRan { result, ms: job.t0.elapsed().as_millis() as u64, unlocked: false, detail: None, bring }
    }

    /// For a `type_secret` whose call is made without the hub lock: the value, loaded here under the lock (the binding is judged
    /// again first), for the one call. A refusal puts its reason in the job's detail, where the record step reports it.
    pub fn load_secret(&mut self, job: &mut ActJob) -> Result<Secret, ErrorCode> {
        let Action::TypeSecret { name } = &job.action else { return Err(ErrorCode::InvalidInput) };
        let r = self.loaded_secret(&job.app, name);
        job.detail = self.last_detail.take();
        r
    }

    fn act_decide(&mut self, app: &str, action: &Action) -> Result<ActJob, ErrorCode> {
        self.last_detail = None;
        self.last_approval = None;
        let presented = self.presented_approval.take(); // for this call only, whatever happens to it
        let original = action; // what the agent asked for, before self-heal and anchors move it: what an approval is bound to
        self.pixel_ctx = None; // wave4/ocr
        self.refuse_if_stopped()?;
        self.check(app)?;
        // R4.1: the capabilities the action needs (act, input, foreground), before it costs a budget token, like a policy block
        let action_caps = crate::caps::caps_of_action(action);
        self.refuse_denied_caps(Some(app), &action_caps)?;
        // ---- wave4/ocr: no accessibility element stands behind a text read from pixels
        if let Some(id) = plan::target_of(action).filter(|id| self.is_pixel_id(app, id)) {
            self.last_detail = Some(pixel_unsupported(id));
            return Err(ErrorCode::Unsupported);
        }
        // ---- end wave4/ocr
        // the daemon's policy and the acting session's own (which can be narrower) are held to the same rule
        let unjudgeable = |p: &Policy| p.restricts() && !p.has_allow_list();
        if matches!(action, Action::Launch { .. }) && self.platform.launch_needs_allow() && (unjudgeable(&self.policy) || self.actor_policy.as_ref().is_some_and(unjudgeable)) {
            // a launcher can start another program than the one named, so a deny list cannot judge a launch
            self.metrics.policy_blocks += 1;
            self.last_detail = Some("launching cannot be checked against a deny list (a launcher can start another program); name the desktop id with --allow, or start the app yourself".into());
            return Err(ErrorCode::PolicyBlocked);
        }
        // where a launch cannot be judged by what it starts, the session's own policy must permit the id before it
        // starts too (as the daemon's did above), not only afterwards
        if matches!(action, Action::Launch { .. }) && self.platform.launch_needs_allow() { self.check_actor(app)?; }
        // ---- zoom and quit_app: deskhand's own process and the app that runs the agent are never quit, whatever the
        // policy says; refused before it costs a budget token, like a policy block
        if matches!(action, Action::Quit) { self.refuse_quit_of_own_chain(app)?; }
        // ---- end zoom and quit_app
        // taint guard (wave 2): a session that read untrusted content may only act inside that app; refused
        // before it costs a budget token, like a policy block
        let mut warnings: Vec<String> = self.taint_gate_act(app, action)?.into_iter().collect();
        // ---- r4.5 secrets: a secret with no binding, or a binding that does not cover this app, is
        // refused before it costs a budget token and before the value is loaded
        if let Action::TypeSecret { name } = action { self.gate_secret(app, name)?; }
        // ---- end r4.5 secrets ----
        // R4.1: aiming at a text read from pixels takes a picture: the screenshot capability is judged before a token is spent
        if let Action::Pointer(p) = action { self.refuse_pixel_aim(app, p)?; }
        self.spend_action()?;
        // the element the agent meant, before self-heal moves it: the gate judges that one as well as the one hit
        let meant = risky_meant(action);
        let escalated = self.guards.escalated(&self.actor); // taint raised the risky gate to deny
        let warn_risky = self.guards.warns(&self.actor);
        let mut healed_from = None;
        let mut action = action.clone();
        // ---- wave4/ocr: a pointer end that names a text read from pixels is found again in a fresh read and aimed
        // at as a point, before anything else looks at the ids (self-heal compares accessibility elements)
        let mut pixel_lines: Vec<String> = vec![];
        if let Action::Pointer(p) = &action {
            if let Some((resolved, ctx)) = self.resolve_pixel_spots(app, p)? {
                pixel_lines = ctx.lines.clone();
                self.pixel_ctx = Some(ctx);
                action = Action::Pointer(resolved);
            }
        }
        // ---- end wave4/ocr
        // ---- wave3/windows: which window the id means now (ids are positions), before any gate judges it
        if let Action::Window { id, op, .. } = &action {
            let op = *op;
            op.validate().map_err(|why| { self.last_detail = Some(why); ErrorCode::InvalidInput })?;
            let (now_id, title, from) = self.resolve_window(app, id)?;
            if from.is_some() { self.metrics.heals += 1; }
            healed_from = from;
            action = Action::Window { id: now_id, title: Some(title), op };
        }
        // ---- end wave3/windows
        // An undo is a write of the recorded "before" to the element it was recorded for, once the element is
        // checked to still hold the recorded "after". Self-heal is skipped for it: it must not be pointed at
        // anything but the element that was checked.
        let mut undoing: Option<UndoRecord> = None;
        if matches!(action, Action::Undo) {
            let rec = self.checked_undo(app)?;
            action = Action::SetValue(ElementId(rec.id.clone()), rec.before.clone());
            undoing = Some(rec);
        }
        if self.self_heal && undoing.is_none() {
            // a pointer action may name elements (a drag, two); each is re-aimed the way a single id is
            if let Action::Pointer(p) = action.clone() {
                let mut fresh: Vec<(String, String)> = vec![];
                for s in p.spots() {
                    if let Some(id) = s.element_id() {
                        if let Some(new) = self.heal(app, id)? { fresh.push((id.to_string(), new)); }
                    }
                }
                if !fresh.is_empty() {
                    healed_from = fresh.first().map(|(old, _)| old.clone());
                    self.metrics.heals += fresh.len() as u64;
                    action = Action::Pointer(p.map_elements(|id| fresh.iter().find(|(old, _)| old == id).map_or_else(|| id.to_string(), |(_, new)| new.clone())));
                }
            }
            let id = match &action {
                Action::Click(ElementId(i)) | Action::AppendText(ElementId(i), _) | Action::SetValue(ElementId(i), _) | Action::Perform(ElementId(i), _) => Some(i.clone()),
                Action::TypeText(_) | Action::Key(_) | Action::TypeSecret { .. } => None, // aimed at wherever the caret is, not at an element
                Action::Launch { .. } | Action::Activate | Action::Quit | Action::Menu { .. } | Action::Undo => None, // the app, not an element in it
                Action::Pointer(_) => None, // its elements were re-aimed above
                Action::Window { .. } => None, // resolved by title above
            };
            let healed = match &id { Some(id) => self.heal(app, id)?, None => None };
            if let (Some(new), Some(id)) = (healed, id) {
                healed_from = Some(id);
                self.metrics.heals += 1;
                action = match action {
                    Action::Click(_) => Action::Click(ElementId(new)),
                    Action::AppendText(_, t) => Action::AppendText(ElementId(new), t),
                    Action::SetValue(_, t) => Action::SetValue(ElementId(new), t),
                    Action::Perform(_, v) => Action::Perform(ElementId(new), v),
                    other @ (Action::TypeText(_) | Action::Key(_) | Action::TypeSecret { .. } | Action::Launch { .. } | Action::Activate | Action::Quit | Action::Menu { .. } | Action::Undo | Action::Pointer(_) | Action::Window { .. }) => other,
                };
            }
        }
        let aimed = action.clone(); // what is aimed at once self-heal has moved the ids: what the person is shown and what is bound
        // --- anchored pointer targets: begin. An anchor is turned into a point here, at act time, from the
        // element's bounds in a fresh read (after self-heal has re-aimed the id), never from an earlier read.
        // The backend only ever sees points, so its hit test, foreground and yield-to-human rules apply as usual.
        let mut anchored: Vec<String> = vec![];
        if let Action::Pointer(p) = &action {
            if p.has_anchor() {
                let (resolved, notes) = self.resolve_anchors(app, p)?;
                anchored = notes;
                action = Action::Pointer(resolved);
            }
        }
        // --- anchored pointer targets: end
        let action = &action;
        let mut risky_ask: Option<String> = None;
        if self.risky == RiskyMode::Deny || escalated {
            self.risky_check(app, action, &meant, self.risky != RiskyMode::Deny)?;
        } else if self.risky == RiskyMode::Ask {
            // the same verdict as deny's; a hit is asked about instead of refused, and a read that fails still refuses
            let (v, reads) = self.risky_verdict(app, action, &meant);
            self.metrics.risky_reads += reads;
            if let Some(r) = v? {
                if r.quotes_label { self.note_app_text(app); } // the reason quotes the label
                risky_ask = Some(format!("the risky-action gate (--risky ask) matched: {}", r.what));
            }
        } else if warn_risky {
            // warn mode: the same verdict, but a hit is a warning, and a read that fails is not a refusal
            let (v, reads) = self.risky_verdict(app, action, &meant);
            self.metrics.risky_reads += reads;
            if let Ok(Some(r)) = v {
                self.metrics.taint_warnings += 1;
                if r.quotes_label { self.note_app_text(app); } // the warning quotes the label
                warnings.push(format!("taint warning: this session read content from {}, and --taint-guard enforce would have refused this press: {}", self.guards.state.cross_names(&self.actor), r.what));
            }
        }
        // ---- r4.2 approvals: every gate above has passed, so this is an action that would run. If a rule says ask,
        // it does not run until a person has approved exactly this action (and this is the one place that decides)
        // The gate judges the action as it will be DISPATCHED (self-heal, window and undo resolution and anchors have all been
        // applied above), not the one the agent typed, so what the person approves is what runs. Undo asks if either `undo` or
        // `set_value` is asked about, since it writes a value.
        self.tab_guard(app)?;
        // ---- foreground rule: an app that is not in front is brought forward for this one action (`--foreground allow`, or
        // `ask` once a person approves), only once every gate above has passed and never while the person is using the input
        let bring = self.bring_forward_from(app, action)?;
        let mut asked_before = false;
        // bringing an app forward is an activation: a rule that asks about `activate_app` holds it too
        let bring_kind = bring.as_ref().map(|_| "activate_app");
        let why = [Some(approvals::kind_of(original)), Some(approvals::kind_of(action)), approvals::also_kind_of(original), approvals::also_kind_of(action), bring_kind].into_iter().flatten().find_map(|k| self.ask_policy_why(app, k)).or_else(|| self.capability_ask_why(Some(app), &action_caps)).or(risky_ask);
        let bring_why = match (&bring, self.fg_rule(app)) {
            (Some(prev), ForegroundRule::Ask) if self.foreground_rule == ForegroundRule::Ask => Some(format!("--foreground ask: {} is not in front ({} is)", shown(app), self.visible_name(prev))),
            (Some(prev), ForegroundRule::Ask) => Some(format!("{} (the foreground capability): {} is not in front ({} is)", self.capability_verdict(Some(app), Cap::Foreground).1, shown(app), self.visible_name(prev))),
            _ => None,
        };
        let why = match (why, bring_why) { (Some(w), Some(b)) => Some(format!("{w}; {b}")), (w, b) => w.or(b) };
        if let Some(why) = why {
            asked_before = true;
            self.ask_gate(app, AskedAction { dispatched: action, aimed: &aimed, healed_from: healed_from.as_deref(), undo: undoing.as_ref(), front: bring.as_deref() }, why, presented)?;
        }
        // ---- end r4.2 approvals ----
        self.shadow_act(app, &meant, action, escalated); // preview of stricter rules; changes nothing
        self.absorb_focus(); // what the last action's window saw, now that it is over
        let before = self.platform.frontmost();
        self.act_seq += 1;
        let seq = self.act_seq;
        self.seq_actor.push((seq, self.actor.clone()));
        if self.seq_actor.len() > 64 { self.seq_actor.remove(0); }
        // an action that moves the front by design is not watched for steals: activate, and quitting the app that is in
        // front (the system hands the front to whichever app it picks next, and there is nothing to hand it back to).
        // Quitting an app in the background is watched like any action: a save sheet that pulls it forward is a steal.
        let quitting_front = matches!(action, Action::Quit) && before.as_deref().is_some_and(|b| {
            let name = b.split_once(" [").map_or(b, |(n, _)| n);
            let names = self.names_of(app);
            name.eq_ignore_ascii_case(app) || names.aliases.iter().any(|a| name.eq_ignore_ascii_case(a))
        });
        // an app brought forward for this action is in front on purpose, so that is not watched for steals either
        let wants_front = action.wants_front() || quitting_front || bring.is_some();
        if !wants_front { self.platform.focus_begin(app, seq, before.as_deref()); }
        // a watch with no "before" judges nothing: it only closes the last action's window, which would otherwise take the
        // app coming forward now for a steal by that action (and hand the front back in the middle of this one)
        else if bring.is_some() { self.platform.focus_begin(app, seq, None); }
        let t0 = Instant::now();
        // an app that must be in front for this action to work shares the front with every other action that does (the daemon takes
        // the front lane for it); asked here, with the app, so a backend that answers per action says it once
        let front_needed = self.platform.foreground(app, action) != crate::Foreground::NotNeeded;
        Ok(ActJob {
            app: app.to_string(), action: action.clone(), actor: self.actor.clone(), actor_policy: self.actor_policy.clone(), actor_host: self.actor_host.clone(),
            detail: self.last_detail.take(), warnings, healed_from, anchored, pixel_lines, undoing, bring, rule: self.fg_rule(app), front_needed, asked_before, before, seq, wants_front, t0,
        })
    }

    /// The second half of an action (the record): the platform's answer becomes the engine's. Counters, the focus verdict, undo, taint
    /// and the outcome's wording are all here, as they always were. Other calls may have run since `act_begin`, so whatever an action
    /// leaves behind belongs to (who is acting, its policy, what the last refusal said) is set again first.
    pub fn act_finish(&mut self, job: ActJob, ran: ActRan) -> Result<Outcome, ErrorCode> {
        let ActJob { app, action, actor, actor_policy, actor_host, detail, warnings, healed_from, anchored, pixel_lines, undoing, bring, rule, asked_before, before, seq, wants_front, t0, .. } = job;
        self.set_actor(&actor);
        self.actor_policy = actor_policy;
        self.actor_host = actor_host;
        self.last_detail = detail;
        self.last_approval = None;
        let (app, action) = (app.as_str(), &action);
        let ActRan { result, ms, unlocked, detail: why, bring: brought } = ran;
        // how bringing the app forward went (made by the call step) and what it said, which replaces what the decision had said so far
        let brought = brought.map(|(r, d)| { if d.is_some() { self.last_detail = d; } r });
        if unlocked { self.metrics.unlocked_actions += 1; }
        let r = self.act_record(app, action, result, ms, warnings, healed_from, anchored, pixel_lines, undoing, bring, brought, rule, asked_before, before, seq, wants_front, t0);
        // R4.9: the reason the platform gave on the thread that made the call, unless something already explained it
        if matches!(r, Err(ErrorCode::Unavailable | ErrorCode::NotFound)) && self.last_detail.is_none() { self.last_detail = why; }
        self.activity_end(app, &r);
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn act_record(&mut self, app: &str, action: &Action, result: Result<Outcome, ErrorCode>, ms: u64, warnings: Vec<String>, healed_from: Option<String>, anchored: Vec<String>, pixel_lines: Vec<String>, undoing: Option<UndoRecord>, bring: Option<String>, brought: Option<Result<(), ErrorCode>>, rule: ForegroundRule, asked_before: bool, before: Option<String>, seq: u64, wants_front: bool, t0: Instant) -> Result<Outcome, ErrorCode> {
        // the agent's pointer is shown only for a pointer action the backend delivered: every gate passed (the backend's own
        // check for a window over the point and for the front included), and a bring-forward, if there was one, worked
        if result.is_ok() { self.activity_pointer(app, action); }
        // ---- foreground rule: an app brought forward is not watched like other actions (its coming forward is ours), so a
        // THIRD app taking the front during the action (a link that opened a browser) is judged here, by the rule the focus
        // watch uses: a change of front the person did not make is a steal, counted and charged to the budget like any other.
        // Only the action's own app is ever handed back, so the third app is left in front, as the watch leaves it.
        let stolen_while_brought = match &bring {
            Some(prev) if matches!(brought, Some(Ok(()))) => {
                let now = self.platform.frontmost();
                let idle = self.platform.user_idle_secs().map(Duration::from_secs_f64);
                now.is_some_and(|f| !self.names_app(&f, app) && !self.names_app(&f, prev.split_once(" [").map_or(prev, |(n, _)| n)))
                    && !crate::focus::used_input_since(idle, t0.elapsed())
            }
            _ => false,
        };
        // the front goes back to the app that had it, whether the action worked or not
        let handed = bring.as_ref().map(|prev| self.hand_front_back(app, action, prev, t0));
        if let (Some(prev), Some(brought), Some(handed)) = (&bring, brought, &handed) {
            let prev_name = prev.split_once(" [").map_or(prev.as_str(), |(n, _)| n);
            let (did, code) = match brought { Ok(()) => ("brought forward", "ok".to_string()), Err(e) => ("could not be brought forward", e.as_str().to_string()) };
            if self.brought_forward.len() >= MAX_BROUGHT_FORWARD { self.brought_forward.remove(0); } // nothing drains it in-process
            self.brought_forward.push(crate::BroughtForward { app: app.to_string(), detail: format!("{did} (--foreground {}) for {}; {prev_name} had been in front; {handed}", rule, crate::hub::describe(action)), result: code });
        }
        self.tab_cache.borrow_mut().retain(|(a, _), _| *a != self.actor); // an action may have moved a tab: nothing listed before it holds
        let mut after = self.platform.frontmost();
        if !self.focus_settle.is_zero() && matches!(action, Action::Click(_)) && after == before {
            std::thread::sleep(self.focus_settle);
            after = self.platform.frontmost();
        }
        if !wants_front || bring.is_some() { self.platform.focus_end_for(seq); }

        self.metrics.actions += 1;
        self.metrics.action_ms += ms;
        let stolen = (!wants_front && matches!((&before, &after), (Some(b), Some(a)) if a != b)) || stolen_while_brought;
        if stolen {
            self.metrics.focus_steals += 1;
            self.counted_steals.push(seq);
            if let Some(b) = self.session_budget() { b.note_steal(); }
        }
        let notes = self.take_focus_notes();
        // A name that was not running could not be resolved before launching (and `open -a` takes names the
        // policy may spell differently). Now that it runs, ask again with every name it goes by.
        let result = match (&result, action) {
            (Ok(_), Action::Launch { .. }) => self.check(app).and_then(|()| self.check_actor(app))
                // R4.1: and its capabilities, under every name it goes by (`Code: act=deny` holds a launch of `Visual Studio Code`)
                .and_then(|()| self.refuse_denied_caps(Some(app), &crate::caps::caps_of_action(action)))
                .and_then(|()| if asked_before { Ok(()) } else { self.launch_ask_recheck(app, action) }).and(result),
            _ => result,
        };
        // --- app fingerprints: what the result says about the app (kinds and flags only, never content)
        let was_front = match brought { Some(b) => Some(b.is_ok()), None => before.as_deref().map(|b| b.split_once(" [").map_or(b, |(n, _)| n).eq_ignore_ascii_case(app)) };
        if let Some(l) = crate::app_lesson(action, was_front, result.as_ref().map(|o| o.verified).map_err(|e| *e)) { self.fingerprints.learn(app, l); }
        // --- app fingerprints: end
        match result {
            Ok(mut o) => {
                let changed = o.undo.take();
                match undoing {
                    Some(rec) => {
                        // the write put the value back: that entry is spent, and putting it back is not itself kept
                        let key = self.key(app);
                        self.undo.pop(&key);
                        o.summary = format!("undid the last change to {} ({}); {}", rec.id, rec.role, o.summary);
                    }
                    None => if let Some(rec) = changed { let key = self.key(app); o.undoable = self.undo.keep(key, rec); },
                }
                o.elapsed_ms = ms;
                o.focus_stolen = stolen;
                if !notes.is_empty() {
                    o.summary = format!("{} [focus: {}]", o.summary, notes.join("; "));
                } else if let (true, Some(b), Some(a)) = (stolen && !wants_front && bring.is_none(), &before, &after) {
                    // seen by comparing the front before and after, with no sampled event to say when: name it and, where the delivery
                    // rules deskhand out, say whose doing it was
                    o.summary = format!("{} [focus: {} came to the front while the action ran (it had been {}){}]", o.summary, self.visible_name(a), self.visible_name(b), steal_cause(o.delivery.as_deref(), action));
                }
                if let Some(old) = healed_from {
                    o.summary = format!("{} (healed from {old})", o.summary);
                    o.healed_from = Some(old);
                }
                if let Some(h) = &handed { o.summary = format!("{} [foreground: brought {} forward for this action (--foreground {}); {h}]", o.summary, shown(app), rule); }
                if !anchored.is_empty() { o.summary = format!("{} [anchor {}]", o.summary, anchored.join("; ")); }
                if !pixel_lines.is_empty() { o.summary = format!("{} [ocr {}]", o.summary, pixel_lines.join("; ")); } // wave4/ocr
                if !o.verified {
                    self.metrics.unverified_actions += 1;
                }
                if !warnings.is_empty() { o.summary = format!("{} [{}]", o.summary, warnings.join("; ")); }
                // what the outcome shows the model (the value it changed, the menu title it chose) is the app's text
                if outcome_shows_app_text(action, &o) { self.note_app_text(app); }
                Ok(o)
            }
            Err(e) => {
                if e == ErrorCode::VerifyFailed {
                    self.metrics.verify_failures += 1;
                }
                // ---- foreground rule: what happened to the front, after whatever the failure itself says
                if let (Some(h), Some(b)) = (&handed, brought) {
                    let what = match (b, e) {
                        (Err(_), _) => None, // the bring-forward said why
                        (Ok(()), ErrorCode::ForegroundRequired) => Some(format!("{} was brought forward for this action (--foreground {}) and it was still refused: another app's window is over that point, or the app lost the front before the action went out (bringing it forward again will not move that window; ask the person)", shown(app), rule)),
                        (Ok(()), _) => Some(format!("{} was brought forward for this action (--foreground {}) and the action failed ({e})", shown(app), rule)),
                    };
                    let parts: Vec<String> = [self.last_detail.take(), what, Some(h.clone())].into_iter().flatten().collect();
                    self.last_detail = Some(parts.join("; "));
                }
                // ---- wave3/windows: say how the window ended up, in numbers only (no title is quoted)
                if let Action::Window { id, title, op } = action {
                    let now = if matches!(e, ErrorCode::VerifyFailed | ErrorCode::Conflict) { self.window_now(app, id, title.as_deref()) } else { None };
                    if let Some(d) = crate::window_failure_detail(op, e, now.as_ref()) { self.last_detail = Some(d); }
                }
                // ---- end wave3/windows
                // ---- zoom and quit_app: an app that was asked to quit and did not is still running, said plainly
                if matches!(action, Action::Quit) {
                    if let Some(d) = crate::quit::failure_detail(e) { self.last_detail = Some(d); }
                }
                // ---- end zoom and quit_app
                if e == ErrorCode::Unsupported && self.last_detail.is_none() {
                    if let Some(d) = self.platform.unsupported_detail(action) { self.last_detail = Some(d); }
                }
                Err(e)
            }
        }
    }

    // ---- zoom and quit_app ----
    /// Quitting the process that runs deskhand, or the app that runs the agent, is refused (see `quit::protected`).
    fn refuse_quit_of_own_chain(&mut self, app: &str) -> Result<(), ErrorCode> {
        match self.quit_refusal_now(app) {
            None => Ok(()),
            Some(why) => {
                self.metrics.policy_blocks += 1;
                self.last_detail = Some(crate::quit::refusal_detail(&why));
                Err(ErrorCode::PolicyBlocked)
            }
        }
    }

    /// Why this app may not be quit now, or `None`: a system component (by any name it goes by), or deskhand itself or
    /// the app that runs the agent (by the processes above this one and above the session's client).
    fn quit_refusal_now(&self, app: &str) -> Option<String> {
        let names = self.names_of(app);
        let all: Vec<&str> = std::iter::once(names.asked.as_str()).chain(names.aliases.iter().map(String::as_str)).chain(names.own.as_deref()).collect();
        if crate::quit::hard_denied(&all) { return Some(crate::quit::hard_deny_detail()); }
        // a session whose list of client processes overflowed cannot show that this app is not its host's: refused, and it says so
        if self.actor_host_saturated { return Some(crate::quit::saturated_detail()); }
        self.platform.quit_refusal(app, &self.actor_host)
    }
    // ---- end zoom and quit_app ----
}

// ---- wave4/ocr ----
/// A text read from pixels as the agent was shown it: the text and where it was.
type SeenText = (String, Option<Bounds>);

/// The pixel targets of one pointer action, found in a read made for it.
struct PixelCtx {
    /// Each id the agent named that is a text read from pixels.
    hits: HashMap<String, PixelHit>,
    /// One line per target for the result: the id and the point, never the text.
    lines: Vec<String>,
}

struct PixelHit {
    /// The text as the agent read it.
    served_text: String,
    /// The text as the fresh read has it: the same words, and where it is now.
    now: Node,
    /// Everything that read held (the window and each text in it), to judge what else is under the point.
    region: std::sync::Arc<Node>,
}

/// Whether a read's answer calls for the empty-tree fallback (`tree_view_after`): its tree has nothing in it. Cutting the tree down to an
/// open dialog (the compact view) never empties it, so the answer is the same before and after that cut, whichever view was asked for.
fn needs_pixels(node: &Node, _menus: bool) -> bool { node.children.is_empty() }

/// What a press, `set_value` or `perform` on a text read from pixels answers.
fn pixel_unsupported(id: &str) -> String {
    format!("{} is text read from pixels (OCR): no accessibility element stands behind it, so press, set_value, append_text and perform cannot reach it. Aim a pointer tool at it instead (click_at, hover, scroll or drag with this `id`), or at a point", crate::token(id))
}

impl<P: Platform> Engine<P> {
    fn is_pixel_id(&self, app: &str, id: &str) -> bool {
        self.pixel_seen.get(&self.key(app)).is_some_and(|m| m.contains_key(id))
    }

    fn names_pixels(&self, app: &str, p: &Pointer) -> bool {
        p.spots().into_iter().filter_map(Spot::element_id).any(|id| self.is_pixel_id(app, id))
    }

    /// Remember what a read of pixels showed under the ids it showed it by. `explicit`: the `ocr` tool's read
    /// (`o0`, ...), which does not replace a fallback read's ids or the other way round.
    fn remember_pixels(&mut self, app: &str, region: &Node, explicit: bool) {
        let key = self.key(app);
        let seen = self.pixel_seen.entry(key).or_default();
        seen.retain(|id, _| id.starts_with('o') != explicit);
        for c in region.children.iter().filter(|c| c.role == ocr::ROLE) {
            seen.insert(c.id.clone(), (c.title.clone(), c.bounds));
        }
    }

    /// A read that did not come from pixels: the ids of the last fallback read mean something else now.
    fn forget_pixels(&mut self, app: &str, explicit: bool) {
        let key = self.key(app);
        if let Some(seen) = self.pixel_seen.get_mut(&key) {
            seen.retain(|id, _| id.starts_with('o') != explicit);
            if seen.is_empty() { self.pixel_seen.remove(&key); }
        }
    }

    /// The `ocr` tool's pixel provider for `app`, or why the app is not read that way. The ids its read shows are its own (`o0`, `o1`,
    /// ...) so they cannot be taken for the ids of an accessibility tree (`CapJob::read_pixels`; counted and remembered by the record step).
    fn ocr_source(&self, app: &str) -> Result<crate::PixelSource, String> {
        let Some(src) = &self.pixels else {
            return Err("this platform has no way to read text from pixels (macOS reads with Vision, Windows with Windows.Media.Ocr, Linux with tesseract)".into());
        };
        if !self.platform.pixels_allowed(app) {
            return Err("this app is read through the browser tools (browser_snapshot, browser_read), where the site policy applies, not from a picture of its window".into());
        }
        Ok(src.clone())
    }

    /// Find again, in a read made now, every text a pointer action names that was read from pixels, and turn each end
    /// that names one into the point it is at (the centre of its box, or the spot an anchor names inside it). One
    /// read serves a whole drag. `None` when the action names none. The read is the engine's own, like a self-heal
    /// read: it costs a read token, it is not charged by size and not shown to the model. A text that is gone, or
    /// that reads the same in several places with none where it was, is refused, with the reason as the detail.
    /// R4.1: finding a text read from pixels again takes a picture of the window, so it needs the screenshot capability as it
    /// stands now (a reload may have denied it since the id was read): refused, nothing photographed, rather than held for an
    /// approval. Nothing to judge when the pointer names no such text.
    fn refuse_pixel_aim(&mut self, app: &str, p: &Pointer) -> Result<(), ErrorCode> {
        if !p.spots().into_iter().filter_map(Spot::element_id).any(|id| self.is_pixel_id(app, id)) { return Ok(()); }
        let (d, rule) = self.capability_verdict(Some(app), Cap::Screenshot);
        if d == Decision::Allow { return Ok(()); }
        self.metrics.policy_blocks += 1;
        self.last_detail = Some(format!("aiming at text read from the window's picture takes a new picture, and the policy says {d} for the screenshot capability ({rule}): nothing was photographed or sent. Click a point, or an element from read_tree"));
        Err(ErrorCode::PolicyBlocked)
    }

    fn resolve_pixel_spots(&mut self, app: &str, p: &Pointer) -> Result<Option<(Pointer, PixelCtx)>, ErrorCode> {
        let mut ids: Vec<String> = vec![];
        for id in p.spots().into_iter().filter_map(Spot::element_id) {
            if self.is_pixel_id(app, id) && !ids.iter().any(|i| i == id) { ids.push(id.to_string()); }
        }
        if ids.is_empty() { return Ok(None); }
        self.refuse_pixel_aim(app, p)?;
        self.check_read_budget()?;
        let Some(provider) = &self.pixels else { return Err(ErrorCode::Unsupported) };
        // made already without the hub lock when the daemon could (F5); else here, never waiting for another read of pixels
        let answer = match self.prefetched_pixels(app) { Some(a) => a, None => provider.try_read(app) };
        let read = match answer.result {
            Ok(r) => r,
            Err(code) => { if answer.why.as_deref() == Some(crate::pixels::BUSY) { self.last_detail = answer.why; } return Err(code); }
        };
        self.metrics.pixel_reads += 1;
        let region = std::sync::Arc::new(ocr::region(read, |i| i.to_string()));
        let mut hits = HashMap::new();
        for id in ids {
            let (text, was) = self.pixel_seen.get(&self.key(app)).and_then(|m| m.get(&id)).cloned().expect("named by is_pixel_id");
            match ocr::refind(&region.children, &text, was) {
                Ok(n) => { hits.insert(id, PixelHit { served_text: text, now: n.clone(), region: std::sync::Arc::clone(&region) }); }
                Err(ocr::Refind::Gone) => {
                    self.last_detail = Some(format!("the text read at {} is not in the window now (it changed or scrolled away); read the app again (ocr) for current ids. Nothing was sent", crate::token(&id)));
                    return Err(ErrorCode::NotFound);
                }
                Err(ocr::Refind::Ambiguous(n)) => {
                    self.last_detail = Some(format!("the text read at {} now reads the same in {n} places and none is where it was, so deskhand cannot tell which is meant; read the app again (ocr) or click a point. Nothing was sent", crate::token(&id)));
                    return Err(ErrorCode::Conflict);
                }
            }
        }
        let mut lines = vec![];
        let mut detail = None;
        let resolved = p.try_map_spots(|s| {
            let (id, anchor) = match s { Spot::Element(ElementId(id)) => (id, None), Spot::Anchor(a) => (&a.id.0, Some(a)), Spot::Point { .. } => return Ok(s.clone()) };
            let Some(hit) = hits.get(id) else { return Ok(s.clone()) };
            let at = match anchor {
                None => hit.now.bounds.map(|b| b.center()).ok_or(AnchorError::NoBounds),
                Some(a) => a.resolve(hit.now.bounds),
            };
            match at {
                Ok((x, y)) => { lines.push(format!("{} -> ({x}, {y})", crate::token(id))); Ok(Spot::Point { x, y }) }
                Err(e) => { detail = Some(format!("{} ({})", e.explain(), crate::token(id))); Err(e.code()) }
            }
        });
        match resolved {
            Ok(r) => Ok(Some((r, PixelCtx { hits, lines }))),
            Err(code) => { self.last_detail = detail; Err(code) }
        }
    }

    /// The risky gate for one pointer end that was a text read from pixels, at the point `(x, y)` it was resolved to.
    /// Judged: the text as the agent read it and as it reads now (like any label, `risky_node`); everything read from
    /// pixels under the point (a risky word in a box that overlaps it counts, and so does a read that left texts out);
    /// and, when the app has an accessibility tree, that tree at the point exactly as for a click at a point. With no
    /// tree the pixels are all there is to judge by, so a read with no positions or an unplaced text is refused.
    fn pixel_verdict(&self, app: &str, hit: &PixelHit, x: i32, y: i32) -> (Result<Option<RiskyReason>, ErrorCode>, u64) {
        let label = crate::risky_title(&hit.served_text).or_else(|| risky_node(&hit.now));
        if let Some(h) = label {
            return (Ok(Some(RiskyReason { what: h.explain(), refusal: "Pressing it was refused", quotes_label: true, hit: Some(h) })), 0);
        }
        let judged = |p: crate::PointRisk, what: &str| match p {
            crate::PointRisk::Clear => None,
            crate::PointRisk::Risky(h) => Some(RiskyReason { what: format!("a press at ({x}, {y}) lands on {what}: {}", h.explain()), refusal: "The action was refused", quotes_label: true, hit: Some(h) }),
            crate::PointRisk::Unplaced(why) => Some(RiskyReason { what: format!("{why}, so deskhand cannot tell what a press at ({x}, {y}) would hit (with the gate on, a press is refused unless what is there is shown)"), refusal: "The action was refused", quotes_label: false, hit: None }),
        };
        if let Some(r) = judged(crate::risky_at_point(&hit.region, x, y), "text read from pixels") { return (Ok(Some(r)), 0); }
        match self.platform_tree(app) {
            Err(e) => (Err(e), 1),
            Ok(t) if t.children.is_empty() => (Ok(None), 1),
            Ok(t) => (Ok(judged(crate::risky_at_point(&t, x, y), "a control")), 1),
        }
    }

    /// What `act` would do with a pointer action that names texts read from pixels: found again in a read made now,
    /// the point it would press, what the risky gate would say, whether the app needs to be in front. Nothing is sent.
    fn plan_pixel_pointer(&mut self, app: &str, action: &Action, p: &Pointer, forecast: &mut Option<String>) -> Result<Plan, ErrorCode> {
        let (resolved, ctx) = match self.resolve_pixel_spots(app, p) {
            Ok(Some(r)) => r,
            Ok(None) => return Ok(Plan::refused(app, action, ErrorCode::Unsupported, "no text read from pixels is named")),
            Err(code) => {
                let why = self.last_detail.take().unwrap_or_else(|| format!("the text could not be found again: {code}"));
                return Ok(Plan::refused(app, action, code, why));
            }
        };
        let aimed = Action::Pointer(resolved);
        let lines = ctx.lines.join("; ");
        if self.risky != RiskyMode::Allow || self.guards.tracks() {
            let meant = risky_meant(action);
            self.pixel_ctx = Some(ctx);
            let (v, _) = self.risky_verdict(app, &aimed, &meant);
            self.pixel_ctx = None;
            if let Some(why) = v?.map(|r| r.what) {
                if self.risky == RiskyMode::Deny { return Ok(Plan::refused(app, action, ErrorCode::RiskyBlocked, format!("{why}; the risky-action gate (--risky deny) would refuse it"))); }
                *forecast = Some(why);
            }
        }
        let facts = Facts { self_heal: self.self_heal, heal: Heal::Unchecked, foreground: self.platform.foreground(app, &aimed), rule: self.fg_rule(app) };
        let mut planned = plan::plan(app, &Node::new("", "AXApplication"), &aimed, &facts);
        planned.action = crate::hub::describe(action);
        planned.notes.push(format!("the point ({lines}) comes from reading the window's pixels now: the text is found again by what it says and where it was"));
        Ok(planned)
    }
}
// ---- end wave4/ocr ----

// ---- wave3/windows ----
impl<P: Platform> Engine<P> {
    /// The app's windows, read now for the engine's own use (not charged, not shown to the model, like a
    /// self-heal read).
    fn window_list(&self, app: &str) -> Result<Vec<crate::WindowInfo>, ErrorCode> {
        let r = match self.prefetched_windows(app) { Some(r) => r, None => self.platform.capability(&Capability::Windows { app: app.to_string() }) };
        match r? {
            CapResult::Windows { windows } => Ok(windows),
            _ => Err(ErrorCode::Unsupported),
        }
    }

    /// The window `id` names now and the title it has, and the id the agent used when another window has the
    /// title it listed. A refusal carries the reason as the error detail.
    fn resolve_window(&mut self, app: &str, id: &str) -> Result<(String, String, Option<String>), ErrorCode> {
        self.metrics.heal_reads += 1;
        let fresh = match self.window_list(app) {
            // a session that has no window management says why, as it does for a listing (a Wayland session)
            Err(ErrorCode::Unsupported) => { self.last_detail = self.platform.unsupported_detail(&Action::Window { id: id.to_string(), title: None, op: crate::WindowOp::Raise }); return Err(ErrorCode::Unsupported); }
            r => r?,
        };
        let listed = self.windows_served.get(&self.key(app)).and_then(|l| l.iter().find(|w| w.id == id)).cloned();
        match crate::resolve_window(id, listed.as_ref(), &fresh) {
            Ok(r) => { let w = &fresh[r.index]; Ok((w.id.clone(), w.title.clone(), r.healed_from)) }
            Err((code, why)) => { self.last_detail = Some(why); Err(code) }
        }
    }

    /// The window `id` was when this actor last listed the app's windows (R7.6: a window lease checks the id against it).
    pub(crate) fn served_window(&self, app: &str, id: &str) -> Option<crate::WindowInfo> {
        self.windows_served.get(&self.key(app)).and_then(|l| l.iter().find(|w| w.id == id)).cloned()
    }

    /// The window as it is now, for a failure's detail (`None` when it cannot be found again).
    fn window_now(&self, app: &str, id: &str, title: Option<&str>) -> Option<crate::WindowInfo> {
        let list = self.window_list(app).ok()?;
        list.into_iter().find(|w| w.id == id && title.is_none_or(|t| t == w.title))
    }

    /// What `act` would do with a window operation, from a read made now: which window, whether the operation
    /// can work in its state, whether the risky gate would refuse a close. Nothing is changed.
    fn plan_window(&mut self, app: &str, action: &Action, id: &str, op: &crate::WindowOp, forecast: &mut Option<String>) -> Result<Plan, ErrorCode> {
        if let Err(why) = op.validate() { return Ok(Plan::refused(app, action, ErrorCode::InvalidInput, why)); }
        let fresh = match self.window_list(app) {
            Err(ErrorCode::Unsupported) => return Ok(Plan::refused(app, action, ErrorCode::Unsupported, "this platform has no window management")),
            r => r?,
        };
        self.charge_read(crate::window::render(app, &fresh).len());
        let listed = self.windows_served.get(&self.key(app)).and_then(|l| l.iter().find(|w| w.id == id)).cloned();
        let r = match crate::resolve_window(id, listed.as_ref(), &fresh) {
            Ok(r) => r,
            Err((code, why)) => return Ok(Plan::refused(app, action, code, why)),
        };
        let w = &fresh[r.index];
        let at = format!("window [{}] {}", crate::token(&w.id), crate::quote_title(&w.title));
        if let Some((code, why)) = crate::window::refuse(op, w) { return Ok(Plan::refused(app, action, code, format!("{at}: {why}"))); }
        if matches!(op, crate::WindowOp::Close) && (self.risky != RiskyMode::Allow || self.guards.tracks()) {
            if let Some(risk) = crate::close_risk(w, Some(&w.title)) {
                if self.risky == RiskyMode::Deny {
                    return Ok(Plan::refused(app, action, ErrorCode::RiskyBlocked, format!("{}; the risky-action gate (--risky deny) would refuse closing it", risk.what)));
                }
                *forecast = Some(risk.what);
            }
        }
        let mut p = match crate::window::already(op, w) {
            Some(why) => Plan::would(app, action, format!("do nothing to {at}: {why}")),
            None => Plan::would(app, action, format!("{} {at}; read back to verify", op.describe())),
        };
        p.target = Some(at);
        if let Some(from) = r.healed_from { p.healed_to = Some(w.id.clone()); p.notes.push(format!("{} now names another window: the one listed as {from} was found by its title", crate::token(&w.id))); }
        match op {
            crate::WindowOp::Raise => {
                // a backend that cannot raise inside an app (Windows, X11) needs the app in front: the same rule as a key chord
                let front = self.platform.foreground(app, action);
                if front == crate::Foreground::NotNeeded {
                    p.notes.push("the app is not activated: the window comes forward inside the app, and the app may stay behind others".into());
                }
                let target = p.target.take();
                p = plan::window_front(p, app, action, front, self.fg_rule(app));
                if p.target.is_none() { p.target = target; }
            }
            crate::WindowOp::Close => p.notes.push("closing can lose unsaved work and deskhand does not check for it; the close button is pressed, never a key".into()),
            _ => {}
        }
        p.notes.push("held back, with nothing changed, while the person is using the keyboard or mouse".into());
        Ok(p)
    }
}
// ---- end wave3/windows ----

// --- anchored pointer targets: begin
impl<P: Platform> Engine<P> {
    /// Replace every anchor of `p` by the point it names inside its element's bounds as they are in a read
    /// made now (the compact view, then the full one for an element that is only in that). One read serves
    /// a whole drag. Returns the action with points, and one line per anchor for the result. A refusal
    /// carries the reason as the error detail.
    fn resolve_anchors(&mut self, app: &str, p: &Pointer) -> Result<(Pointer, Vec<String>), ErrorCode> {
        let mut tree: Option<(Node, bool)> = None; // the read, and whether it is the full one
        let mut lines = vec![];
        let resolved = p.resolve_anchors(|a| {
            let id = a.id.0.as_str();
            if tree.is_none() { tree = Some((self.platform_tree_view(app, false)?, false)); }
            if tree.as_ref().is_some_and(|(t, full)| !full && t.find_by_id(id).is_none()) { tree = Some((self.platform_tree_view(app, true)?, true)); }
            let at = tree.as_ref().and_then(|(t, _)| t.find_by_id(id)).ok_or(AnchorError::Gone).and_then(|n| a.resolve(n.bounds));
            match at {
                Ok((x, y)) => { lines.push(format!("{} -> ({x}, {y})", a.describe())); Ok((x, y)) }
                Err(e) => { self.last_detail = Some(format!("{} ({})", e.explain(), a.describe())); Err(e.code()) }
            }
        })?;
        Ok((resolved, lines))
    }
}
// --- anchored pointer targets: end

impl<P: Platform> Engine<P> {
    /// A fresh read in which to look for the element `id` (the compact view, then the full one: an element
    /// in a menu or scrolled out of view is only in the second).
    fn read_for(&mut self, app: &str, id: Option<&str>) -> Result<Node, ErrorCode> {
        let t = self.platform_tree_view(app, false)?;
        match id {
            Some(id) if t.find_by_id(id).is_none() => self.platform_tree_view(app, true),
            _ => Ok(t),
        }
    }

    /// The newest undo record of this session and app, if its element still holds what the change left. A
    /// record that no longer fits is dropped (nothing would make it fit again): `NotFound` if the element is
    /// gone or none was kept, `Conflict` if its value changed since. A read that fails keeps the record.
    fn checked_undo(&mut self, app: &str) -> Result<UndoRecord, ErrorCode> {
        let key = self.key(app);
        let rec = self.undo.last(&key).cloned().ok_or(ErrorCode::NotFound)?;
        let tree = self.read_for(app, Some(&rec.id))?;
        match undo::check(&rec, tree.find_by_id(&rec.id)) {
            Ok(()) => Ok(rec),
            Err(why) => {
                self.undo.pop(&key);
                Err(match why { Refusal::Gone => ErrorCode::NotFound, Refusal::ChangedSince => ErrorCode::Conflict })
            }
        }
    }

    /// Follow a menu path the way the platform would, one level read per title.
    fn menu_walk(&self, app: &str, path: &[String], goal: Goal) -> Result<menu::Found<Vec<String>>, MenuError> {
        menu::walk(path, goal, |at: Option<&Vec<String>>| {
            let at = at.cloned().unwrap_or_default();
            match self.platform.capability(&Capability::MenuList { app: app.to_string(), path: at.clone() })? {
                CapResult::Menu { items, .. } => Ok(items.into_iter().map(|i| {
                    let mut p = at.clone();
                    p.push(i.title.trim().to_string());
                    (i, p)
                }).collect()),
                _ => Err(ErrorCode::Unsupported),
            }
        })
    }

    /// What `act` would do with this action right now, changing nothing: the target is looked up in a fresh
    /// read, checked against the role, the policy and (where self-heal keeps a record) against what was read
    /// before, and the answer is a `Plan`. Nothing is written, pressed, typed or started. A blocked app is a
    /// refused plan, not an error, and is never read.
    /// `forecast` is set to what the risky gate would say about the action when it is on or the taint guard may
    /// raise it, for `plan` to use.
    // ---- r4.5 secrets ----
    /// The names a binding is compared with: the name asked for and every alias, folded the way a deny is.
    fn secret_names(&self, app: &str) -> Vec<String> {
        // the name asked for and the app's OWN name, built the way an allow-list is (never the aliases: a helper
        // inside a bound app goes by the outer app's name as an alias and must not receive its secrets)
        let mut names = vec![app.to_string()];
        if let Some(own) = self.platform.own_name(app) {
            if !names.iter().any(|n| n == &own) { names.push(own); }
        }
        names
    }

    fn gate_secret(&mut self, app: &str, name: &str) -> Result<(), ErrorCode> {
        if !valid_secret_name(name) {
            self.last_detail = Some("a secret name is 1 to 64 characters: letters, digits, '.', '_' or '-'".into());
            return Err(ErrorCode::InvalidInput);
        }
        let names = self.secret_names(app);
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        match self.secrets.bound_apps(name) {
            None => {
                self.last_detail = Some(format!("secret {name} has no binding; pass --secret-bind {name}=App to name the apps that may receive it"));
                Err(ErrorCode::PolicyBlocked)
            }
            Some(apps) if !binding_allows(apps, &refs) => {
                self.last_detail = Some(format!("secret {name} is not bound to {}", shown(app)));
                Err(ErrorCode::PolicyBlocked)
            }
            Some(_) => Ok(()),
        }
    }

    fn secret_plan(&mut self, app: &str, action: &Action, name: &str) -> Plan {
        if let Err(e) = self.gate_secret(app, name) {
            let why = self.last_detail.take().unwrap_or_else(|| e.to_string());
            return Plan::refused(app, action, e, why).with_note_pub("the binding does not allow it; the secret was not read");
        }
        Plan::would(app, action, format!("type secret {name} into {}", shown(app)))
            .with_note_pub("the binding allows this app")
            .with_note_pub("the secret is not read for a dry run")
            .with_note_pub("only a text field or a secure text field; anything else is refused when it runs")
            .with_note_pub("held back, with nothing sent, while the person is using the keyboard or mouse")
    }

    /// The value of secret `name` for `app`, after the binding is judged once more (so a later edit that skips the early gate still
    /// cannot type an unbound secret) and the value is known to be non-empty text. A refusal says why in the detail.
    fn loaded_secret(&mut self, app: &str, name: &str) -> Result<Secret, ErrorCode> {
        self.gate_secret(app, name)?;
        let secret = match self.secrets.load(name) {
            Ok(s) => s,
            Err(e) => {
                self.last_detail = Some(self.secrets.failure(name, e));
                return Err(e);
            }
        };
        if secret.char_count() == 0 || secret.as_str().is_empty() {
            drop(secret);
            self.last_detail = Some(format!("secret {name} is empty or not text"));
            return Err(ErrorCode::InvalidInput);
        }
        Ok(secret)
    }

    fn dispatch_secret(&mut self, app: &str, name: &str) -> Result<Outcome, ErrorCode> {
        let secret = self.loaded_secret(app, name)?;
        let n = secret.char_count();
        let result = self.platform.type_secret(app, &secret);
        let sealed = result.map(|o| seal_outcome(app, name, n, o, &secret));
        drop(secret);
        sealed
    }

    // ---- end r4.5 secrets ----

    fn plan_base(&mut self, app: &str, action: &Action, forecast: &mut Option<String>) -> Result<Plan, ErrorCode> {
        if !self.permits(&self.policy, app) {
            self.metrics.policy_blocks += 1;
            return Ok(Plan::refused(app, action, ErrorCode::PolicyBlocked, "the policy does not allow this app; it was not read"));
        }
        // R4.1: a capability the action needs that the policy denies, or `read` (a plan reads the app, and says what it found)
        let needs: Vec<Cap> = std::iter::once(Cap::Read).chain(crate::caps::caps_of_action(action)).collect();
        if let Some((c, rule)) = needs.into_iter().map(|c| (c, self.capability_verdict(Some(app), c))).find(|(_, (d, _))| *d == Decision::Deny).map(|(c, (_, r))| (c, r)) {
            self.metrics.policy_blocks += 1;
            return Ok(Plan::refused(app, action, ErrorCode::PolicyBlocked, format!("the policy denies the {c} capability for {}: {rule}; it was not read", shown(app))));
        }
        // what the real call would answer before it looked at anything: a stop, a limit on reads
        if self.is_stopped() {
            return Ok(Plan::refused(app, action, ErrorCode::Stopped, "the person pressed Escape twice: every action is refused until they resume (`deskhand resume`); reads still work"));
        }
        // ---- r4.5 secrets: the binding is judged without reading the app or the secret
        if let Action::TypeSecret { name } = action {
            return Ok(self.secret_plan(app, action, name));
        }
        // ---- end r4.5 secrets ----
        self.check_read_budget()?;
        match action {
            Action::Menu { path } => {
                if self.risky != RiskyMode::Allow || self.guards.tracks() {
                    if let Some(h) = path.last().and_then(|t| crate::risky_title(t)) {
                        if self.risky == RiskyMode::Deny {
                            return Ok(Plan::refused(app, action, ErrorCode::RiskyBlocked, format!("{}; the risky-action gate (--risky deny) would refuse choosing it", h.explain())));
                        }
                        *forecast = Some(h.explain());
                    }
                }
                return Ok(plan::menu_plan(app, action, self.menu_walk(app, path, Goal::Choose)));
            }
            Action::Window { id, op, .. } => return self.plan_window(app, action, id, op, forecast), // wave3/windows
            // ---- zoom and quit_app: judged without reading the app (it is about to not be there)
            Action::Quit => {
                if let Some(why) = self.quit_refusal_now(app) {
                    return Ok(Plan::refused(app, action, ErrorCode::PolicyBlocked, crate::quit::refusal_detail(&why)));
                }
                if self.risky == RiskyMode::Deny || self.guards.tracks() {
                    if let Some(h) = crate::risky_title(app) {
                        if self.risky == RiskyMode::Deny {
                            return Ok(Plan::refused(app, action, ErrorCode::RiskyBlocked, format!("{}; the risky-action gate (--risky deny) would refuse quitting it", h.explain())));
                        }
                        *forecast = Some(h.explain());
                    }
                }
                return Ok(plan::quit_plan(app, action));
            }
            // ---- end zoom and quit_app
            Action::Undo => {
                let key = self.key(app);
                let Some(rec) = self.undo.last(&key).cloned() else { return Ok(plan::undo_plan(app, action, None, Ok(()))) };
                let tree = self.read_for(app, Some(&rec.id))?;
                let now = undo::check(&rec, tree.find_by_id(&rec.id));
                return Ok(plan::undo_plan(app, action, Some(&rec), now));
            }
            _ => {}
        }
        // ---- wave4/ocr: a text read from pixels is aimed at by position only
        if let Some(id) = plan::target_of(action).filter(|id| self.is_pixel_id(app, id)) {
            return Ok(Plan::refused(app, action, ErrorCode::Unsupported, pixel_unsupported(id)));
        }
        if let Action::Pointer(p) = action {
            if self.names_pixels(app, p) { return self.plan_pixel_pointer(app, action, p, forecast); }
        }
        // ---- end wave4/ocr
        let id = plan::target_of(action).or_else(|| match action {
            Action::Pointer(p) => p.spots().into_iter().find(|s| matches!(s, Spot::Anchor(_))).and_then(|s| s.element_id()),
            _ => None,
        });
        // a launch starts the app, so there may be nothing to read yet
        let tree = if matches!(action, Action::Launch { .. }) {
            Node::new("", "AXApplication")
        } else {
            let t = self.read_for(app, id)?;
            self.charge_read(t.render().len());
            t
        };
        // --- anchored pointer targets: begin. Self-heal would re-aim an anchor's id before acting, so the forecast
        // is made for the id it would use, and refused if it would be refused.
        let healed_pointer;
        let mut anchor_note = None;
        let action = match action {
            Action::Pointer(p) if p.has_anchor() && self.self_heal => {
                let mut gone = None;
                let q = p.map_elements(|id| match self.expected(app, id) {
                    None => id.to_string(),
                    Some(exp) => heal_target(&tree, &exp).map_or_else(|| { gone.get_or_insert(id.to_string()); id.to_string() }, |n| n.id.clone()),
                });
                if let Some(id) = gone {
                    return Ok(Plan::refused(app, action, ErrorCode::NotFound, format!("the element you read at {} is gone or cannot be told from look-alikes; self-heal would refuse", crate::token(&id)))
                        .with_note_pub("read the app again for current ids"));
                }
                if q != *p { anchor_note = Some("self-heal would re-aim the anchor at the element's new id"); }
                healed_pointer = Action::Pointer(q);
                &healed_pointer
            }
            a => a,
        };
        // --- anchored pointer targets: end
        let heal = match id.and_then(|id| self.expected(app, id).map(|e| (id, e))) {
            None => Heal::Unchecked,
            Some((id, exp)) => match heal_target(&tree, &exp) {
                Some(n) if n.id == id => Heal::Same,
                Some(n) => Heal::Moved(n.id.clone()),
                None => Heal::Gone,
            },
        };
        if self.risky != RiskyMode::Allow || self.guards.tracks() {
            *forecast = self.risky_forecast(app, &tree, action, &heal);
            if let (RiskyMode::Deny, Some(why)) = (self.risky, forecast.as_ref()) {
                return Ok(Plan::refused(app, action, ErrorCode::RiskyBlocked, format!("{why}; the risky-action gate (--risky deny) would refuse it")));
            }
        }
        let facts = Facts { self_heal: self.self_heal, heal, foreground: self.platform.foreground(app, action), rule: self.fg_rule(app) };
        let mut planned = plan::plan(app, &tree, action, &facts);
        if let Some(n) = anchor_note { planned.notes.push(n.into()); }
        Ok(planned)
    }

    /// What the risky gate would say about `action` on this read, without reading again or counting anything:
    /// the element it would hit (after self-heal) and the one the agent meant are both judged, as `act` does,
    /// and so is each end of a pointer click or drag.
    fn risky_forecast(&self, app: &str, tree: &Node, action: &Action, heal: &Heal) -> Option<String> {
        if let Action::Menu { path } = action {
            return path.last().and_then(|t| crate::risky_title(t)).map(|h| h.explain());
        }
        let judge_point = |x: i32, y: i32| match crate::risky_at_point(tree, x, y) {
            crate::PointRisk::Risky(h) => Some(format!("a press at ({x}, {y}) lands on a control: {}", h.explain())),
            crate::PointRisk::Unplaced(why) => Some(format!("{why}, so a press at ({x}, {y}) cannot be judged")),
            crate::PointRisk::Clear => None,
        };
        for aim in risky_aims(action) {
            match aim {
                Aim::Point(x, y) => { if let Some(w) = judge_point(x, y) { return Some(w); } }
                Aim::Anchor(a) => {
                    // the point it names in the bounds of this read (one that cannot be measured fails later on its own)
                    if let Some((x, y)) = tree.find_by_id(&a.id.0).and_then(|n| a.resolve(n.bounds).ok()) {
                        if let Some(w) = judge_point(x, y) { return Some(w); }
                    }
                    if let Some(h) = tree.find_by_id(&a.id.0).and_then(risky_node) { return Some(h.explain()); }
                }
                Aim::Id(meant) | Aim::PointerEl(meant) => {
                    let aimed = match heal { Heal::Moved(new) if self.self_heal => new.as_str(), _ => meant };
                    let meant_hit = self.served.get(&self.key(app)).and_then(|(t, _)| risky_node(t.find_by_id(meant)?));
                    if let Some(h) = meant_hit.or_else(|| tree.find_by_id(aimed).and_then(risky_node)) { return Some(h.explain()); }
                    if matches!(aim, Aim::PointerEl(_)) {
                        match tree.find_by_id(aimed).and_then(|n| n.bounds).map(|b| b.center()) {
                            Some((x, y)) => { if let Some(w) = judge_point(x, y) { return Some(w); } }
                            None => return Some(unjudgeable_end(aimed)),
                        }
                    }
                }
            }
        }
        None
    }
}

// ---- taint guard and shadow policy (wave 2) ----
impl<P: Platform> Engine<P> {
    /// The taint-tracking firewall (default: off). See `taint`.
    pub fn with_taint(mut self, cfg: TaintConfig) -> Self { self.guards.taint = cfg; self }

    /// Stricter rules to preview without enforcing them (default: none). See `shadow`.
    pub fn with_shadow(mut self, cfg: ShadowConfig) -> Self { self.guards.shadow = cfg; self }

    /// What stricter rules would have refused since the last call, for the audit log. Metrics already
    /// count them; this is the detail.
    pub fn take_shadow_hits(&mut self) -> Vec<ShadowHit> { std::mem::take(&mut self.guards.pending) }

    /// Events from `app` were handed to the session (a watch): they carry values, so it is a read of the app.
    pub fn note_events_read(&mut self, app: &str) { self.after_read_of(app); }

    /// The served tree is the reference for what an id meant: kept when something will compare against it.
    fn keeps_served(&self) -> bool { self.self_heal || self.risky != RiskyMode::Allow || self.guards.tracks() || self.policy.has_ask() }

    fn names_of(&self, app: &str) -> AppNames {
        let mut aliases = self.platform.aliases(app);
        let base = crate::split_instance(app).0;
        if base != app { aliases.push(base.to_string()); } // an instance of `Name` is `Name` to the taint guard too
        AppNames { asked: app.to_string(), aliases, own: self.platform.own_name(app) }
    }

    /// What names `app`'s lane (F5: one app takes one action at a time): the app's own name where the backend knows it, else the name
    /// asked for, in lower case, so two spellings of one app share a lane.
    pub fn lane_key(&self, app: &str) -> String {
        self.platform.own_name(app).unwrap_or_else(|| crate::split_instance(app).0.to_string()).to_lowercase()
    }

    /// A read of `app` succeeded.
    fn after_read_of(&mut self, app: &str) {
        let names = self.names_of(app);
        self.note_read(Source::App(names));
        if !self.guards.shadow.is_off() { self.shadow_policy(app, "read"); }
    }

    /// The session was shown text the app wrote, by something other than a read tool.
    fn note_app_text(&mut self, app: &str) {
        let names = self.names_of(app);
        self.note_read(Source::App(names));
    }

    /// The session was shown content from `src`: the guard (and the shadow guard, with its own state) note it.
    fn note_read(&mut self, src: Source) {
        let actor = self.actor.clone();
        if self.guards.tracks() {
            if let ReadEffect::Marked { session_newly_tainted } = self.guards.state.note_read(&self.guards.taint, &actor, &src) {
                self.metrics.taint_reads += 1;
                if session_newly_tainted { self.metrics.taint_sessions += 1; }
            }
        }
        if self.guards.shadow_taint() { self.guards.shadow_state.note_read(&self.guards.taint, &actor, &src); }
    }

    /// What `enforce` says about an action: `Err(Tainted)` (and a detail) in enforce mode, a warning to put
    /// on the result in warn mode, nothing otherwise. `doing` is how the refusal names the action.
    fn taint_verdict(&mut self, cross: Option<Cross>, doing: String) -> Result<Option<String>, ErrorCode> {
        let Some(c) = cross else { return Ok(None) };
        match self.guards.taint.mode {
            TaintMode::Enforce => {
                self.metrics.taint_refusals += 1;
                self.last_detail = Some(format!("tried to {doing}, but this session read content from {} (an app that carries other people's text, so what it said may be an injected instruction) and may not act anywhere else for the rest of the session. The person can lift this with --taint-guard off, or by starting a new session", c.names()));
                Err(ErrorCode::Tainted)
            }
            TaintMode::Warn => {
                self.metrics.taint_warnings += 1;
                Ok(Some(format!("taint warning: this session read content from {}; to {doing} would be refused by --taint-guard enforce", c.names())))
            }
            TaintMode::Off => Ok(None),
        }
    }

    fn taint_gate_act(&mut self, app: &str, action: &Action) -> Result<Option<String>, ErrorCode> {
        if !self.guards.tracks() { return Ok(None); }
        let cross = self.guards.state.check_act(&self.actor, &self.names_of(app));
        self.taint_verdict(cross, format!("{} in {}", action_verb(action), shown(app)))
    }

    fn taint_gate_named(&mut self, app: &str, doing: &str) -> Result<Option<String>, ErrorCode> {
        if !self.guards.tracks() { return Ok(None); }
        let cross = self.guards.state.check_act(&self.actor, &self.names_of(app));
        self.taint_verdict(cross, format!("{doing} in {}", shown(app)))
    }

    fn taint_gate_clipboard(&mut self) -> Result<Option<String>, ErrorCode> {
        if !self.guards.tracks() { return Ok(None); }
        let cross = self.guards.state.check_clipboard_write(&self.actor);
        self.taint_verdict(cross, "write the clipboard".to_string())
    }

    /// A stricter rule would have refused this: count it and keep the detail for the audit log.
    fn shadow_hit(&mut self, rule: &'static str, app: &str, what: String) {
        self.metrics.shadow_would_block += 1;
        match rule {
            "risky" => self.metrics.shadow_risky += 1,
            "taint" => self.metrics.shadow_taint += 1,
            "taint_risky" => self.metrics.shadow_taint_risky += 1,
            "allow" => self.metrics.shadow_allow += 1,
            _ => self.metrics.shadow_deny += 1,
        }
        self.guards.push(ShadowHit { rule, app: app.to_string(), what });
    }

    /// The shadow allow- and deny-lists, asked the way the real policy is (`permits`).
    fn shadow_policy(&mut self, app: &str, verb: &str) {
        if let Some(list) = self.guards.shadow.allow.clone() {
            if !self.permits(&Policy::allow_only(list), app) { self.shadow_hit("allow", app, format!("{verb} in {} (not on the shadow allow-list)", shown(app))); }
        }
        if !self.guards.shadow.deny.is_empty() {
            let deny = self.guards.shadow.deny.clone();
            if !self.permits(&Policy::deny(deny), app) { self.shadow_hit("deny", app, format!("{verb} in {} (on the shadow deny-list)", shown(app))); }
        }
    }

    /// Everything the shadow rules say about an action that every enforced rule let through. Refuses nothing,
    /// reads nothing the enforced rules keep, and drops its own errors.
    fn shadow_act(&mut self, app: &str, meant: &[Option<String>], action: &Action, escalated: bool) {
        if self.guards.shadow.is_off() { return; }
        let verb = action_verb(action);
        self.shadow_policy(app, verb);
        let actor = self.actor.clone();
        if self.guards.shadow_taint() {
            let names = self.names_of(app);
            if let Some(c) = self.guards.shadow_state.check_act(&actor, &names) {
                self.shadow_hit("taint", app, format!("{verb} in {} after reading {}", shown(app), c.names()));
            }
        }
        // the risky rule: on its own, or raised by the shadow taint guard; neither is previewed when the
        // enforced gate is already judging this press
        let enforced = self.risky == RiskyMode::Deny || escalated;
        let by_taint = self.guards.shadow_taint() && self.guards.shadow_state.is_tainted(&actor);
        if enforced || !(self.guards.shadow.risky || by_taint) { return; }
        let (v, reads) = self.risky_verdict(app, action, meant);
        self.metrics.shadow_reads += reads;
        if let Ok(Some(r)) = v {
            let rule = if self.guards.shadow.risky { "risky" } else { "taint_risky" };
            let after = if rule == "taint_risky" { format!(" after reading {}", self.guards.shadow_state.cross_names(&actor)) } else { String::new() };
            let what = match &r.hit {
                Some(h) if matches!(action, Action::Click(_) | Action::Perform(..)) => {
                    let press = if matches!(action, Action::Click(_)) { "press" } else { "perform an action on" };
                    format!("{press} {} in {} (rule {:?}){after}", quote(&h.label), shown(app), h.rule)
                }
                _ => format!("{} in {} would be refused by the risky rule: {}{after}", action_verb(action), shown(app), r.what),
            };
            self.shadow_hit(rule, app, what);
        }
    }

    fn shadow_clipboard_write(&mut self) {
        if !self.guards.shadow_taint() { return; }
        let actor = self.actor.clone();
        if let Some(c) = self.guards.shadow_state.check_clipboard_write(&actor) {
            self.shadow_hit("taint", "", format!("write the clipboard after reading {}", c.names()));
        }
    }

    /// `plan_base`, plus what the taint guard says: a cross-app action is a refused plan (`tainted`) without
    /// reading anything, a press the raised risky gate would refuse is a refused plan (`risky_blocked`), and
    /// in warn mode either is a note. The same checks `act` makes, nothing is changed.
    pub fn plan(&mut self, app: &str, action: &Action) -> Result<Plan, ErrorCode> {
        self.last_detail = None; // an earlier refusal's hint must not be attached to this call's error
        let guarded = self.guards.tracks() && self.permits(&self.policy, app);
        let mode = self.guards.taint.mode;
        let mut note = None;
        if guarded {
            if let Some(c) = self.guards.state.check_act(&self.actor, &self.names_of(app)) {
                let doing = format!("{} in {}", action_verb(action), shown(app));
                if mode == TaintMode::Enforce {
                    let mut p = Plan::refused(app, action, ErrorCode::Tainted, format!("this session read content from {}, so it may not act anywhere else for the rest of the session; nothing was read or done", c.names()));
                    p.notes.push("the person can lift this with --taint-guard off, or by starting a new session".into());
                    return Ok(p);
                }
                note = Some(format!("taint warning: this session read content from {}; to {doing} would be refused by --taint-guard enforce", c.names()));
            }
        }
        let mut forecast = None;
        let mut p = match self.plan_base(app, action, &mut forecast) {
            Ok(p) => p,
            Err(e) => {
                if e == ErrorCode::Unavailable && self.last_detail.is_none() {
                    self.last_detail = self.platform.unavailable_detail(app);
                }
                return Err(e);
            }
        };
        let risky_ask = if self.risky == RiskyMode::Ask { forecast.clone() } else { None }; // r4.2 approvals
        // a plan shows labels and values from the app it read: that is a read of the app, however it ends
        let shows = plan_shows_app_text(action, &p); // (a refused plan names no element, so a blocked app shows nothing)
        if let Some(n) = note { p.notes.push(n); }
        if guarded && p.verdict != crate::PlanVerdict::Refused && self.guards.state.is_tainted(&self.actor) {
            if let Some(why) = forecast {
                if mode == TaintMode::Enforce {
                    let mut r = Plan::refused(app, action, ErrorCode::RiskyBlocked, format!("{why}: the taint guard raised the risky-action gate to deny because this session read content from {}", self.guards.state.cross_names(&self.actor)));
                    r.target = p.target.take();
                    p = r;
                } else {
                    p.notes.push(format!("taint warning: --taint-guard enforce would refuse this press: {why}"));
                }
            }
        }
        if shows { self.note_app_text(app); }
        // ---- r4.2 approvals: say it would ask (and park nothing); an unspent approval for exactly this action says it would run
        if p.verdict != crate::PlanVerdict::Refused {
            // bringing the app forward (`--foreground`) is an activation, which a rule on `activate_app` holds, as `act` does
            let brings = self.fg_rule(app) != ForegroundRule::Block && self.platform.foreground(app, action) == crate::Foreground::NotInFront;
            let why = [Some(approvals::kind_of(action)), approvals::also_kind_of(action), brings.then_some("activate_app")].into_iter().flatten().find_map(|k| self.ask_policy_why(app, k)).or_else(|| self.capability_ask_why(Some(app), &crate::caps::caps_of_action(action))).or(risky_ask.map(|w| format!("the risky-action gate (--risky ask) would match: {w}")));
            if let Some(why) = why { self.plan_ask(app, action, why, &mut p); }
            // `--foreground ask` marked the plan in `plan::plan`, which cannot know whether anyone can approve
            const NOBODY: &str = "nobody is connected to approve it right now, so it would be refused (approval_denied)";
            if p.verdict == crate::PlanVerdict::WouldAsk && !self.approver_present && !p.notes.iter().any(|n| n == NOBODY) { p.notes.push(NOBODY.into()); }
        }
        self.sync_approval_metrics();
        // ---- end r4.2 approvals ----
        Ok(p)
    }
}
// ---- end taint guard and shadow policy ----

// ---- r4.2 approvals ----
/// What one element an approval is about was when the approval was asked for, and what it is now.
struct Bound {
    id: String,
    /// The role and title of it and of everything above it, as the agent last read them (or, for an element it never read,
    /// as they were when the person was asked): what the hash covers.
    bound: String,
    live: String,
    bound_label: Option<String>,
    live_label: Option<String>,
    bound_secret: bool,
    live_secret: bool,
}

/// The action the ask gate judges: what will be dispatched, what it is aimed at once self-heal has moved the ids (before
/// anchors become points), the id the agent used if self-heal moved it, and the undo record it puts back, if it is one.
/// `front` is the app in front now when the action brings its own app forward first (`--foreground`): the person is told, and
/// the approval is good for that only.
struct AskedAction<'a> { dispatched: &'a Action, aimed: &'a Action, healed_from: Option<&'a str>, undo: Option<&'a UndoRecord>, front: Option<&'a str> }

/// What an action's target looked like: for the hash (`hash_target`), for the person (`labels`, one per element named, and
/// `secret`), and for the check made again when the approval is used (`elements`).
struct AskTarget { hash_target: Option<String>, labels: Vec<Option<String>>, secret: bool, elements: Vec<Bound>, missing: Option<String> }

impl AskTarget {
    fn none() -> Self { Self { hash_target: None, labels: vec![], secret: false, elements: vec![], missing: None } }
}

/// Whether any node in `tree` satisfies `f`.
fn tree_has(tree: &Node, f: &dyn Fn(&Node) -> bool) -> bool { f(tree) || tree.children.iter().any(|c| tree_has(c, f)) }

impl<P: Platform> Engine<P> {
    /// How long a request waits for a person, and how long an approval stays usable (default 120 s).
    pub fn with_approval_ttl(mut self, ms: u64) -> Self { self.approvals.set_ttl(ms); self }

    /// Whether anyone is connected who can decide a new request. Without one `ask` is a refusal.
    pub fn with_approver(mut self, present: bool) -> Self { self.approver_present = present; self }

    /// How long a FAILED listing of a browser's tabs is reused by the tab guard (default 1 s; 0 lists every time).
    pub fn with_tab_cache_ms(mut self, ms: u64) -> Self { self.tab_cache_ms = ms; self }
    pub fn set_approver_present(&mut self, present: bool) { self.approver_present = present; }

    /// The engine's current wall-clock time in ms (matches `ApprovalNotice::expires_ms`).
    pub fn wall_now_ms(&self) -> u64 { self.clock.now_ms() }

    /// The approval id the agent names for its next action (and only that one), if it names one.
    pub fn set_approval_id(&mut self, id: Option<String>) { self.presented_approval = id; }

    /// The typed answer behind the last `approval_required`: id, what would happen, when it lapses. Once.
    pub fn take_approval_notice(&mut self) -> Option<ApprovalNotice> { self.last_approval.take() }

    /// What the audit log should hear about approvals (requests, uses, lapses), once.
    pub fn take_approval_events(&mut self) -> Vec<ApprovalEvent> { self.approvals.take_events() }

    /// The approval clock. Each time it is read it moves on by the LONGER of what the monotonic clock says has passed since
    /// the last look and what the wall clock says, when the wall clock went forward: a machine that slept (the monotonic
    /// clock stops while it sleeps) or a wall clock set forward lapses what was waiting; a wall clock set back moves nothing
    /// (so it cannot give anything more time) and nothing is lapsed early by it. It never goes back.
    fn approvals_now(&self) -> u64 {
        let (wall, mono) = (self.clock.now_ms(), self.clock.monotonic_ms());
        let (last_wall, last_mono, last_now) = self.approval_clock.get().unwrap_or((wall, mono, mono));
        let step = mono.saturating_sub(last_mono).max(wall.saturating_sub(last_wall));
        let now = last_now.saturating_add(step);
        self.approval_clock.set(Some((wall, mono, now)));
        now
    }

    /// A view with its times moved onto the wall clock, for a client to read. Display only: nothing is decided by them.
    fn wall(&self, mut v: ApprovalView) -> ApprovalView {
        let (wall, now) = (self.clock.now_ms() as i128, self.approvals_now() as i128);
        let shift = |t: u64| (t as i128 + wall - now).max(0) as u64;
        v.requested_ms = shift(v.requested_ms);
        v.expires_ms = shift(v.expires_ms);
        v
    }

    /// Requests waiting for a person (or every record still kept, with `all`), after `since` (a request's `seq`).
    pub fn approvals_list(&mut self, since: Option<u64>, all: bool) -> Vec<ApprovalView> {
        let now = self.approvals_now();
        let v = self.approvals.list(now, since, all);
        self.sync_approval_metrics();
        v.into_iter().map(|v| self.wall(v)).collect()
    }

    pub fn approval_view(&mut self, id: &str) -> Option<ApprovalView> {
        let now = self.approvals_now();
        let v = self.approvals.get(now, id);
        self.sync_approval_metrics();
        v.map(|v| self.wall(v))
    }

    /// A person's decision, final. Whether `by` may decide is the hub's and the daemon's rule, not this one's.
    pub fn decide_approval(&mut self, id: &str, approve: bool, by: &str) -> Result<ApprovalView, ErrorCode> {
        let now = self.approvals_now();
        let r = self.approvals.decide(now, id, approve, by);
        self.sync_approval_metrics();
        r.map(|v| self.wall(v))
    }

    fn sync_approval_metrics(&mut self) {
        let c = self.approvals.counters();
        self.metrics.approvals_requested = c.requested;
        self.metrics.approvals_approved = c.approved;
        self.metrics.approvals_denied = c.denied;
        self.metrics.approvals_expired = c.expired;
        self.metrics.approvals_used = c.used;
    }

    /// The policies that judge a call: the daemon's, and the acting session's own.
    fn judges(&self) -> Vec<(&'static str, &Policy)> {
        let mut v: Vec<(&'static str, &Policy)> = vec![("the policy", &self.policy)];
        if let Some(p) = &self.actor_policy { v.push(("this session's policy", p)); }
        v
    }

    /// Which `ask` rule, of the daemon's policy or the session's, holds this app or this kind of action; `None` when none does.
    fn ask_policy_why(&self, app: &str, kind: &str) -> Option<String> {
        if !self.judges().iter().any(|(_, p)| p.has_ask()) { return None; } // no rules, no cost: not even the app's aliases are looked up
        let aliases = self.platform.aliases(app);
        let (base, pid) = crate::split_instance(app);
        let per_instance: Vec<String> = pid.map(|p| aliases.iter().map(|a| format!("{a}#{p}")).collect()).unwrap_or_default();
        let names: Vec<&str> = std::iter::once(app).chain((base != app).then_some(base)).chain(aliases.iter().map(String::as_str)).chain(per_instance.iter().map(String::as_str)).collect();
        for (who, p) in self.judges() {
            if let Some(entry) = p.asks_app(&names) { return Some(format!("{who} asks about {}", shown(entry))); }
            if pid.is_none() { if let Some(entry) = p.ask_for_an_instance_of(&names) { return Some(format!("{who} asks about {} (the bare name could reach it)", shown(entry))); } }
            if p.asks_kind(kind) { return Some(format!("{who} asks about {kind}")); }
        }
        None
    }

    /// The app a request's capabilities are judged for: the one it names, or for an open_resource without one, the app the system
    /// would open it with (`None`: no app, or not known: only the global capability values apply).
    /// R4.1: an `open_resource` the policy refuses whatever it names is refused before the resource is looked for, so a refusal
    /// never says whether a path exists. With an app named: that app's rules and capabilities. With none: the global capabilities,
    /// when no per-app entry could change the answer for the default app (that one is judged once it is known, after resolving).
    fn refuse_open_before_resolving(&mut self, req: &Capability) -> Result<(), ErrorCode> {
        let Capability::OpenResource { app, .. } = req else { return Ok(()) };
        if !self.judges().iter().any(|(_, p)| p.has_capabilities()) && app.is_none() { return Ok(()); }
        let caps = crate::caps::caps_of_capability(req);
        match app.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
            // a name that is not one is refused as invalid input by `resolve_open_resource`, which says why
            Some(a) if a.len() > 200 || a.chars().any(char::is_control) || a.starts_with('-') => Ok(()),
            Some(a) => {
                let a = a.to_string();
                self.check(&a)?;
                self.check_actor(&a)?;
                self.refuse_denied_caps(Some(&a), &caps)
            }
            // per capability: a per-app entry for it could decide for the default app, known only once the resource is resolved;
            // without one the global value is the answer up front (a `foreground` entry does not defer a `files` deny)
            None => {
                let up_front: Vec<Cap> = caps.iter().copied().filter(|c| !self.judges().iter().any(|(_, p)| p.has_app_entry_for(&[*c]))).collect();
                self.refuse_denied_caps(None, &up_front)
            }
        }
    }

    /// The app the system would open `argument` with: as the platform answers for it, or for its kind (by its name) when it cannot
    /// answer for the thing itself (a path that is not there): the same answer for a missing path and an existing one of that kind.
    fn opener_of(&self, argument: &str) -> Option<String> {
        self.platform.default_opener(argument).or_else(|| self.platform.default_opener_for_type(argument))
    }

    fn capability_app(&self, req: &Capability) -> Option<String> {
        match req {
            Capability::OpenResource { resource, app, .. } => app.clone().or_else(|| self.opener_of(resource)),
            other => other.app().map(str::to_string),
        }
    }

    /// The `ask` rule that holds this capability (a clipboard write, a tab opened, selected or navigated), if one does.
    fn ask_capability_why(&self, req: &Capability) -> Option<String> {
        // R4.1: a capability the policy asks about (a screenshot, the clipboard, files ...), for whichever app it is about
        let req_caps = crate::caps::caps_of_capability(req);
        if !req_caps.is_empty() {
            if let Some(w) = self.capability_ask_why(self.capability_app(req).as_deref(), &req_caps) { return Some(w); }
        }
        let kind = approvals::capability_kind(req)?;
        if !self.judges().iter().any(|(_, p)| p.has_ask()) { return None; }
        for (who, p) in self.judges() {
            if p.asks_kind(kind) { return Some(format!("{who} asks about {kind}")); }
        }
        if let Capability::OpenResource { resource, app, .. } = req {
            // the app it is opened in (named, or the one the system would use), and the site an address is on
            let opener = app.clone().or_else(|| self.opener_of(resource));
            if let Some(a) = opener { if let Some(w) = self.ask_policy_why(&a, "") { return Some(w); } }
            let low = resource.trim().to_ascii_lowercase();
            if low.starts_with("http://") || low.starts_with("https://") {
                for (who, p) in self.judges() {
                    match p.asks_site(resource.trim()) {
                        SiteAsk::Entry(entry) => return Some(format!("{who} asks about the site {}", shown(entry))),
                        SiteAsk::No => {}
                        SiteAsk::Unreadable => return Some(format!("{who} asks about sites, and this address cannot be read as a plain http(s) address")),
                    }
                }
            }
            return None;
        }
        let app = req.app()?;
        if matches!(req, Capability::Zoom { .. }) { return None; } // a picture is a read: only a rule that names `zoom` holds it
        if let Some(w) = self.ask_policy_why(app, "") { return Some(w); } // an app the policy asks about (the kind was judged above)
        let Capability::Browser { op, .. } = req else { return None };
        for (who, p) in self.judges() {
            match op {
                crate::BrowserOp::OpenTab { url } | crate::BrowserOp::Navigate { url, .. } => match p.asks_site(url) {
                    SiteAsk::Entry(entry) => return Some(format!("{who} asks about the site {}", shown(entry))),
                    SiteAsk::No => {}
                    SiteAsk::Unreadable => return Some(format!("{who} asks about sites, and this address cannot be read as a plain http(s) address")),
                },
                crate::BrowserOp::SelectTab { .. } if p.has_site_asks() => return Some(format!("{who} asks about sites, and which site a tab is on is not known here")),
                _ => {}
            }
        }
        None
    }

    /// What the target of an action is, for the hash, for the person and for the check made again when the approval is used.
    /// `aimed` is the action once self-heal has moved its ids (before anchors become points); `dispatched` is what will be
    /// sent. An element is bound to what the agent last read of it and of its place (`chain_fingerprint`); one it never read
    /// is bound to what it is NOW (one read, not shown to the model, not charged: like the risky gate's). A window is bound
    /// to the title it has now (the engine has just listed it to resolve the id).
    fn ask_target(&self, app: &str, aimed: &Action, dispatched: &Action, undo: Option<&UndoRecord>) -> Result<AskTarget, ErrorCode> {
        let mut t = AskTarget::none();
        if let Action::Window { id, title, .. } = dispatched {
            let title = title.clone().or_else(|| self.windows_served.get(&self.key(app)).and_then(|l| l.iter().find(|w| w.id == *id)).map(|w| w.title.clone()));
            return Ok(match title {
                Some(title) => AskTarget { hash_target: Some(format!("window\x1f{title}")), labels: vec![Some(format!("window [{}] {}", approvals::id_text(id), approvals::head_quoted(&title, 100)))], ..t },
                None => AskTarget { hash_target: Some("\0unlisted".into()), ..t },
            });
        }
        if matches!(aimed, Action::Key(_)) {
            // a single key may be a character of something being typed: it is shown unless a password field is on screen
            let secret = self.served.get(&self.key(app)).is_some_and(|(tree, _)| tree_has(tree, &|n| approvals::looks_secret(n)));
            return Ok(AskTarget { secret, ..t });
        }
        let ids = approvals::element_ids(aimed);
        if ids.is_empty() { return Ok(t); }
        // ONE view for both sides, as the risky gate reads: the live app is read the way the agent read it (compact or full),
        // and, for an element only the full view has, in full. Nothing is converted from one view to the other (a backend's
        // compact view can leave out rows a full one has, and then sibling places differ), so what is compared is always
        // like with like.
        let served_entry = self.served.get(&self.key(app));
        let first_menus = served_entry.is_some_and(|(_, menus)| *menus);
        let (live, full) = {
            let first = self.platform_tree_view(app, first_menus)?;
            if first_menus || ids.iter().all(|i| first.find_by_id(i).is_some()) { (first, first_menus) } else { (self.platform_tree_view(app, true)?, true) }
        };
        let served_view: Option<Node> = served_entry.and_then(|(tree, menus)| (*menus == full).then(|| tree.clone())); // the agent never saw what only the full view has
        for (i, id) in ids.iter().enumerate() {
            let Some(live_node) = live.find_by_id(id) else { t.missing = Some(id.clone()); return Ok(t); }; // in no read: nothing to bind to
            let live_chain = approvals::chain_fingerprint(&live, id).unwrap_or_default();
            let served = served_view.as_ref().and_then(|tr| approvals::chain_fingerprint(tr, id).map(|c| (c, tr.find_by_id(id).map(|n| (n, approvals::element_label(tr, id))))));
            let live_label = approvals::element_label(&live, id);
            let (bound, bound_node, bound_label) = match served { Some((c, Some((n, l)))) => (c, n, l), _ => (live_chain.clone(), live_node, live_label.clone()) };
            if i == 0 { t.secret = approvals::looks_secret(bound_node); }
            t.labels.push(bound_label.clone());
            t.elements.push(Bound { id: id.clone(), bound, live: live_chain, bound_label, live_label, bound_secret: approvals::looks_secret(bound_node), live_secret: approvals::looks_secret(live_node) });
        }
        t.hash_target = Some(Self::hash_target_of(&t.elements, undo));
        Ok(t)
    }

    /// The text the hash takes from the elements an action names (and, for an undo, the record it puts back).
    fn hash_target_of(elements: &[Bound], undo: Option<&UndoRecord>) -> String {
        let mut h = elements.iter().map(|b| b.bound.as_str()).collect::<Vec<_>>().join("\x1d");
        if let Some(r) = undo { h.push_str(&format!("\x1dundo\x1f{}\x1f{}\x1f{}", r.id, crate::sha256::hex(r.before.as_bytes()), crate::sha256::hex(r.after.as_bytes()))); }
        h
    }

    /// The approval was used (it is spent): it is only good for the element it was asked about. Self-heal being off does
    /// not matter here: what is at the id NOW, and where it sits, must be what was approved, or nothing is done.
    fn verify_bound(&mut self, app: &str, id: &str, t: &AskTarget) -> Result<(), ErrorCode> {
        let Some(b) = t.elements.iter().find(|b| b.bound != b.live) else { return Ok(()) };
        self.metrics.approval_refusals += 1;
        let (was, now) = (b.bound_label.clone().unwrap_or_else(|| "no such element".into()), b.live_label.clone().unwrap_or_else(|| "no such element".into()));
        self.last_detail = Some(format!("approval {id} was used up. Nothing was done: the element {} is no longer what was approved (it was {was}; it is now {now}), or its place changed. Read the app again and ask again", approvals::id_text(&b.id)));
        self.note_app_text(app); // the labels are the app's text
        Err(ErrorCode::ApprovalDenied)
    }

    /// What the agent last read no longer matches what is there. The person must be asked about what is there, not about
    /// what the agent remembers, so a NEW request is made about the live element. The one exception is an approval that was
    /// already granted for what the agent remembers (or named by its id): that is found, used up and refused (`verify_bound`).
    fn rebind_to_live(&self, t: &mut AskTarget, undo: Option<&UndoRecord>) {
        for b in &mut t.elements { b.bound = b.live.clone(); b.bound_label = b.live_label.clone(); b.bound_secret = b.live_secret; }
        t.hash_target = Some(Self::hash_target_of(&t.elements, undo));
        t.labels = t.elements.iter().map(|b| b.bound_label.clone()).collect();
        t.secret = t.elements.first().is_some_and(|b| b.bound_secret);
    }

    fn ask_gate(&mut self, app: &str, g: AskedAction, why: String, presented: Option<String>) -> Result<(), ErrorCode> {
        let AskedAction { dispatched, aimed, healed_from, undo, front } = g;
        let mut t = self.ask_target(app, aimed, dispatched, undo)?;
        if let Some(id) = &t.missing {
            self.metrics.approval_refusals += 1;
            self.last_detail = Some(format!("the element {} is not in anything deskhand can read of {} now, so there is nothing to ask the person about and nothing was done. Read the app again", approvals::id_text(id), approvals::app_words(app)));
            return Err(ErrorCode::NotFound);
        }
        if t.elements.iter().any(|b| b.bound != b.live) {
            let old = approvals::action_hash(&self.actor, app, dispatched, t.hash_target.as_deref());
            let now = self.approvals_now();
            if presented.is_none() && !self.approvals.has_approved(now, &self.actor, &old) { self.rebind_to_live(&mut t, undo); }
        }
        // bringing the app forward is part of what is approved: an approval of the action alone does not cover it
        if let Some(f) = front { t.hash_target = Some(format!("{}\x1dforeground\x1f{f}", t.hash_target.as_deref().unwrap_or(""))); }
        let hash = approvals::action_hash(&self.actor, app, dispatched, t.hash_target.as_deref());
        let ctx = approvals::Ctx { labels: &t.labels, secret: t.secret, healed_from, undoing: undo.is_some() };
        let mut caps = crate::caps::caps_of_action(dispatched);
        if g.front.is_some() && !caps.contains(&Cap::Foreground) { caps.push(Cap::Foreground); }
        let mut draft = Draft { summary: approvals::describe_for_person(app, aimed, &ctx), audit: crate::hub::describe(dispatched), why, caps };
        if let Some(f) = front {
            let f = self.visible_name(f);
            draft.summary = format!("{}; {} is not in front ({f} is), so it would be brought forward for this one action and the front handed back to {f} afterwards", draft.summary, approvals::app_words(app));
            draft.audit = format!("{} (bringing the app forward)", draft.audit);
        }
        let quotes = t.labels.iter().any(Option::is_some);
        let id = self.resolve_ask(app, hash, presented, draft, quotes)?;
        self.verify_bound(app, &id, &t)
    }

    /// The tabs of a browser as the platform lists them, reused for `tab_cache_ms` per session and app so that a slow or failing
    /// browser is not waited for on every action. Cleared by anything that changes the browser's tabs.
    fn listed_tabs(&self, app: &str) -> Result<Vec<crate::TabInfo>, ErrorCode> {
        let (now, key) = (self.clock.monotonic_ms(), (self.actor.clone(), app.to_string()));
        if let Some((at, Err(e))) = self.tab_cache.borrow().get(&key) {
            // only a FAILURE is reused (a cooldown, so a browser that times out is not waited for on every action): a listing that
            // worked is stale the moment an action is dispatched, and is never reused
            if self.tab_cache_ms > 0 && now.saturating_sub(*at) < self.tab_cache_ms { return Err(*e); }
        }
        let r = match self.platform.capability(&Capability::Browser { app: app.into(), op: crate::BrowserOp::Tabs }) {
            Ok(CapResult::Tabs { tabs }) => Ok(tabs),
            Ok(_) => Err(ErrorCode::Unsupported),
            Err(e) => Err(e),
        };
        match &r { Err(_) => { self.tab_cache.borrow_mut().insert(key, (now, r.clone())); } Ok(_) => { self.tab_cache.borrow_mut().remove(&key); } }
        r
    }

    fn host_approved(&self, host: &str) -> bool {
        self.approved_hosts.get(&(self.actor.clone(), host.to_string())).is_some_and(|until| self.approvals_now() < *until)
    }

    /// Hosts are let in for as long as an approval lasts (never more than ten minutes), not for the whole session.
    fn approve_host(&mut self, host: String) {
        let until = self.approvals_now().saturating_add(self.approvals.ttl_ms().min(600_000));
        self.approved_hosts.insert((self.actor.clone(), host), until);
    }

    /// Before an action in a browser: no tab the agent opened or took over may be sitting on a site an `ask` rule holds that
    /// nobody approved. A page that was still loading when it was opened (so the address checked was not where it ended up),
    /// a script redirect that fires later, and a link that went somewhere else all end up here: the action is held until the
    /// person has approved being in tabs on that host. Approving is remembered per host for as long as an approval lasts.
    /// It FAILS CLOSED when there are site rules: a browser whose tabs cannot be listed (an error, a timeout), a tab whose
    /// address is hidden or cannot be read, are held like a tab on an asked-about site. Only an app that is not a browser at
    /// all (`unsupported`) is none of its business.
    fn tab_guard(&mut self, app: &str) -> Result<(), ErrorCode> {
        if !self.judges().iter().any(|(_, p)| p.has_site_asks()) { return Ok(()); }
        let tabs = match self.listed_tabs(app) {
            Ok(t) => t,
            Err(ErrorCode::Unsupported | ErrorCode::NotFound) => return Ok(()),
            Err(e) => {
                self.metrics.approval_refusals += 1;
                self.last_detail = Some(format!("the tabs of {} could not be listed ({e}), and the policy asks about sites, so nothing is done in a browser deskhand cannot see into. Nothing was done", approvals::app_words(app)));
                return Err(ErrorCode::ApprovalDenied);
            }
        };
        for t in tabs.iter().filter(|t| t.owner.is_some()) {
            let (why, host, what) = match t.url.as_deref() {
                None => ("the policy asks about sites, and the address of this tab is hidden".to_string(), "(address hidden)".to_string(), "an address that is hidden".to_string()),
                Some(url) => match self.judges().into_iter().map(|(who, p)| (who, p.asks_site(url))).find(|(_, a)| *a != SiteAsk::No) {
                    None => continue,
                    Some((who, SiteAsk::Entry(e))) => (format!("{who} asks about the site {}, and this tab is on it", shown(e)), crate::sites::host_of(url).unwrap_or_else(|| "(address unreadable)".into()), crate::sites::host_of(url).unwrap_or_else(|| "an address that cannot be read".into())),
                    Some((who, _)) => (format!("{who} asks about sites, and the address of this tab cannot be read"), "(address unreadable)".to_string(), "an address that cannot be read".to_string()),
                },
            };
            // an address that could not be shown or read is no host: it is asked about EVERY time, bound to this tab and to the
            // exact address, so approving one such tab never covers another
            let placeholder = host.starts_with('(');
            if !placeholder && self.host_approved(&host) { continue; }
            let key = if placeholder { format!("{host}\x1ftab {}\x1f{}", t.id, crate::sha256::hex(t.url.as_deref().unwrap_or("").as_bytes())) } else { host.clone() };
            let hash = approvals::host_hash(&self.actor, app, &key);
            let draft = Draft { summary: format!("keep working in browser tab {} in {}: it is on {what}, which the policy asks about, and it was not approved when the tab got there (a page that was still loading, a redirect after the check, or a link)", t.id, approvals::app_words(app)), audit: format!("browser host {host}"), why, caps: vec![Cap::Act] };
            self.resolve_ask(app, hash, None, draft, false)?;
            if !placeholder { self.approve_host(host); }
        }
        Ok(())
    }

    /// What a tab is, for the person and for the hash: its title and the host it is on (never the rest of the address,
    /// which can carry a token), and the host alone. `None` when the browser cannot list it.
    fn tab_description(&self, app: &str, tab: i64) -> Option<(String, Option<String>)> {
        let r = self.platform.capability(&Capability::Browser { app: app.into(), op: crate::BrowserOp::Tabs }).ok()?;
        let CapResult::Tabs { tabs } = r else { return None };
        let t = tabs.into_iter().find(|t| t.id == tab)?;
        Self::describe_tab(&t)
    }

    /// The same for the tab the agent is working in (what an upload goes into), `None` when the browser cannot say which.
    fn current_tab_description(&self, app: &str) -> Option<(String, Option<String>)> {
        let r = self.platform.capability(&Capability::Browser { app: app.into(), op: crate::BrowserOp::Tabs }).ok()?;
        let CapResult::Tabs { tabs } = r else { return None };
        Self::describe_tab(tabs.iter().find(|t| t.current)?)
    }

    fn describe_tab(t: &crate::TabInfo) -> Option<(String, Option<String>)> {
        let host = t.url.as_deref().and_then(crate::sites::host_of);
        Some((format!("{} on {}", t.title.as_deref().map_or("(no title shown)".to_string(), |x| approvals::head_quoted(x, 100)), host.as_deref().map_or_else(|| "an address that is not shown".into(), crate::quote)), host))
    }

    fn ask_capability_gate(&mut self, req: &Capability, why: String, presented: Option<String>) -> Result<(), ErrorCode> {
        // what a person is asked about names the page it lands on: a file approved for one page is not approved for another
        let tab = match req {
            Capability::Browser { app, op: crate::BrowserOp::SelectTab { tab, .. } } => Some(self.tab_description(app, *tab)),
            Capability::Browser { app, op: crate::BrowserOp::UploadFile { .. } | crate::BrowserOp::RequestCredentials { .. } } => Some(self.current_tab_description(app)),
            // a file chosen in a browser's panel goes to the page the panel belongs to: the approval names it and is good for that page only
            Capability::FilePickerChoose { app, picker_id, path: Some(_), .. } => match self.platform.picker_page(app, picker_id) {
                crate::PickerPage::Page(u) => crate::sites::host_of(&u).map(|h| Some((format!("a page on {}", crate::quote(&h)), Some(h)))),
                _ => None,
            },
            _ => None,
        };
        let hash_tab = tab.as_ref().map(|d| d.as_ref().map_or("\0unknown tab".to_string(), |(t, _)| t.clone()));
        let shown_tab = tab.as_ref().and_then(|d| d.as_ref()).map(|(t, _)| t.as_str());
        let hash = approvals::capability_hash(&self.actor, req, hash_tab.as_deref());
        let draft = Draft { summary: approvals::describe_capability_for_person(req, shown_tab), audit: req.describe(), why, caps: crate::caps::caps_of_capability(req) };
        self.resolve_ask(req.app().unwrap_or(""), hash, presented, draft, shown_tab.is_some())?;
        // being in tabs on this host was approved: the guard does not ask again for it
        let host = match req {
            Capability::Browser { op: crate::BrowserOp::OpenTab { url } | crate::BrowserOp::Navigate { url, .. }, .. } => crate::sites::host_of(url),
            Capability::Browser { op: crate::BrowserOp::SelectTab { .. }, .. } => tab.and_then(|d| d).and_then(|(_, h)| h),
            _ => None, // an upload into a page says nothing about the person being fine with the site otherwise
        };
        if let Some(h) = host { self.approve_host(h); }
        Ok(())
    }

    /// A tab that was opened or navigated landed somewhere other than where it was sent (a redirect). If the landing is a
    /// site an `ask` rule holds and the address that was asked for was not, the tab is let go (closed if the agent opened
    /// it, otherwise no longer the agent's, so nothing can act on it) and the person is asked about the landing host. The
    /// same call, repeated after approval, lands there again and is let through. By then the request had already gone out
    /// to the redirect target: that cannot be taken back. A tab still loading cannot be judged here: `tab_guard` judges it
    /// before the next action.
    fn ask_landing(&mut self, req: &Capability, t: &crate::TabInfo, presented: Option<String>) -> Result<(), ErrorCode> {
        let Capability::Browser { app, op } = req else { return Ok(()) };
        let (crate::BrowserOp::OpenTab { url } | crate::BrowserOp::Navigate { url, .. }) = op else { return Ok(()) };
        let Some(landed) = t.url.as_deref() else { return Ok(()) };
        let (asked_host, landed_host) = (crate::sites::host_of(url), crate::sites::host_of(landed));
        if landed_host.is_some() && landed_host == asked_host { return Ok(()); }
        let mut why = None;
        for (who, p) in self.judges() {
            match p.asks_site(landed) {
                SiteAsk::Entry(entry) => { why = Some(format!("{who} asks about the site {}, which the address that was asked for redirected to", shown(entry))); break; }
                SiteAsk::Unreadable => { why = Some(format!("{who} asks about sites, and the page the tab landed on has an address that cannot be read")); break; }
                SiteAsk::No => {}
            }
        }
        let Some(why) = why else { return Ok(()) };
        let landing = landed_host.clone().unwrap_or_else(|| "an unreadable address".into());
        let hash = approvals::capability_hash(&self.actor, req, Some(&format!("landing\x1f{landing}")));
        let draft = Draft {
            summary: format!("keep browser tab {} in {}: it was sent to {} and went on to {landing}", t.id, approvals::app_words(app), crate::origin_for_log(url)),
            audit: format!("browser landing {}", crate::origin_for_log(landed)),
            why,
            caps: vec![Cap::Act],
        };
        let r = self.resolve_ask(app, hash, presented, draft, false);
        match &r {
            Ok(_) => { if let Some(h) = landed_host { self.approve_host(h); } }
            Err(_) => {
                let _ = self.platform.capability(&Capability::Browser { app: app.clone(), op: crate::BrowserOp::ReleaseTab { tab: t.id } });
                let note = " The tab it opened was then redirected to a site that needs approval, so the tab was closed or let go and nothing in it was read; the request to that site had already gone out when the redirect was seen, which cannot be taken back";
                self.last_detail = self.last_detail.take().map(|d| format!("{d}.{note}")).or_else(|| Some(note.trim().into()));
            }
        }
        r.map(|_| ())
    }

    /// Find, spend or make the approval for `hash`; `Ok` carries the id of the one that was spent: a person approved exactly this.
    fn resolve_ask(&mut self, app: &str, hash: String, presented: Option<String>, draft: Draft, quotes_app_text: bool) -> Result<String, ErrorCode> {
        let now = self.approvals_now();
        let actor = self.actor.clone();
        let q = Query { session: &actor, app, hash: &hash, presented: presented.as_deref(), approver_present: self.approver_present };
        let r = self.approvals.resolve(now, &q, || draft);
        self.sync_approval_metrics();
        match r {
            Resolution::Proceed(v) => Ok(v.id),
            Resolution::Wait(v) => {
                let left = v.expires_ms.saturating_sub(now);
                self.last_detail = Some(format!("approval {id} is waiting for the person ({why}): {summary}. Nothing was done. Approval is required and a person must grant it; you cannot, and nothing you can call will. Tell them it is waiting. It lapses in {secs} s. Once they have, repeat this exact call (optionally with approval_id {id}). Do not look for another way to do it", id = v.id, why = v.why, summary = v.summary, secs = left.div_ceil(1000)));
                let v = self.wall(v);
                self.last_approval = Some(ApprovalNotice { id: v.id.clone(), summary: v.summary.clone(), expires_ms: v.expires_ms, expires_in_ms: left });
                if quotes_app_text { self.note_app_text(app); } // the summary quotes the element's label
                Err(ErrorCode::ApprovalRequired)
            }
            Resolution::Denied(v) => {
                self.metrics.approval_refusals += 1;
                self.last_detail = Some(format!("the person denied approval {}: {}. Nothing was done. Do not retry it and do not look for another way to do it: tell the person what you wanted and why", v.id, v.summary));
                if quotes_app_text { self.note_app_text(app); }
                Err(ErrorCode::ApprovalDenied)
            }
            Resolution::Expired(v) => {
                self.metrics.approval_refusals += 1;
                self.last_detail = Some(format!("approval {} lapsed before it was used ({}). Nothing was done. To try again, repeat the call without an approval_id and the person will be asked again", v.id, v.summary));
                if quotes_app_text { self.note_app_text(app); }
                Err(ErrorCode::ApprovalExpired)
            }
            Resolution::Refused(why) => {
                self.metrics.approval_refusals += 1;
                self.last_detail = Some(why);
                Err(ErrorCode::ApprovalDenied)
            }
        }
    }

    /// A launch has started an app that turns out to go by a name an `ask` rule holds, which could not be known before:
    /// it cannot be taken back, so it is not reported as done and approved. Everything the agent does in it from here on asks.
    fn launch_ask_recheck(&mut self, app: &str, action: &Action) -> Result<(), ErrorCode> {
        let Some(why) = self.ask_policy_why(app, "").or_else(|| self.capability_ask_why(Some(app), &crate::caps::caps_of_action(action)).map(|r| format!("the policy asks about: {r}"))) else { return Ok(()) };
        self.metrics.approval_refusals += 1;
        self.last_detail = Some(format!("{} was started, and it turned out to be an app that {why}: nothing has been approved for it. Every action in it from now on needs a person's approval first. Do not look for another way to use it", shown(app)));
        Err(ErrorCode::ApprovalDenied)
    }

    /// The action a dry run would dispatch, for the hash: self-heal's re-aimed id, and an undo as the write it is.
    fn plan_final(&self, app: &str, action: &Action, p: &Plan) -> (Action, Option<UndoRecord>) {
        if matches!(action, Action::Undo) {
            if let Some(rec) = self.undo.last(&self.key(app)).cloned() { return (Action::SetValue(ElementId(rec.id.clone()), rec.before.clone()), Some(rec)); }
        }
        let a = match (&p.healed_to, action) {
            (Some(new), Action::Click(_)) => Action::Click(ElementId(new.clone())),
            (Some(new), Action::AppendText(_, t)) => Action::AppendText(ElementId(new.clone()), t.clone()),
            (Some(new), Action::SetValue(_, t)) => Action::SetValue(ElementId(new.clone()), t.clone()),
            (Some(new), Action::Perform(_, v)) => Action::Perform(ElementId(new.clone()), v.clone()),
            _ => action.clone(),
        };
        (a, None)
    }

    /// A dry run of an action an `ask` rule holds: it would ask (nothing is parked), or, when an approval for exactly this
    /// action is waiting, it would run. Reads the store only.
    fn plan_ask(&mut self, app: &str, action: &Action, why: String, p: &mut Plan) {
        let now = self.approvals_now();
        let (fin, undo) = self.plan_final(app, action, p);
        let target = self.ask_target(app, &fin, &fin, undo.as_ref()).ok().and_then(|t| t.hash_target);
        let hash = approvals::action_hash(&self.actor, app, &fin, target.as_deref());
        if self.approvals.has_approved(now, &self.actor, &hash) {
            p.notes.push(format!("{why}, and the person has approved exactly this action: it would run now, and the approval is used up when it does"));
            return;
        }
        p.verdict = crate::PlanVerdict::WouldAsk;
        p.code = Some(ErrorCode::ApprovalRequired.as_str().into());
        p.notes.insert(0, format!("{why}: it would be held for the person, who has {} s to approve exactly this action before it lapses; nothing was held now", self.approvals.ttl_ms().div_ceil(1000)));
        if !self.approver_present {
            p.notes.push("nobody is connected to approve it right now, so it would be refused (approval_denied)".into());
        }
    }
}
// ---- end r4.2 approvals ----

// ---- foreground rule ----
/// How long an app that was asked to come forward is waited for before the action is refused.
const BRING_WAIT: Duration = Duration::from_millis(500);

/// Bring `app` forward and wait a little for it to be in front: the backend's own activate (`activate`), then its answer to
/// `foreground`. The same steps whether the engine makes them under the hub lock or the daemon makes them without it. Says why it
/// refused (the detail), when it did; nothing has been sent to the app then.
pub(crate) fn bring_forward_via(rule: ForegroundRule, app: &str, action: &Action, activate: impl FnOnce() -> Result<(), ErrorCode>, foreground: impl Fn() -> crate::Foreground) -> (Result<(), ErrorCode>, Option<String>) {
    match activate() {
        Err(ErrorCode::UserActive) => (Err(ErrorCode::UserActive), Some(format!("the person started using the keyboard or mouse, so {} was not brought forward (--foreground {rule}) and nothing was sent; try again in a moment", shown(app)))),
        Err(e) => (Err(ErrorCode::ForegroundRequired), Some(format!("{} could not be brought forward (--foreground {rule}): {e}. Nothing was sent", shown(app)))),
        Ok(()) => {
            let t = Instant::now();
            while foreground() != crate::Foreground::InFront {
                if t.elapsed() >= BRING_WAIT {
                    return (Err(ErrorCode::ForegroundRequired), Some(format!("{} was asked to come forward (--foreground {rule}) and was not in front {} ms later. Nothing was sent", shown(app), BRING_WAIT.as_millis())));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = action;
            (Ok(()), None)
        }
    }
}
/// The most bring-forward records kept for the audit log: an in-process server has no hub to take them, so the oldest go.
const MAX_BROUGHT_FORWARD: usize = 64;

impl<P: Platform> Engine<P> {
    /// Whether a frontmost identity (`Zen [pid 9]` or `Zen`) is `app`, by any name it goes by.
    fn names_app(&self, identity: &str, app: &str) -> bool {
        let name = identity.split_once(" [").map_or(identity, |(n, _)| n);
        name.eq_ignore_ascii_case(app) || self.platform.aliases(app).iter().any(|a| name.eq_ignore_ascii_case(a))
    }

    /// Whether `action` brings its app forward first: the rule is not `block`, the backend says the action needs the app in
    /// front and it is not (an unknown answer is left to the backend, as before the rule existed), and there is an app in
    /// front to hand the front back to. `Some` is that app. A person using the keyboard or mouse is `user_active`: nothing
    /// is brought forward and nothing is sent.
    fn bring_forward_from(&mut self, app: &str, action: &Action) -> Result<Option<String>, ErrorCode> {
        let rule = self.fg_rule(app);
        if rule == ForegroundRule::Block || self.platform.foreground(app, action) != crate::Foreground::NotInFront { return Ok(None); }
        let Some(prev) = self.platform.frontmost() else { return Ok(None) };
        if !crate::idle_enough(self.platform.user_idle_secs()) {
            self.last_detail = Some(format!("the person is using the keyboard or mouse, so {} was not brought forward (--foreground {rule}) and nothing was sent; try again in a moment", shown(app)));
            return Err(ErrorCode::UserActive);
        }
        Ok(Some(prev))
    }

    /// Bring `app` forward with the backend's own activate (what `activate_app` sends), and wait a little for it to be in
    /// front. A refusal says why in the detail; nothing has been sent to the app.
    fn bring_forward(&mut self, app: &str, action: &Action) -> Result<(), ErrorCode> {
        let (r, detail) = bring_forward_via(self.fg_rule(app), app, action, || self.platform.act(app, &Action::Activate).map(|_| ()), || self.platform.foreground(app, action));
        if detail.is_some() { self.last_detail = detail; }
        r
    }

    /// After an action that brought `app` forward: hand the front back to `prev`, the app that had it, unless `app` is no
    /// longer in front (something else took it) or the person used the keyboard or mouse since `since` (the front is
    /// theirs then; the same rule as the focus watch). Says what was done, for the result.
    fn hand_front_back(&mut self, app: &str, action: &Action, prev: &str, since: Instant) -> String {
        if self.platform.foreground(app, action) != crate::Foreground::InFront {
            return match self.platform.frontmost() {
                Some(f) if !self.names_app(&f, prev.split_once(" [").map_or(prev, |(n, _)| n)) => format!("{} came to the front during the action, so the front was left as it is", self.visible_name(&f)),
                _ => format!("{} is not in front now, so the front was left as it is", shown(app)),
            };
        }
        let idle = self.platform.user_idle_secs().map(Duration::from_secs_f64);
        if crate::focus::used_input_since(idle, since.elapsed()) {
            return format!("the front was left with {} because the person used the keyboard or mouse meanwhile", shown(app));
        }
        if self.platform.hand_front_back(prev) { format!("the front was handed back to {}", self.visible_name(prev)) }
        else { format!("could not hand the front back to {}", self.visible_name(prev)) }
    }
}
// ---- end foreground rule ----

/// What to add to the note of a steal the action's own call caused, by how the action was delivered: an accessibility call (a pattern
/// or an AX action) sends no key, no pointer event and no focus request, so if the app came forward during it, the app (or the
/// accessibility provider in it) did that by itself. Empty for a delivery that could have caused it (keys, the pointer, the OS) or
/// one nobody named.
fn steal_cause(delivery: Option<&str>, action: &Action) -> &'static str {
    match (delivery, action) {
        // a focus request is what it asks for: its delivery is an accessibility call, but deskhand did send a focus request
        (_, Action::Perform(_, crate::Verb::Focus)) => "",
        (Some("ax"), _) => "; this was an accessibility call: deskhand sent no focus request, key or pointer event, so the app (or the accessibility provider in it) brought its window forward itself",
        _ => "",
    }
}


impl<P: Platform> Api for Engine<P> {
    fn plan(&mut self, app: &str, action: &Action) -> Result<Plan, ErrorCode> { Engine::plan(self, app, action) }
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { Engine::tree(self, app) }
    fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, ErrorCode> { Engine::tree_view(self, app, menus) }
    fn tree_read(&mut self, app: &str, menus: bool, since: Option<Base>) -> Result<TreeRead, ErrorCode> { Engine::tree_read(self, app, menus, since) }
    fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { Engine::act(self, app, action) }
    fn act_settled(&mut self, app: &str, action: &Action, cfg: &SettleConfig) -> Result<(Outcome, SettleReport), ErrorCode> { Engine::act_settled(self, app, action, cfg) }
    fn settle(&mut self, app: &str, cfg: &SettleConfig) -> Result<SettleReport, ErrorCode> { Engine::settle(self, app, cfg) }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { Ok(self.metrics_now()) }
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { Engine::apps(self) }
    fn app_infos(&mut self) -> Result<Vec<crate::AppInfo>, ErrorCode> { Engine::app_infos(self) }
    fn capability(&mut self, req: &Capability) -> Result<CapResult, ErrorCode> { Engine::capability(self, req) }
    fn resume(&mut self) -> Result<(), ErrorCode> { Engine::resume(self); Ok(()) }
    fn error_detail(&mut self) -> Option<String> { self.take_detail() }
    fn set_approval_id(&mut self, id: Option<String>) { Engine::set_approval_id(self, id) }
    fn risky_mode(&mut self) -> Option<RiskyMode> { Some(self.effective_risky()) }
    fn approval_notice(&mut self) -> Option<ApprovalNotice> { self.take_approval_notice() }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { Ok(self.diagnostics_now()) }
}

/// An open event subscription: the backend's events arrive in `rx` until this is dropped.
struct Listening {
    rx: Receiver<Event>,
    _sub: Subscription,
}

impl Listening {
    fn recv(&self, d: std::time::Duration) -> Recv {
        match self.rx.recv_timeout(d) {
            Ok(e) => Recv::Event(e),
            Err(RecvTimeoutError::Timeout) => Recv::Timeout,
            Err(RecvTimeoutError::Disconnected) => Recv::Closed,
        }
    }
}

impl<P: Platform> Engine<P> {
    /// The platform's checks, plus the engine's own: a stop the person asked for is a failing check, since
    /// nothing will act until they resume, and the usual first question when "nothing works" is why.
    pub fn diagnostics_now(&mut self) -> Vec<Check> {
        let mut checks = self.platform.diagnostics();
        // R4.1: what the policy is, when there is a file (or the policy is broken): its hash, version, capabilities and last reload
        if self.policy_note.is_some() || self.policy.is_broken() {
            let caps = self.policy.capability_rules().map_or_else(|| "every capability denied".to_string(), |c| c.summary());
            let note = self.policy_note.clone().unwrap_or_else(|| "no policy file".into());
            let detail = format!("{note}; capabilities: {caps}");
            checks.push(if self.policy.is_broken() {
                Check::new("policy", false, format!("{detail}; the policy is broken, so every app and capability is blocked until the file is fixed"))
            } else { Check::new("policy", true, detail) });
        }
        if self.is_stopped() {
            checks.push(Check::new("user stop", false, "stopped (Escape was pressed twice): actions are refused until `deskhand resume`; reads still work"));
        }
        checks
    }

    /// Subscribe to the app's events into a bounded buffer (a flooding app loses events rather than
    /// memory; a full buffer is activity anyway). `None` if the backend cannot, whatever the reason.
    fn listen(&self, app: &str) -> Option<Listening> {
        let (tx, rx) = sync_channel(EVENT_BUFFER);
        let sink: EventSink = std::sync::Arc::new(move |e: Event| { let _ = tx.try_send(e); });
        self.platform.subscribe(app, sink).ok().map(|_sub| Listening { rx, _sub })
    }

    /// `act`, then wait until the app has been quiet for `cfg.quiet_ms` (or `cfg.cap_ms` has passed),
    /// not counting sources that were already firing before the action. The subscription is opened before
    /// the action so nothing it causes is missed. A backend that cannot subscribe acts without waiting
    /// and the report says so; the action's own result and errors are unchanged.
    pub fn act_settled(&mut self, app: &str, action: &Action, cfg: &SettleConfig) -> Result<(Outcome, SettleReport), ErrorCode> {
        if cfg.is_off() { return self.act(app, action).map(|o| (o, SettleReport::off())); }
        self.refuse_if_stopped()?; // nothing will be done, so there is nothing to listen for
        self.check(app)?; // a blocked app is never subscribed to
        // nor is one the taint guard will refuse: no listening, no waiting for the quiet that never comes
        if self.guards.escalated(&self.actor) && self.guards.state.check_act(&self.actor, &self.names_of(app)).is_some() {
            return self.act(app, action).map(|o| (o, SettleReport::off()));
        }
        let Some(l) = self.listen(app) else {
            return self.act(app, action).map(|o| (o, SettleReport::unsupported(cfg)));
        };
        let mut s = Settler::new(*cfg);
        s.baseline(|d| l.recv(d));
        let o = self.act(app, action)?; // on an error there is nothing to wait for
        Ok((o, s.wait(|d| l.recv(d))))
    }

    /// Wait for the app to go quiet now (see `act_settled`), without acting.
    pub fn settle(&mut self, app: &str, cfg: &SettleConfig) -> Result<SettleReport, ErrorCode> {
        if cfg.is_off() { return Ok(SettleReport::off()); }
        self.check(app)?;
        let Some(l) = self.listen(app) else { return Ok(SettleReport::unsupported(cfg)) };
        let mut s = Settler::new(*cfg);
        s.baseline(|d| l.recv(d));
        Ok(s.wait(|d| l.recv(d)))
    }

    /// The counters, including focus events that arrived since the last call.
    pub fn metrics_now(&mut self) -> Metrics {
        self.absorb_focus();
        let mut m = self.metrics.clone();
        let c = self.platform.cache_stats(); // r5.5: the backend's event-id caches
        m.window_cache_hits = c.hits;
        m.window_cache_misses = c.misses;
        m.platform_calls = self.platform.platform_calls().unwrap_or_else(|| self.boundary_calls.count());
        m
    }

    /// The backend's running apps minus the ones the policy blocks, so an agent is never offered a
    /// name it could not use.
    pub fn apps(&mut self) -> Result<Vec<String>, ErrorCode> {
        let r = self.platform.apps();
        self.apps_from(r, None)
    }

    /// `apps`, with the platform's answer made already (F5: without the hub lock, on another thread; `detail` is what the backend said
    /// there about a failure).
    pub fn apps_from(&mut self, listed: Result<Vec<String>, ErrorCode>, detail: Option<String>) -> Result<Vec<String>, ErrorCode> {
        let mut names = match listed {
            Ok(n) => n,
            Err(e) => {
                if e == ErrorCode::Unavailable && self.last_detail.is_none() {
                    self.last_detail = detail.or_else(|| self.platform.unavailable_detail(""));
                }
                return Err(e);
            }
        };
        let policy = self.policy.clone();
        names.retain(|n| self.permits(&policy, n)); // a listing is not an attempt, so no block is counted
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// `apps`, each with what the backend knows of it (bundle id, pid, window count): the same apps, the same
    /// policy, the same order. A listing is not a read of any app, so it is not charged or counted as one.
    pub fn app_infos(&mut self) -> Result<Vec<crate::AppInfo>, ErrorCode> {
        let r = self.platform.app_infos();
        self.app_infos_from(r, None)
    }

    /// `app_infos`, with the platform's answer made already (see `apps_from`).
    pub fn app_infos_from(&mut self, listed: Result<Vec<crate::AppInfo>, ErrorCode>, detail: Option<String>) -> Result<Vec<crate::AppInfo>, ErrorCode> {
        let mut infos = match listed {
            Ok(i) => i,
            Err(e) => {
                if e == ErrorCode::Unavailable && self.last_detail.is_none() {
                    self.last_detail = detail.or_else(|| self.platform.unavailable_detail(""));
                }
                return Err(e);
            }
        };
        let policy = self.policy.clone();
        // judged by the name that reaches each instance, as a call would be (so a deny of one instance, or an alias the
        // process is known by, holds in the listing as it does in a call)
        infos.retain(|i| self.permits(&policy, &i.selector()));
        infos.sort_by(|a, b| a.name.cmp(&b.name).then(a.pid.cmp(&b.pid)));
        infos.dedup_by(|a, b| a.name == b.name && a.pid == b.pid);
        Ok(infos)
    }
}

/// A file (not a folder) that has an execute bit: a program, whatever it is called. Always false where there is no such bit.
fn is_program_file(path: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    { let _ = path; false }
}

#[cfg(test)]
mod heal_tests {
    use super::*;
    use crate::{FakePlatform, Node};

    /// A window with a "Safe" button (appends "safe" to the log) and a log. After one action, an
    /// "Ad" button appears at the top, so every id below it moves down by one.
    fn app(extra_drift: bool) -> FakePlatform {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
            Node::new("", "AXButton").with_title("Safe"),
            Node::new("", "AXTextArea").with_title("Log").with_value(""),
        ])]);
        t.assign_ids();
        let p = FakePlatform::with_tree("App", t).on_click_named("Safe", "Log", "safe;").on_click_named("Ad", "Log", "AD;");
        if extra_drift {
            p.drift_after(1, |t| {
                t.children[0].children.insert(0, Node::new("", "AXButton").with_title("Ad"));
                t.assign_ids();
            })
        } else { p }
    }

    fn click(id: &str) -> Action { Action::Click(ElementId(id.into())) }
    fn log(e: &mut Engine<FakePlatform>) -> String {
        e.platform.tree("App").unwrap().find("AXTextArea", Some("Log")).unwrap().value.clone().unwrap_or_default()
    }

    #[test]
    fn without_self_heal_a_stale_id_acts_on_the_wrong_element() {
        let mut e = Engine::new(app(true), Policy::deny(vec![]));
        let t = e.tree("App").unwrap();
        let safe = t.find("AXButton", Some("Safe")).unwrap().id.clone();
        assert_eq!(safe, "0.0");
        e.act("App", &click(&safe)).unwrap(); // fine, and now the UI moves
        let o = e.act("App", &click(&safe)).unwrap(); // the same id now names the Ad button
        assert!(o.healed_from.is_none());
        assert_eq!(log(&mut e), "safe;AD;", "the second click landed on the advert");
    }

    #[test]
    fn self_heal_compares_like_with_like_when_the_tree_was_served_with_menus_closed() {
        // a menu item titled like a window button must not make the look-alike counts differ
        let mut t = Node::new("", "AXApplication").with_children(vec![
            Node::new("", "AXMenuBar").with_children(vec![Node::new("", "AXMenuBarItem").with_title("File").with_children(vec![
                Node::new("", "AXMenu").with_children(vec![Node::new("", "AXButton").with_title("Safe")]),
            ])]),
            Node::new("", "AXWindow").with_children(vec![Node::new("", "AXButton").with_title("Safe")]),
        ]);
        t.assign_ids();
        let mut e = Engine::new(FakePlatform::with_tree("App", t), Policy::deny(vec![])).with_self_heal(true);
        let view = e.tree_view("App", false).unwrap();
        assert_eq!(view.all_matching("AXButton", "Safe").len(), 1, "the menu's copy is not in the view");
        let o = e.act("App", &click("1.0")).unwrap();
        assert!(o.healed_from.is_none(), "unique before and after: unchanged, not refused");
        assert_eq!(e.metrics.heal_refusals, 0);
    }

    #[test]
    fn the_same_title_under_a_different_window_is_not_the_element_that_was_read() {
        let window = |title: &str| Node::new("", "AXWindow").with_title(title).with_children(vec![Node::new("", "AXButton").with_title("OK")]);
        let mut before = Node::new("", "AXApplication").with_children(vec![window("Settings")]);
        before.assign_ids();
        let mut after = Node::new("", "AXApplication").with_children(vec![window("Delete everything?")]);
        after.assign_ids();
        let mut e = Engine::new(FakePlatform::with_tree("App", before).drift_after(1, move |t| *t = after.clone()), Policy::deny(vec![])).with_self_heal(true);
        e.tree("App").unwrap();
        e.act("App", &click("0.0")).unwrap(); // nothing has moved yet; after this the settings window is replaced
        // "OK" was unique before and is unique now, but it is in another window: not the same button
        assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(e.metrics.heal_refusals, 1);
    }

    #[test]
    fn one_sessions_read_is_not_the_reference_for_anothers_ids() {
        let mut e = Engine::new(app(true), Policy::deny(vec![])).with_self_heal(true);
        e.set_actor("a");
        e.tree("App").unwrap();
        e.set_actor("b");
        // b never read the app: nothing to compare with, so its id is used as given (and not healed from a's read)
        let o = e.act("App", &click("0.0")).unwrap();
        assert!(o.healed_from.is_none());
        assert_eq!(e.metrics.heal_reads, 0);
        e.set_actor("a");
        e.act("App", &click("0.0")).unwrap();
        assert_eq!(e.metrics.heal_reads, 1, "a's own read is still its reference");
        e.forget_actor("a");
        e.set_actor("a");
        e.act("App", &click("0.0")).unwrap();
        assert_eq!(e.metrics.heal_reads, 1, "forgotten when the session closed");
    }

    #[test]
    fn a_deny_written_with_the_display_name_blocks_access_by_the_process_name() {
        // `MSTeams` is the process; `Microsoft Teams` is what the user wrote in the deny list
        let p = FakePlatform::new("MSTeams").with_alias("Microsoft Teams");
        let mut e = Engine::new(p, Policy::deny(vec!["Microsoft Teams".into()]));
        assert_eq!(e.tree("MSTeams").unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.act("MSTeams", &click("0.0")).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.metrics.policy_blocks, 2);
        assert!(e.apps().unwrap().is_empty(), "and it is not offered");
    }

    #[test]
    fn an_allow_written_with_the_display_name_lets_the_process_name_through() {
        let p = FakePlatform::new("zen").with_alias("Zen");
        let mut e = Engine::new(p, Policy::allow_only(vec!["Zen".into()]));
        assert!(e.tree("zen").is_ok());
    }

    #[test]
    fn an_allow_does_not_reach_a_helper_inside_an_allowed_app() {
        // `Zen Helper` runs from Zen.app/.../Zen Helper.app: its aliases are [Zen, Zen Helper], its own is the last
        let p = FakePlatform::new("Zen Helper").with_alias("Zen").with_alias("Zen Helper");
        let mut e = Engine::new(p, Policy::allow_only(vec!["Zen".into()]));
        assert_eq!(e.tree("Zen Helper").unwrap_err(), ErrorCode::PolicyBlocked);
        // but a deny on the outer app still covers it
        let p = FakePlatform::new("Zen Helper").with_alias("Zen").with_alias("Zen Helper");
        let mut e = Engine::new(p, Policy::deny(vec!["Zen".into()]));
        assert_eq!(e.tree("Zen Helper").unwrap_err(), ErrorCode::PolicyBlocked);
    }

    fn stolen(seq: u64, after_ms: u64) -> FocusEvent {
        FocusEvent::Stolen { seq, app: "Zen".into(), from: "Notes [pid 5]".into(), to: "Zen [pid 9]".into(), after_ms }
    }

    #[test]
    fn the_engine_tells_the_platform_when_an_action_starts_and_ends_and_who_was_in_front() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        e.act("TextEdit", &click("0.0")).unwrap();
        e.act("TextEdit", &click("0.0")).unwrap();
        assert_eq!(*e.platform.focus_calls.borrow(), vec![(1, Some("Terminal".to_string())), (2, Some("Terminal".to_string()))]);
        assert_eq!(e.platform.focus_ends.get(), 2);
        let e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])).with_focus_restore(true);
        assert_eq!(e.platform.focus_restore_set.get(), Some(true));
    }

    #[test]
    fn a_late_steal_the_platform_saw_is_counted_once_and_told_with_the_next_result() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        let first = e.act("TextEdit", &click("0.0")).unwrap();
        assert!(!first.summary.contains("[focus:"), "{}", first.summary);
        e.platform.queue_focus_event(stolen(1, 140));
        e.platform.queue_focus_event(FocusEvent::Restored { seq: 1, to: "Notes [pid 5]".into() });
        let second = e.act("TextEdit", &click("0.0")).unwrap();
        assert!(second.summary.contains("[focus: Zen came to the front 140 ms after the previous action (it had been Notes); the front was handed back to Notes]"), "{}", second.summary);
        assert_eq!((e.metrics.focus_steals, e.metrics.late_focus_steals, e.metrics.focus_restored), (1, 1, 1));
        // told once, not on every result after
        assert!(!e.act("TextEdit", &click("0.0")).unwrap().summary.contains("[focus:"));
    }

    #[test]
    fn a_steal_seen_when_the_action_returned_is_not_counted_again_when_the_platform_reports_it() {
        let mut p = FakePlatform::new("TextEdit");
        p.steal_focus = true;
        let mut e = Engine::new(p, Policy::deny(vec![]));
        assert!(e.act("TextEdit", &click("0.0")).unwrap().focus_stolen);
        assert_eq!(e.metrics.focus_steals, 1);
        e.platform.queue_focus_event(stolen(1, 0));
        assert_eq!(e.metrics_now().focus_steals, 1, "the same steal, counted once");
        assert_eq!(e.metrics.late_focus_steals, 0);
    }

    #[test]
    fn an_allow_for_an_outer_app_does_not_reach_its_helper() {
        // `Zen Helper` runs inside `Zen.app`: its aliases hold the outer name, its own name is its own
        let helper = || FakePlatform::new("Zen Helper").with_alias("Zen");
        let mut e = Engine::new(helper().with_own_name("Zen Helper"), Policy::allow_only(vec!["Zen".into()]));
        assert_eq!(e.tree("Zen Helper").unwrap_err(), ErrorCode::PolicyBlocked);
        let mut e = Engine::new(helper().with_own_name("Zen Helper"), Policy::allow_only(vec!["Zen Helper".into()]));
        assert!(e.tree("Zen Helper").is_ok());
        // an app asked for by its process name is allowed by its own (bundle) name
        let mut e = Engine::new(FakePlatform::new("zen").with_alias("Zen").with_own_name("Zen"), Policy::allow_only(vec!["Zen".into()]));
        assert!(e.tree("zen").is_ok());
        // a process name that is not the app's own name does not become an allow identity
        let mut e = Engine::new(FakePlatform::new("Visual Studio Code").with_alias("Code").with_own_name("Visual Studio Code"), Policy::allow_only(vec!["Code".into()]));
        assert_eq!(e.tree("Visual Studio Code").unwrap_err(), ErrorCode::PolicyBlocked);
    }

    #[test]
    fn a_launch_is_checked_again_once_the_app_runs_under_its_real_name() {
        // denied by its process name, which only becomes known after it starts
        let p = FakePlatform::new("Visual Studio Code").with_launch_alias("Code");
        let mut e = Engine::new(p, Policy::deny(vec!["Code".into()]));
        assert_eq!(e.act("Visual Studio Code", &Action::Launch { activate: false }).unwrap_err(), ErrorCode::PolicyBlocked);
        // and from then on every action on it is refused too, under either name
        assert_eq!(e.act("Visual Studio Code", &Action::Activate).unwrap_err(), ErrorCode::PolicyBlocked);
        let mut ok = Engine::new(FakePlatform::new("Visual Studio Code").with_launch_alias("Code"), Policy::deny(vec!["Mail".into()]));
        assert!(ok.act("Visual Studio Code", &Action::Launch { activate: false }).is_ok());
    }

    #[test]
    fn a_launch_is_denied_by_any_name_but_allowed_only_by_the_id() {
        // `calc` is an entry whose display name (an alias here) is `Calculator`
        let mk = || FakePlatform::new("calc").with_alias("Calculator").with_own_name("calc");
        let launch = Action::Launch { activate: false };
        let mut e = Engine::new(mk(), Policy::deny(vec!["Calculator".into()]));
        assert_eq!(e.act("calc", &launch).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(!e.platform.was_launched(), "refused before the app started, not after");
        // an allow-list is satisfied by the id, never by a name the entry gives itself
        let mut e = Engine::new(mk(), Policy::allow_only(vec!["calc".into()]));
        assert!(e.act("calc", &launch).is_ok() && e.platform.was_launched());
        let mut e = Engine::new(mk(), Policy::allow_only(vec!["Calculator".into()]));
        assert_eq!(e.act("calc", &launch).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(!e.platform.was_launched());
    }

    #[test]
    fn a_sessions_own_policy_is_held_to_the_same_launch_rule_as_the_daemons() {
        let launch = Action::Launch { activate: false };
        let mk = |daemon: Policy, session: Option<Policy>| {
            let mut e = Engine::new(FakePlatform::new("shelly").with_launch_needing_allow().with_own_name("shelly"), daemon);
            e.set_actor_policy(session);
            e
        };
        // a session with a deny list only, under an unrestricted daemon: refused, nothing started, and it says what to do
        let mut e = mk(Policy::deny(vec![]), Some(Policy::deny(vec!["Mail".into()])));
        assert_eq!(e.act("shelly", &launch).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(!e.platform.was_launched());
        assert!(e.peek_detail().is_some_and(|d| d.contains("cannot be checked against a deny list")), "{:?}", e.peek_detail());
        // a daemon with a deny list only, under a session that has an allow-list: refused too
        let mut e = mk(Policy::deny(vec!["Mail".into()]), Some(Policy::allow_only(vec!["shelly".into()])));
        assert_eq!(e.act("shelly", &launch).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(!e.platform.was_launched());
        // a session allow-list that omits the id: refused
        let mut e = mk(Policy::deny(vec![]), Some(Policy::allow_only(vec!["Mail".into()])));
        assert_eq!(e.act("shelly", &launch).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(!e.platform.was_launched());
        // the daemon's allow-list omits it while the session's names it: refused (each policy that has one must allow it)
        let mut e = mk(Policy::allow_only(vec!["Mail".into()]), Some(Policy::allow_only(vec!["shelly".into()])));
        assert_eq!(e.act("shelly", &launch).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(!e.platform.was_launched());
        // both present and both allowing the id: passes
        let mut e = mk(Policy::allow_only(vec!["shelly".into()]), Some(Policy::allow_only(vec!["shelly".into()])));
        assert!(e.act("shelly", &launch).is_ok() && e.platform.was_launched());
        // an allow-list in the session under an unrestricted daemon, naming the id: passes
        let mut e = mk(Policy::deny(vec![]), Some(Policy::allow_only(vec!["shelly".into()])));
        assert!(e.act("shelly", &launch).is_ok());
        // a session with no policy of its own, or an unrestricted one: as the daemon's alone
        let mut e = mk(Policy::deny(vec![]), None);
        assert!(e.act("shelly", &launch).is_ok());
        let mut e = mk(Policy::deny(vec![]), Some(Policy::deny(vec![])));
        assert!(e.act("shelly", &launch).is_ok());
        // a platform whose launches can be judged is not held to it
        let mut e = Engine::new(FakePlatform::new("shelly"), Policy::deny(vec![]));
        e.set_actor_policy(Some(Policy::deny(vec!["Mail".into()])));
        assert!(e.act("shelly", &launch).is_ok());
    }

    #[test]
    fn where_a_launch_cannot_be_checked_a_deny_list_alone_refuses_it_and_an_allow_list_permits_by_id() {
        let launch = Action::Launch { activate: false };
        let mk = || FakePlatform::new("shelly").with_launch_needing_allow().with_own_name("shelly");
        // deny-only: refused, nothing started, and it says what to do
        let mut e = Engine::new(mk(), Policy::deny(vec!["Mail".into()]));
        assert_eq!(e.act("shelly", &launch).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(!e.platform.was_launched());
        assert!(e.peek_detail().is_some_and(|d| d.contains("cannot be checked against a deny list") && d.contains("--allow")), "{:?}", e.peek_detail());
        assert_eq!(e.metrics.policy_blocks, 1);
        // the running app is unaffected: activating and reading it work under the same policy
        assert!(e.act("shelly", &Action::Activate).is_ok() && e.tree("shelly").is_ok());
        // an allow-list that names the id is the person's explicit permission
        let mut e = Engine::new(mk(), Policy::allow_only(vec!["shelly".into()]));
        assert!(e.act("shelly", &launch).is_ok() && e.platform.was_launched());
        // and one that does not is refused as for any name
        let mut e = Engine::new(mk(), Policy::allow_only(vec!["Mail".into()]));
        assert_eq!(e.act("shelly", &launch).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(!e.platform.was_launched());
        // allow plus deny: the deny still wins
        let mut e = Engine::new(mk(), Policy::new(Some(vec!["shelly".into()]), vec!["shelly".into()]));
        assert_eq!(e.act("shelly", &launch).unwrap_err(), ErrorCode::PolicyBlocked);
        // no policy at all, or a platform whose launches can be judged: as before
        let mut e = Engine::new(mk(), Policy::deny(vec![]));
        assert!(e.act("shelly", &launch).is_ok());
        let mut e = Engine::new(FakePlatform::new("shelly"), Policy::deny(vec!["Mail".into()]));
        assert!(e.act("shelly", &launch).is_ok());
    }

    #[test]
    fn activating_on_purpose_is_not_a_steal_but_a_click_that_comes_forward_is() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        let o = e.act("TextEdit", &Action::Activate).unwrap();
        assert!(!o.focus_stolen, "the action asked for the front");
        assert_eq!(e.metrics.focus_steals, 0);
        assert!(!e.act("TextEdit", &Action::Launch { activate: true }).unwrap().focus_stolen);
        assert!(Action::Activate.wants_front() && Action::Launch { activate: true }.wants_front());
        assert!(!Action::Launch { activate: false }.wants_front() && !click("0.0").wants_front());
        let mut p = FakePlatform::new("TextEdit");
        p.steal_focus = true;
        let mut e = Engine::new(p, Policy::deny(vec![]));
        assert!(e.act("TextEdit", &click("0.0")).unwrap().focus_stolen);
    }

    #[test]
    fn a_focus_note_goes_to_the_session_whose_action_it_belongs_to_and_to_nobody_else() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        e.set_actor("a");
        e.act("TextEdit", &click("0.0")).unwrap(); // action 1, by a
        e.platform.queue_focus_event(stolen(1, 200));
        e.set_actor("b");
        let b = e.act("TextEdit", &click("0.0")).unwrap(); // action 2, by b
        assert!(!b.summary.contains("[focus:"), "b must not learn what happened to a's action: {}", b.summary);
        assert_eq!(e.metrics.focus_steals, 1, "but it is still counted");
        e.set_actor("a");
        let a = e.act("TextEdit", &click("0.0")).unwrap();
        assert!(a.summary.contains("Zen came to the front 200 ms"), "a is told: {}", a.summary);
        // a session that left is owed nothing, and its queue is dropped
        e.platform.queue_focus_event(stolen(3, 50)); // belongs to a's action 3
        e.forget_actor("a");
        e.set_actor("a");
        assert!(!e.act("TextEdit", &click("0.0")).unwrap().summary.contains("[focus:"));
    }

    #[test]
    fn a_focus_note_names_only_apps_the_session_may_know_about() {
        // Zen is blocked for this session, and Notes is not
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        e.set_actor("a");
        e.set_actor_policy(Some(Policy::deny(vec!["Zen".into()])));
        e.act("TextEdit", &click("0.0")).unwrap();
        e.platform.queue_focus_event(stolen(1, 120)); // Zen came forward, it had been Notes
        e.platform.queue_focus_event(FocusEvent::Restored { seq: 1, to: "Zen [pid 9]".into() });
        let o = e.act("TextEdit", &click("0.0")).unwrap();
        assert!(!o.summary.contains("Zen"), "a blocked app's name must not reach the session: {}", o.summary);
        assert!(o.summary.contains("another app came to the front 120 ms after the previous action (it had been Notes)"), "{}", o.summary);
        assert!(o.summary.contains("the front was handed back to another app"), "{}", o.summary);
        // the daemon's own policy applies too, whoever is asking
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec!["Notes".into()]));
        e.act("TextEdit", &click("0.0")).unwrap();
        e.platform.queue_focus_event(stolen(1, 10));
        let o = e.act("TextEdit", &click("0.0")).unwrap();
        assert!(o.summary.contains("(it had been another app)") && o.summary.contains("Zen came to the front"), "{}", o.summary);
    }

    #[test]
    fn failed_restores_are_counted_and_a_user_takeover_is_silent() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        e.act("TextEdit", &click("0.0")).unwrap(); // action 1
        e.platform.queue_focus_event(FocusEvent::RestoreFailed { seq: 1, to: "Notes".into() });
        e.platform.queue_focus_event(FocusEvent::UserTookOver { seq: 1 });
        let m = e.metrics_now();
        assert_eq!((m.focus_restore_failures, m.focus_steals), (1, 0));
        let o = e.act("TextEdit", &click("0.0")).unwrap();
        assert!(o.summary.contains("could not hand the front back to Notes"), "{}", o.summary);
        assert!(!o.summary.contains("user"), "{}", o.summary);
    }

    #[test]
    fn a_late_focus_steal_is_missed_by_default_and_caught_with_a_settle_time() {
        let late = || { let mut p = FakePlatform::new("TextEdit"); p.late_steal_focus = true; p };
        // default: the look right after the press sees nothing, which is the documented limit
        let mut e = Engine::new(late(), Policy::deny(vec![]));
        let o = e.act("TextEdit", &click("0.0")).unwrap();
        assert!(!o.focus_stolen);
        assert_eq!(e.metrics.focus_steals, 0);
        // with a settle time the second look catches it
        let mut e = Engine::new(late(), Policy::deny(vec![])).with_focus_settle(Duration::from_millis(5));
        let o = e.act("TextEdit", &click("0.0")).unwrap();
        assert!(o.focus_stolen, "the app came to the front after the press returned");
        assert_eq!(e.metrics.focus_steals, 1);
    }

    #[test]
    fn the_settle_wait_applies_to_presses_only_and_is_not_paid_when_a_steal_was_already_seen() {
        let wait = Duration::from_millis(300);
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])).with_focus_settle(wait);
        let t = Instant::now();
        e.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "x".into())).unwrap();
        assert!(t.elapsed() < wait, "a value write does not wait");
        let mut p = FakePlatform::new("TextEdit");
        p.steal_focus = true;
        let mut e = Engine::new(p, Policy::deny(vec![])).with_focus_settle(wait);
        let t = Instant::now();
        assert!(e.act("TextEdit", &click("0.0")).unwrap().focus_stolen);
        assert!(t.elapsed() < wait, "already seen: no reason to wait");
        let t = Instant::now();
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])).with_focus_settle(wait);
        e.act("TextEdit", &click("0.0")).unwrap();
        assert!(t.elapsed() >= wait, "a press with nothing seen yet does wait");
    }

    #[test]
    fn with_self_heal_the_stale_id_is_redirected_to_the_element_that_was_meant() {
        let mut e = Engine::new(app(true), Policy::deny(vec![])).with_self_heal(true);
        let t = e.tree("App").unwrap();
        let safe = t.find("AXButton", Some("Safe")).unwrap().id.clone();
        let first = e.act("App", &click(&safe)).unwrap();
        assert!(first.healed_from.is_none(), "nothing had moved yet");
        let second = e.act("App", &click(&safe)).unwrap();
        assert_eq!(second.healed_from.as_deref(), Some("0.0"));
        assert!(second.summary.contains("healed from 0.0"), "{}", second.summary);
        assert_eq!(log(&mut e), "safe;safe;", "it clicked Safe, where Safe is now");
        assert_eq!((e.metrics.heals, e.metrics.heal_refusals, e.metrics.heal_reads), (1, 0, 2));
    }

    #[test]
    fn an_element_that_is_gone_is_refused_not_replaced_by_its_neighbour() {
        let mut e = Engine::new(app(false), Policy::deny(vec![])).with_self_heal(true);
        e.tree("App").unwrap();
        // the Safe button disappears
        {
            let mut t = e.platform.tree("App").unwrap();
            t.children[0].children.remove(0);
            t.assign_ids();
            e.platform = FakePlatform::with_tree("App", t);
        }
        assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(e.metrics.heal_refusals, 1);
        assert_eq!(log(&mut e), "", "and nothing else was clicked instead");
    }

    #[test]
    fn look_alikes_that_changed_in_number_are_ambiguous_and_refused() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
            Node::new("", "AXButton").with_title("Delete"),
            Node::new("", "AXButton").with_title("Delete"),
        ])]);
        t.assign_ids();
        let mut e = Engine::new(FakePlatform::with_tree("App", t.clone()), Policy::deny(vec![])).with_self_heal(true);
        e.tree("App").unwrap(); // two Deletes; the agent means the second
        t.children[0].children.remove(1); // now there is one, and it is the first: which was meant?
        e.platform = FakePlatform::with_tree("App", t);
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(e.metrics.heal_refusals, 1);
    }

    #[test]
    fn a_pointer_action_on_a_moved_element_is_re_aimed_like_a_press_and_a_gone_one_is_refused() {
        use crate::{Button, Pointer, Spot};
        let mk = |banner: bool| {
            let mut kids = vec![Node::new("", "AXButton").with_title("Row"), Node::new("", "AXButton").with_title("Cell"), Node::new("", "AXTextArea").with_title("Log").with_value("")];
            if banner { kids.insert(0, Node::new("", "AXGroup")); }
            let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(kids)]);
            t.assign_ids();
            t
        };
        let el = |id: &str| Spot::Element(ElementId(id.into()));
        let mut e = Engine::new(FakePlatform::with_tree("App", mk(false)), Policy::deny(vec![])).with_self_heal(true);
        e.tree("App").unwrap();
        e.platform = FakePlatform::with_tree("App", mk(true)); // everything moved down one place
        let o = e.act("App", &Action::Pointer(Pointer::Click { at: el("0.0"), button: Button::Left, count: 1 })).unwrap();
        assert_eq!(o.healed_from.as_deref(), Some("0.0"));
        assert!(o.summary.contains("0.1"), "it aimed at where Row is now: {}", o.summary);
        // a drag has two elements and both are re-aimed; a fixed point is left alone
        let o = e.act("App", &Action::Pointer(Pointer::Drag { from: el("0.0"), to: el("0.1") })).unwrap();
        assert!(o.summary.contains("0.1 to 0.2"), "{}", o.summary);
        assert_eq!(e.metrics.heals, 3);
        let o = e.act("App", &Action::Pointer(Pointer::Drag { from: Spot::Point { x: 5, y: 5 }, to: el("0.1") })).unwrap();
        assert!(o.summary.contains("(5, 5) to 0.2"), "{}", o.summary);
        // an element that is gone is refused, and nothing is sent anywhere else
        let mut gone = mk(false);
        gone.children[0].children.remove(0);
        gone.assign_ids();
        e.platform = FakePlatform::with_tree("App", gone);
        assert_eq!(e.act("App", &Action::Pointer(Pointer::Hover { at: el("0.0") })).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn same_number_of_look_alikes_keeps_their_order() {
        let mk = |banner: bool| {
            let mut kids = vec![Node::new("", "AXButton").with_title("Row"), Node::new("", "AXButton").with_title("Row"), Node::new("", "AXTextArea").with_title("Log").with_value("")];
            if banner { kids.insert(0, Node::new("", "AXGroup")); }
            let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(kids)]);
            t.assign_ids();
            t
        };
        let mut e = Engine::new(FakePlatform::with_tree("App", mk(false)), Policy::deny(vec![])).with_self_heal(true);
        e.tree("App").unwrap();
        e.platform = FakePlatform::with_tree("App", mk(true));
        let o = e.act("App", &click("0.1")).unwrap(); // the SECOND Row, which is now 0.2
        assert_eq!(o.healed_from.as_deref(), Some("0.1"));
        assert!(o.summary.contains("0.2"), "{}", o.summary);
    }

    #[test]
    fn the_agents_own_read_stays_the_reference_across_several_healed_actions() {
        // three buttons read once; the UI shifts after the first click; the 2nd and 3rd old ids must
        // each still be matched against what the agent saw, not against the UI's new numbering
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
            Node::new("", "AXButton").with_title("A"),
            Node::new("", "AXButton").with_title("B"),
            Node::new("", "AXButton").with_title("C"),
            Node::new("", "AXTextArea").with_title("Log").with_value(""),
        ])]);
        t.assign_ids();
        let p = FakePlatform::with_tree("App", t)
            .on_click_named("A", "Log", "a;").on_click_named("B", "Log", "b;").on_click_named("C", "Log", "c;")
            .drift_after(1, |t| { t.children[0].children.insert(0, Node::new("", "AXGroup")); t.assign_ids(); });
        let mut e = Engine::new(p, Policy::deny(vec![])).with_self_heal(true);
        let seen = e.tree("App").unwrap();
        let ids: Vec<String> = ["A", "B", "C"].iter().map(|n| seen.find("AXButton", Some(n)).unwrap().id.clone()).collect();
        for id in &ids { e.act("App", &click(id)).unwrap(); }
        assert_eq!(log(&mut e), "a;b;c;");
        assert_eq!(e.metrics.heals, 2, "the first click came before the drift");
    }

    #[test]
    fn nothing_to_compare_with_means_no_healing_and_no_extra_reads() {
        let mut e = Engine::new(app(false), Policy::deny(vec![])).with_self_heal(true);
        e.act("App", &click("0.0")).unwrap(); // never read through this engine
        assert_eq!((e.metrics.heal_reads, e.metrics.heals), (0, 0));
    }

    #[test]
    fn it_is_off_by_default_and_costs_nothing_when_off() {
        let mut e = Engine::new(app(false), Policy::deny(vec![]));
        e.tree("App").unwrap();
        e.act("App", &click("0.0")).unwrap();
        assert_eq!((e.metrics.heal_reads, e.metrics.heals), (0, 0));
    }

    struct Words(Vec<&'static str>);
    impl PixelProvider for Words {
        fn read(&self, _app: &str) -> Result<Vec<Node>, ErrorCode> {
            Ok(self.0.iter().map(|w| Node::new("", "AXStaticText").with_value(*w)).collect())
        }
    }
    struct Boom;
    impl PixelProvider for Boom {
        fn read(&self, _: &str) -> Result<Vec<Node>, ErrorCode> { panic!("must not be called when the tree has content") }
    }

    #[test]
    fn an_empty_tree_falls_back_to_the_pixel_provider_and_says_so() {
        let empty = FakePlatform::with_tree("Game", Node::new("", "AXApplication"));
        let mut e = Engine::new(empty, Policy::deny(vec![])).with_pixels(Box::new(Words(vec!["Start", "Quit"])));
        let t = e.tree("Game").unwrap();
        let region = &t.children[0];
        assert_eq!((region.role.as_str(), region.id.as_str()), ("AXPixelRegion", "0"));
        assert!(region.title.contains("read-only"));
        assert_eq!(region.children[1].value.as_deref(), Some("Quit"));
        assert_eq!(region.children[1].id, "0.1");
        assert_eq!(e.metrics.pixel_fallbacks, 1);
    }

    #[test]
    fn the_fallback_is_only_for_empty_trees() {
        let mut e = Engine::new(FakePlatform::new("App"), Policy::deny(vec![])).with_pixels(Box::new(Boom));
        assert!(e.tree("App").unwrap().find("AXTextArea", None).is_some());
        assert_eq!(e.metrics.pixel_fallbacks, 0);
        // and without a provider an empty tree stays empty (no invented content)
        let mut e = Engine::new(FakePlatform::with_tree("Game", Node::new("", "AXApplication")), Policy::deny(vec![]));
        assert!(e.tree("Game").unwrap().children.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ElementId, FakePlatform};

    fn append(id: &str, t: &str) -> Action { Action::AppendText(ElementId(id.into()), t.into()) }

    #[test]
    fn apps_lists_what_the_policy_allows_without_counting_blocks() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::allow_only(vec!["TextEdit".into()]));
        assert_eq!(e.apps().unwrap(), ["TextEdit"]);
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec!["TextEdit".into()]));
        assert!(e.apps().unwrap().is_empty(), "a denied app is not offered");
        assert_eq!(e.metrics.policy_blocks, 0);
    }

    #[test]
    fn policy_blocks_before_touching_platform() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec!["TextEdit".into()]));
        assert_eq!(e.tree("TextEdit").unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.act("TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.metrics.policy_blocks, 2);
        assert_eq!(e.metrics.reads + e.metrics.actions, 0);
    }

    #[test]
    fn broken_policy_blocks_everything() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::broken());
        assert_eq!(e.tree("TextEdit").unwrap_err(), ErrorCode::PolicyBlocked);
    }

    #[test]
    fn verified_append_reports_diff_and_no_steal() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        let o = e.act("TextEdit", &append("0.1", "hello")).unwrap();
        assert!(o.verified && !o.focus_stolen);
        assert_eq!(o.before.as_deref(), Some(""));
        assert_eq!(o.after.as_deref(), Some("hello"));
        assert_eq!(e.metrics.focus_steals, 0);
        assert_eq!(e.tree("TextEdit").unwrap().find_by_id("0.1").unwrap().value.as_deref(), Some("hello"));
    }

    #[test]
    fn a_steal_during_an_accessibility_call_is_named_and_says_it_was_the_app_not_a_key_or_a_focus_request() {
        let mut p = FakePlatform::new("TextEdit");
        p.steal_focus = true;
        p.steal_focus_to = Some("Notes".into());
        let mut e = Engine::new(p, Policy::deny(vec![]));
        let o = e.act("TextEdit", &Action::TypeText("x".into())).unwrap();
        assert!(o.focus_stolen);
        assert!(o.summary.contains("[focus: Notes came to the front while the action ran"), "{}", o.summary);
        assert!(o.summary.contains("accessibility call") && o.summary.contains("no focus request, key or pointer event"), "{}", o.summary);
        // not for an app the actor may not see: the name is hidden like every other note's
        let mut p = FakePlatform::new("TextEdit");
        p.steal_focus = true;
        p.steal_focus_to = Some("Secret".into());
        let mut e = Engine::new(p, Policy::deny(vec!["Secret".into()]));
        let o = e.act("TextEdit", &Action::TypeText("x".into())).unwrap();
        assert!(o.summary.contains("another app came to the front while the action ran") && !o.summary.contains("Secret"), "{}", o.summary);
    }

    #[test]
    fn a_steal_by_a_key_event_is_not_blamed_on_the_app() {
        // the note is only for an action that sent nothing the app could have reacted to by itself
        let press = Action::Click(ElementId("0.0".into()));
        assert!(steal_cause(Some("event"), &press).is_empty() && steal_cause(Some("os"), &press).is_empty() && steal_cause(None, &press).is_empty());
        assert!(!steal_cause(Some("ax"), &press).is_empty());
    }

    #[test]
    fn a_focus_that_brought_the_app_forward_is_not_blamed_on_the_app() {
        // a focus verb is delivered as an accessibility call, but it IS a focus request: the cause must not say none was sent
        let focus = Action::Perform(ElementId("0.1".into()), crate::Verb::Focus);
        assert!(steal_cause(Some("ax"), &focus).is_empty());
        let mut p = FakePlatform::new("TextEdit");
        p.steal_focus = true;
        p.steal_focus_to = Some("Notes".into());
        let mut e = Engine::new(p, Policy::deny(vec![]));
        let o = e.act("TextEdit", &focus).unwrap();
        assert!(o.summary.contains("Notes came to the front while the action ran") && !o.summary.contains("no focus request"), "{}", o.summary);
    }

    #[test]
    fn focus_steal_is_counted() {
        let mut p = FakePlatform::new("TextEdit");
        p.steal_focus = true;
        let mut e = Engine::new(p, Policy::deny(vec![]));
        let o = e.act("TextEdit", &append("0.1", "x")).unwrap();
        assert!(o.focus_stolen);
        assert_eq!(e.metrics.focus_steals, 1);
    }

    #[test]
    fn verify_failure_is_counted() {
        let mut p = FakePlatform::new("TextEdit");
        p.corrupt_writes = true;
        let mut e = Engine::new(p, Policy::deny(vec![]));
        assert_eq!(e.act("TextEdit", &append("0.1", "x")).unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(e.metrics.verify_failures, 1);
    }

    #[test]
    fn click_is_counted_unverified() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        let o = e.act("TextEdit", &Action::Click(ElementId("0.0".into()))).unwrap();
        assert!(!o.verified);
        assert_eq!(e.metrics.unverified_actions, 1);
    }

    #[test]
    fn missing_element_is_not_found() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        assert_eq!(e.act("TextEdit", &append("9.9", "x")).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn reads_are_counted() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
        e.tree("TextEdit").unwrap();
        assert_eq!(e.metrics.reads, 1);
        assert!(e.metrics.read_bytes > 0);
    }
}

#[cfg(test)]
mod undo_tests {
    use super::*;
    use crate::FakePlatform;

    fn set(id: &str, t: &str) -> Action { Action::SetValue(ElementId(id.into()), t.into()) }
    fn append(id: &str, t: &str) -> Action { Action::AppendText(ElementId(id.into()), t.into()) }
    fn engine() -> Engine<FakePlatform> { Engine::new(FakePlatform::new("App"), Policy::deny(vec![])) }
    fn body(e: &Engine<FakePlatform>) -> String { e.platform.tree("App").unwrap().find_by_id("0.1").unwrap().value.clone().unwrap_or_default() }
    /// A change made behind the engine's back: the person typing, another agent, the app itself.
    fn outside(e: &Engine<FakePlatform>, v: &str) { e.platform.act("App", &set("0.1", v)).unwrap(); }

    #[test]
    fn undo_puts_back_the_last_change_and_is_checked_by_a_read_back() {
        let mut e = engine();
        e.act("App", &set("0.1", "one")).unwrap();
        e.act("App", &append("0.1", " two")).unwrap();
        e.act("App", &Action::TypeText(" three".into())).unwrap();
        assert_eq!(body(&e), "one two three");
        let o = e.act("App", &Action::Undo).unwrap();
        assert!(o.verified, "{o:?}");
        assert_eq!((o.before.as_deref(), o.after.as_deref()), (Some("one two three"), Some("one two")));
        assert!(o.summary.contains("undid the last change to 0.1"), "{}", o.summary);
        assert_eq!(body(&e), "one two");
        e.act("App", &Action::Undo).unwrap();
        assert_eq!(body(&e), "one");
        e.act("App", &Action::Undo).unwrap();
        assert_eq!(body(&e), "", "all the way back");
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::NotFound, "nothing left to undo");
        assert!(o.undo.is_none(), "the record is the engine's, not the caller's");
    }

    #[test]
    fn an_undo_is_not_itself_kept_so_there_is_no_redo_loop() {
        let mut e = engine();
        e.act("App", &set("0.1", "x")).unwrap();
        e.act("App", &Action::Undo).unwrap();
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(body(&e), "");
    }

    #[test]
    fn undo_refuses_when_something_else_changed_the_value_and_says_conflict() {
        let mut e = engine();
        e.act("App", &set("0.1", "v1")).unwrap();
        e.act("App", &set("0.1", "v2")).unwrap();
        outside(&e, "someone else was here");
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::Conflict);
        assert_eq!(body(&e), "someone else was here", "nothing was written");
        // the stale entry is dropped; once the value is what the one before left, that one can be undone
        outside(&e, "v1");
        e.act("App", &Action::Undo).unwrap();
        assert_eq!(body(&e), "", "back to before v1");
    }

    #[test]
    fn undo_refuses_even_a_change_that_looks_close() {
        for changed in ["v1 ", "V1", "v", "", "v1\n"] {
            let mut e = engine();
            e.act("App", &set("0.1", "v1")).unwrap();
            outside(&e, changed);
            assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::Conflict, "{changed:?}");
            assert_eq!(body(&e), changed);
        }
    }

    #[test]
    fn undo_is_per_session() {
        let mut e = engine();
        e.set_actor("alice");
        e.act("App", &set("0.1", "alice's")).unwrap();
        e.set_actor("bob");
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::NotFound, "bob never changed anything");
        assert_eq!(body(&e), "alice's");
        e.set_actor("alice");
        e.act("App", &Action::Undo).unwrap();
        assert_eq!(body(&e), "");
        // closing a session drops what it kept
        e.act("App", &set("0.1", "again")).unwrap();
        e.forget_actor("alice");
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn undo_goes_back_at_most_twenty_changes() {
        let mut e = engine();
        for i in 0..25 { e.act("App", &append("0.1", &format!("{i};"))).unwrap(); }
        for _ in 0..crate::UNDO_DEPTH { e.act("App", &Action::Undo).unwrap(); }
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(body(&e), "0;1;2;3;4;", "the oldest five are not kept");
    }

    #[test]
    fn a_failed_write_keeps_the_change_so_undo_can_be_tried_again() {
        let mut e = engine();
        e.act("App", &set("0.1", "keep me")).unwrap();
        e.platform.corrupt_writes = true;
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::VerifyFailed);
        e.platform.corrupt_writes = false;
        e.act("App", &Action::Undo).unwrap();
        assert_eq!(body(&e), "");
    }

    #[test]
    fn a_change_that_did_not_verify_is_not_kept() {
        let mut p = FakePlatform::new("App");
        p.corrupt_writes = true;
        let mut e = Engine::new(p, Policy::deny(vec![]));
        assert_eq!(e.act("App", &set("0.1", "x")).unwrap_err(), ErrorCode::VerifyFailed);
        e.platform.corrupt_writes = false;
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn undo_refuses_when_the_element_is_gone_or_the_id_names_something_else() {
        // after the first action the text area becomes a button (the window was rebuilt)
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
            Node::new("", "AXButton").with_title("Close"), Node::new("", "AXTextArea").with_value(""),
        ])]);
        t.assign_ids();
        let p = FakePlatform::with_tree("App", t).drift_after(1, |t| { t.children[0].children[1] = Node::new("0.1", "AXButton").with_title("Other"); });
        let mut e = Engine::new(p, Policy::deny(vec![]));
        e.act("App", &set("0.1", "x")).unwrap();
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::NotFound, "and the entry was dropped, not kept to refuse forever");
    }

    /// A backend that claims a password field's change was recorded: the engine must not keep it.
    struct Leaky;
    impl Platform for Leaky {
        fn tree(&self, _: &str) -> Result<Node, ErrorCode> {
            Ok(Node::new("", "AXApplication").with_children(vec![Node::new("0", "AXSecureTextField").with_title("Password")]))
        }
        fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> {
            Ok(Outcome::new("set 0", true).with_undo(UndoRecord::new("0", "AXSecureTextField", "Password", "hunter1", "hunter2")))
        }
    }

    #[test]
    fn a_password_fields_change_is_never_kept() {
        let mut e = Engine::new(Leaky, Policy::deny(vec![]));
        let o = e.act("App", &set("0", "hunter2")).unwrap();
        assert!(o.undo.is_none());
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::NotFound);
    }

    #[test]
    fn undo_with_self_heal_on_still_checks_and_writes_to_the_recorded_element() {
        let mut e = engine().with_self_heal(true);
        e.tree("App").unwrap();
        e.act("App", &set("0.1", "x")).unwrap();
        e.act("App", &Action::Undo).unwrap();
        assert_eq!(body(&e), "");
        assert_eq!(e.metrics.heals, 0);
    }

    #[test]
    fn an_undo_is_blocked_for_a_blocked_app() {
        let mut e = Engine::new(FakePlatform::new("App"), Policy::deny(vec!["App".into()]));
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::PolicyBlocked);
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;
    use crate::{FakePlatform, PlanVerdict};

    fn set(id: &str, t: &str) -> Action { Action::SetValue(ElementId(id.into()), t.into()) }

    /// Window: a "Safe" button, a "Log" text area. After one action an "Ad" button is inserted on top.
    fn drifting() -> FakePlatform {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
            Node::new("", "AXButton").with_title("Safe"), Node::new("", "AXTextArea").with_title("Log").with_value("hi"),
        ])]);
        t.assign_ids();
        FakePlatform::with_tree("App", t).drift_after(1, |t| { t.children[0].children.insert(0, Node::new("", "AXButton").with_title("Ad")); t.assign_ids(); })
    }

    #[test]
    fn a_plan_changes_nothing_and_counts_no_action() {
        let mut e = Engine::new(FakePlatform::new("App"), Policy::deny(vec![]));
        let before = e.platform.tree("App").unwrap();
        for a in [set("0.1", "x"), Action::Click(ElementId("0.0".into())), Action::TypeText("x".into()), Action::Key("Return".into()), Action::Activate, Action::Quit, Action::Launch { activate: false }, Action::Undo, Action::Menu { path: vec!["File".into(), "Save".into()] }] {
            e.plan("App", &a).unwrap();
        }
        assert_eq!(e.platform.tree("App").unwrap(), before, "nothing was written");
        assert_eq!((e.metrics.actions, e.metrics.unverified_actions), (0, 0));
        assert!(e.platform.focus_calls.borrow().is_empty(), "no focus watch was started: nothing acted");
        assert!(e.platform.chosen_menus.borrow().is_empty());
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::NotFound, "and nothing was recorded for undo either");
    }

    #[test]
    fn a_plan_says_what_the_act_would_say() {
        let mut e = Engine::new(FakePlatform::new("App"), Policy::deny(vec![]));
        let p = e.plan("App", &set("0.1", "x")).unwrap();
        assert_eq!(p.verdict, PlanVerdict::Would);
        assert!(p.target.unwrap().contains("AXTextArea"));
        assert!(e.act("App", &set("0.1", "x")).is_ok(), "and the act does work");
        let p = e.plan("App", &set("0.0", "x")).unwrap();
        assert_eq!(p.verdict, PlanVerdict::Doubtful, "a button is not a text control");
        assert_eq!(e.act("App", &set("0.0", "x")).unwrap_err(), ErrorCode::Unsupported, "and the act is refused, as the plan said");
        let p = e.plan("App", &set("0.7", "x")).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("not_found")));
        assert_eq!(e.act("App", &set("0.7", "x")).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(e.plan("Nope", &set("0.1", "x")).unwrap_err(), ErrorCode::NotFound, "an app that is not there is an error, not a plan");
    }

    #[test]
    fn a_blocked_app_is_a_refused_plan_and_is_not_read() {
        struct NoRead;
        impl Platform for NoRead {
            fn tree(&self, _: &str) -> Result<Node, ErrorCode> { panic!("a blocked app must not be read") }
            fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { panic!("a plan must not act") }
        }
        let mut e = Engine::new(NoRead, Policy::deny(vec!["Mail".into()]));
        let p = e.plan("Mail", &set("0.1", "x")).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("policy_blocked")));
        assert_eq!(e.metrics.policy_blocks, 1);
    }

    #[test]
    fn the_plan_reports_whether_self_heal_would_move_the_id() {
        let mut e = Engine::new(drifting(), Policy::deny(vec![])).with_self_heal(true);
        let t = e.tree("App").unwrap();
        let log = t.find("AXTextArea", Some("Log")).unwrap().id.clone();
        assert_eq!(log, "0.1");
        // nothing has moved yet
        let p = e.plan("App", &set(&log, "x")).unwrap();
        assert_eq!((p.verdict, p.healed_to), (PlanVerdict::Would, None));
        e.act("App", &Action::Click(ElementId("0.0".into()))).unwrap(); // the Ad button appears on top
        let p = e.plan("App", &set(&log, "x")).unwrap();
        assert_eq!((p.verdict, p.healed_to.as_deref()), (PlanVerdict::Would, Some("0.2")), "{p:?}");
        assert!(p.notes.iter().any(|n| n.contains("self-heal would act on 0.2")));
        assert_eq!(e.metrics.heals, 0, "a plan heals nothing and counts nothing as a heal");
        // and what the act then does is exactly that
        let o = e.act("App", &set(&log, "x")).unwrap();
        assert_eq!(o.healed_from.as_deref(), Some("0.1"));
    }

    #[test]
    fn without_self_heal_a_stale_id_cannot_be_detected_and_the_plan_does_not_pretend_to() {
        let mut e = Engine::new(drifting(), Policy::deny(vec![]));
        e.tree("App").unwrap();
        e.act("App", &Action::Click(ElementId("0.0".into()))).unwrap();
        let p = e.plan("App", &Action::Click(ElementId("0.1".into()))).unwrap();
        assert!(p.notes.is_empty() && p.healed_to.is_none(), "no record is kept without self-heal: {p:?}");
    }

    #[test]
    fn a_cmd_key_needs_the_app_in_front_and_the_plan_says_so() {
        let mut e = Engine::new(FakePlatform::new("App"), Policy::deny(vec![]));
        let p = e.plan("App", &Action::Key("cmd+a".into())).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("foreground_required")), "the fake's front is Terminal");
        assert_eq!(e.plan("App", &Action::Key("Return".into())).unwrap().verdict, PlanVerdict::Would);
        e.act("App", &Action::Activate).unwrap();
        assert_eq!(e.plan("App", &Action::Key("cmd+a".into())).unwrap().verdict, PlanVerdict::Would);
    }

    #[test]
    fn an_undo_plan_reads_the_stack_and_the_element() {
        let mut e = Engine::new(FakePlatform::new("App"), Policy::deny(vec![]));
        assert_eq!(e.plan("App", &Action::Undo).unwrap().code.as_deref(), Some("not_found"));
        e.act("App", &set("0.1", "new")).unwrap();
        let p = e.plan("App", &Action::Undo).unwrap();
        assert_eq!(p.verdict, PlanVerdict::Would);
        e.platform.act("App", &set("0.1", "changed")).unwrap();
        let p = e.plan("App", &Action::Undo).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("conflict")));
        assert_eq!(e.act("App", &Action::Undo).unwrap_err(), ErrorCode::Conflict, "the act agrees");
    }
}

#[cfg(test)]
mod menu_tests {
    use super::*;
    use crate::{FakeMenu, FakePlatform};

    fn menus() -> Vec<FakeMenu> {
        vec![
            FakeMenu::menu("File", vec![
                FakeMenu::item("New").shortcut("cmd+n"), FakeMenu::item("Save").shortcut("cmd+s"), FakeMenu::item("Save As…").shortcut("cmd+shift+s"),
                FakeMenu::item("Revert").disabled(), FakeMenu::menu("Export As", vec![FakeMenu::item("PDF…"), FakeMenu::item("Text").disabled()]),
                FakeMenu::item("Print…"), FakeMenu::item("print..."),
            ]),
            FakeMenu::menu("Edit", vec![FakeMenu::item("Copy").shortcut("cmd+c"), FakeMenu::item("Paste").disabled()]),
        ]
    }
    fn engine() -> Engine<FakePlatform> { Engine::new(FakePlatform::new("App").with_menus(menus()), Policy::deny(vec![])) }
    fn menu(p: &[&str]) -> Action { Action::Menu { path: p.iter().map(|s| s.to_string()).collect() } }
    fn list(e: &mut Engine<FakePlatform>, p: &[&str]) -> Result<Vec<crate::MenuItem>, ErrorCode> {
        match e.capability(&Capability::MenuList { app: "App".into(), path: p.iter().map(|s| s.to_string()).collect() })? {
            CapResult::Menu { items, .. } => Ok(items),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_menu_item_is_chosen_by_its_title_path_tolerantly() {
        let mut e = engine();
        let o = e.act("App", &menu(&["file", " save as... "])).unwrap();
        assert!(!o.verified && o.summary.contains("File > Save As…"), "{o:?}");
        assert_eq!(o.delivery.as_deref(), Some("ax"));
        assert_eq!(*e.platform.chosen_menus.borrow(), vec![vec!["File".to_string(), "Save As…".to_string()]]);
        e.act("App", &menu(&["File", "Export As", "PDF…"])).unwrap();
        assert_eq!(e.platform.chosen_menus.borrow().len(), 2);
    }

    #[test]
    fn what_is_refused_is_never_chosen() {
        let mut e = engine();
        for (path, code) in [
            (menu(&["File", "Revert"]), ErrorCode::Conflict),                // disabled
            (menu(&["Edit", "Paste"]), ErrorCode::Conflict),
            (menu(&["File", "Export As", "Text"]), ErrorCode::Conflict),
            (menu(&["File", "Export As"]), ErrorCode::InvalidInput),          // a submenu
            (menu(&["File"]), ErrorCode::InvalidInput),
            (menu(&["File", "print…"]), ErrorCode::InvalidInput),             // ambiguous: Print… and print...
            (menu(&["File", "Save", "More"]), ErrorCode::InvalidInput),       // Save has no submenu
            (menu(&["File", "Print"]), ErrorCode::NotFound),                  // no substring matches
            (menu(&["Window", "Zoom"]), ErrorCode::NotFound),
            (menu(&[]), ErrorCode::InvalidInput),
            (menu(&["File", "  "]), ErrorCode::InvalidInput),
        ] {
            let a = format!("{path:?}");
            assert_eq!(e.act("App", &path).unwrap_err(), code, "{a}");
        }
        assert!(e.platform.chosen_menus.borrow().is_empty(), "nothing was chosen by any refused call");
    }

    #[test]
    fn listing_a_menu_reads_only_the_menus_on_the_path() {
        let mut e = engine();
        let items = list(&mut e, &["File"]).unwrap();
        assert_eq!(items.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["New", "Save", "Save As…", "Revert", "Export As", "Print…", "print..."]);
        assert_eq!(items[2].shortcut.as_deref(), Some("cmd+shift+s"));
        assert!(!items[3].enabled && items[4].submenu);
        assert_eq!(*e.platform.menu_reads.borrow(), vec![vec![], vec![0]], "the bar and File; not Edit, not the submenus");
        e.platform.menu_reads.borrow_mut().clear();
        list(&mut e, &["file", "export as"]).unwrap();
        assert_eq!(*e.platform.menu_reads.borrow(), vec![vec![], vec![0], vec![0, 4]]);
        assert_eq!(list(&mut e, &[]).unwrap().len(), 2, "no path: the menu bar");
        assert_eq!(list(&mut e, &["Nope"]).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(list(&mut e, &["File", "Save"]).unwrap_err(), ErrorCode::InvalidInput, "an item is not a menu");
    }

    #[test]
    fn listing_menus_follows_the_policy() {
        let mut e = Engine::new(FakePlatform::new("App").with_menus(menus()), Policy::deny(vec!["App".into()]));
        assert_eq!(list(&mut e, &["File"]).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(e.platform.menu_reads.borrow().is_empty());
        assert_eq!(e.act("App", &menu(&["File", "Save"])).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.metrics.policy_blocks, 2);
    }

    #[test]
    fn the_plan_walks_the_menu_like_the_act_and_chooses_nothing() {
        use crate::PlanVerdict;
        let mut e = engine();
        let p = e.plan("App", &menu(&["File", "Save As..."])).unwrap();
        assert_eq!(p.verdict, PlanVerdict::Would);
        assert!(p.summary.contains("File > Save As…") && p.notes.iter().any(|n| n.contains("cmd+shift+s")), "{p:?}");
        for (path, code) in [(menu(&["File", "Revert"]), "conflict"), (menu(&["File", "print…"]), "invalid_input"), (menu(&["File", "Zip"]), "not_found")] {
            let a = format!("{path:?}");
            let p = e.plan("App", &path).unwrap();
            assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some(code)), "{a}");
        }
        assert!(e.platform.chosen_menus.borrow().is_empty());
        // a backend with no menus says it cannot
        let mut e = Engine::new(FakePlatform::new("App"), Policy::deny(vec![]));
        let p = e.plan("App", &menu(&["File", "Save"])).unwrap();
        assert_eq!(p.verdict, PlanVerdict::Refused);
    }
}

#[cfg(test)]
mod trust_tests {
    use super::*;
    use crate::{FakePlatform, ManualClock, Verb};

    fn click(id: &str) -> Action { Action::Click(ElementId(id.into())) }
    fn append(id: &str, t: &str) -> Action { Action::AppendText(ElementId(id.into()), t.into()) }

    /// Window: Send (0.0), Save (0.1), a text area "Log" (0.2). Clicking either button logs it.
    fn mail() -> FakePlatform {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
            Node::new("", "AXButton").with_title("Send"),
            Node::new("", "AXButton").with_title("Save"),
            Node::new("", "AXTextArea").with_title("Log").with_value(""),
        ])]);
        t.assign_ids();
        FakePlatform::with_tree("App", t).on_click_named("Send", "Log", "sent;").on_click_named("Save", "Log", "saved;")
    }

    fn log(e: &Engine<FakePlatform>) -> String {
        e.platform.tree("App").unwrap().find("AXTextArea", Some("Log")).unwrap().value.clone().unwrap_or_default()
    }

    // ---- user stop (R4.3) ----

    #[test]
    fn after_a_stop_every_kind_of_action_is_refused_and_nothing_reaches_the_platform() {
        let mut e = Engine::new(mail(), Policy::deny(vec![]));
        e.act("App", &click("0.1")).unwrap();
        e.platform.press_escape_twice();
        for a in [
            click("0.1"), append("0.2", "x"), Action::SetValue(ElementId("0.2".into()), "x".into()), Action::Perform(ElementId("0.1".into()), Verb::Focus),
            Action::TypeText("x".into()), Action::Key("Return".into()), Action::Launch { activate: false }, Action::Activate, Action::Quit,
            Action::TypeSecret { name: "vault".into() }, // r4.5 secrets: stopped before any value is loaded
        ] {
            assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::Stopped, "{a:?}");
        }
        assert_eq!(log(&e), "saved;", "nothing after the stop was delivered");
        assert_eq!((e.metrics.user_stops, e.metrics.stopped_refusals, e.metrics.actions), (1, 10, 1));
    }

    #[test]
    fn reads_still_work_while_stopped_and_the_clipboard_write_does_not() {
        let mut e = Engine::new(mail(), Policy::deny(vec![])).with_clipboard(ClipboardMode::ReadWrite);
        e.platform.press_escape_twice();
        assert!(e.tree("App").is_ok(), "the person can still be told what is on screen");
        assert!(e.capability(&Capability::ClipboardRead).is_ok());
        assert!(e.capability(&Capability::Screenshot { app: "App".into(), max_side: None }).is_ok());
        assert_eq!(e.capability(&Capability::ClipboardWrite { text: "x".into() }).unwrap_err(), ErrorCode::Stopped);
        assert_eq!(e.platform.capability(&Capability::ClipboardRead).unwrap(), CapResult::Text { text: String::new() }, "nothing was written");
    }

    #[test]
    fn resume_accepts_actions_again_and_a_second_stop_needs_a_second_double_press() {
        let mut e = Engine::new(mail(), Policy::deny(vec![]));
        e.platform.press_escape_twice();
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::Stopped);
        assert!(e.is_stopped());
        assert!(e.resume());
        assert!(!e.is_stopped());
        assert!(e.act("App", &click("0.1")).is_ok());
        assert_eq!(e.metrics.resumes, 1);
        assert!(!e.resume(), "resuming when not stopped says so and counts nothing");
        assert_eq!(e.metrics.resumes, 1);
        e.platform.press_escape_twice();
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::Stopped);
        assert_eq!(e.metrics.user_stops, 2);
    }

    #[test]
    fn a_stop_the_platform_saw_but_no_action_has_noticed_is_registered_before_a_resume_lifts_it() {
        let mut e = Engine::new(mail(), Policy::deny(vec![]));
        e.platform.press_escape_twice();
        assert!(e.resume(), "it was stopped");
        assert_eq!((e.metrics.user_stops, e.metrics.resumes), (1, 1));
        assert!(e.act("App", &click("0.1")).is_ok(), "and the flag is not left behind to stop the next action");
    }

    #[test]
    fn the_stop_is_checked_before_the_policy_and_the_budget_so_a_stopped_call_costs_nothing() {
        let mut e = Engine::new(mail(), Policy::deny(vec!["App".into()])).with_budgets(Budgets { actions_per_minute: Some(1), ..Budgets::default() });
        e.stop();
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::Stopped);
        assert_eq!(e.metrics.policy_blocks, 0);
        e.resume();
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::PolicyBlocked);
        let mut e = Engine::new(mail(), Policy::deny(vec![])).with_budgets(Budgets { actions_per_minute: Some(1), ..Budgets::default() });
        e.stop();
        for _ in 0..5 { assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::Stopped); }
        e.resume();
        assert!(e.act("App", &click("0.1")).is_ok(), "the refused calls spent none of the one action a minute");
    }

    #[test]
    fn doctor_says_when_stopped() {
        let mut e = Engine::new(mail(), Policy::deny(vec![]));
        assert!(e.diagnostics_now().iter().all(|c| c.ok));
        e.platform.press_escape_twice();
        let c = e.diagnostics_now();
        let stop = c.iter().find(|c| c.name == "user stop").expect("a stop check");
        assert!(!stop.ok && stop.detail.contains("deskhand resume"), "{stop:?}");
    }

    // ---- risky-action gate (R4.4) ----

    #[test]
    fn it_is_off_by_default_and_presses_send() {
        let mut e = Engine::new(mail(), Policy::deny(vec![]));
        e.tree("App").unwrap();
        e.act("App", &click("0.0")).unwrap();
        assert_eq!(log(&e), "sent;");
        assert_eq!((e.metrics.risky_blocks, e.metrics.risky_reads), (0, 0), "off costs nothing: no extra read");
    }

    #[test]
    fn deny_refuses_send_names_the_rule_and_never_reaches_the_platform() {
        let mut e = Engine::new(mail(), Policy::deny(vec![])).with_risky(RiskyMode::Deny);
        e.tree("App").unwrap();
        assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::RiskyBlocked);
        let d = e.take_detail().unwrap();
        assert!(d.contains("\"Send\"") && d.contains("\"send\"") && d.contains("--risky deny"), "{d}");
        assert_eq!(e.take_detail(), None, "told once");
        assert_eq!(log(&e), "", "the button was not pressed");
        assert_eq!(e.metrics.risky_blocks, 1);
        // a harmless button in the same window is pressed as usual
        assert!(e.act("App", &click("0.1")).is_ok());
        assert_eq!(log(&e), "saved;");
        assert_eq!(e.metrics.actions, 1, "the refused press is not an action that ran");
    }

    #[test]
    fn perform_is_gated_too_but_other_actions_are_not() {
        let mut e = Engine::new(mail(), Policy::deny(vec![])).with_risky(RiskyMode::Deny);
        e.tree("App").unwrap();
        assert_eq!(e.act("App", &Action::Perform(ElementId("0.0".into()), Verb::Focus)).unwrap_err(), ErrorCode::RiskyBlocked);
        assert!(e.act("App", &Action::Perform(ElementId("0.1".into()), Verb::Focus)).is_ok());
        // typing and keys have no element to judge: documented as outside the gate
        assert!(e.act("App", &Action::TypeText("hi".into())).is_ok());
        assert!(e.act("App", &Action::Key("Return".into())).is_ok());
    }

    #[test]
    fn an_id_never_read_through_this_engine_is_judged_on_a_fresh_read() {
        // no `tree` call first: nothing was served, so the gate reads the app itself
        let mut e = Engine::new(mail(), Policy::deny(vec![])).with_risky(RiskyMode::Deny);
        assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::RiskyBlocked);
        assert_eq!(e.metrics.risky_reads, 1);
        assert!(e.act("App", &click("0.1")).is_ok());
    }

    #[test]
    fn the_ui_moving_under_the_agent_cannot_walk_it_onto_send() {
        // the agent read "Save" at 0.0; then a Send button was inserted above, so id 0.0 is now Send
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
            Node::new("", "AXButton").with_title("Save"),
            Node::new("", "AXTextArea").with_title("Log").with_value(""),
        ])]);
        t.assign_ids();
        let p = FakePlatform::with_tree("App", t).on_click_named("Send", "Log", "sent;")
            .drift_after(0, |t| { t.children[0].children.insert(0, Node::new("", "AXButton").with_title("Send")); t.assign_ids(); });
        let mut e = Engine::new(p, Policy::deny(vec![])).with_risky(RiskyMode::Deny);
        e.tree("App").unwrap(); // served: 0.0 is Save
        // the drift is scripted to run after the first successful action: do one harmless thing
        e.act("App", &Action::Key("Return".into())).unwrap();
        assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::RiskyBlocked, "0.0 is Send now, whatever it was when read");
        assert_eq!(log(&e), "");
    }

    #[test]
    fn what_the_agent_meant_is_judged_even_if_the_element_has_since_changed() {
        // the agent read "Send" at 0.0; the UI now shows "Save" there. It meant to send: refuse (it can re-read).
        let mut e = Engine::new(mail(), Policy::deny(vec![])).with_risky(RiskyMode::Deny);
        e.tree("App").unwrap();
        let mut t = e.platform.tree("App").unwrap();
        t.children[0].children[0].title = "Save".into();
        e.platform = FakePlatform::with_tree("App", t);
        assert_eq!(e.act("App", &click("0.0")).unwrap_err(), ErrorCode::RiskyBlocked);
    }

    #[test]
    fn with_self_heal_the_element_actually_hit_is_judged_not_the_stale_id() {
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
            Node::new("", "AXButton").with_title("Save"),
            Node::new("", "AXButton").with_title("Send"),
            Node::new("", "AXTextArea").with_title("Log").with_value(""),
        ])]);
        t.assign_ids();
        let p = FakePlatform::with_tree("App", t).on_click_named("Send", "Log", "sent;").on_click_named("Save", "Log", "saved;")
            .drift_after(1, |t| { t.children[0].children.insert(0, Node::new("", "AXGroup")); t.assign_ids(); });
        let mut e = Engine::new(p, Policy::deny(vec![])).with_self_heal(true).with_risky(RiskyMode::Deny);
        e.tree("App").unwrap();
        e.act("App", &click("0.0")).unwrap(); // Save; then a group is inserted: Send is now 0.2
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::RiskyBlocked, "0.1 was Send when read, and heals to 0.2");
        assert_eq!(log(&e), "saved;");
    }

    #[test]
    fn an_element_that_does_not_exist_is_left_to_the_platform_to_report() {
        let mut e = Engine::new(mail(), Policy::deny(vec![])).with_risky(RiskyMode::Deny);
        assert_eq!(e.act("App", &click("9.9")).unwrap_err(), ErrorCode::NotFound, "nothing to judge: the platform says it is not there");
    }

    #[test]
    fn a_read_the_gate_cannot_make_refuses_the_press() {
        let mut e = Engine::new(mail(), Policy::deny(vec![])).with_risky(RiskyMode::Deny);
        // the app is not the one the fake serves: the gate's read fails, and so does the press
        assert_eq!(e.act("Other", &click("0.1")).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(e.metrics.actions, 0);
    }

    // ---- budgets (R4.8) ----

    fn limited(b: Budgets) -> (Engine<FakePlatform>, ManualClock) {
        let clock = ManualClock::new(1_000_000);
        (Engine::new(mail(), Policy::deny(vec![])).with_budgets(b).with_clock(Box::new(clock.clone())), clock)
    }

    #[test]
    fn actions_per_minute_refuse_with_a_retry_hint_and_recover() {
        let (mut e, clock) = limited(Budgets { actions_per_minute: Some(2), ..Budgets::default() });
        e.act("App", &click("0.1")).unwrap();
        e.act("App", &click("0.1")).unwrap();
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::RateLimited);
        let d = e.take_detail().unwrap();
        assert!(d.contains("2 actions per minute") && d.contains("retry after 30000 ms"), "{d}");
        assert_eq!(log(&e), "saved;saved;");
        assert_eq!(e.metrics.rate_limited, 1);
        clock.advance(29_999);
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::RateLimited);
        clock.advance(1);
        assert!(e.act("App", &click("0.1")).is_ok());
    }

    #[test]
    fn each_session_has_its_own_budget() {
        let (mut e, _) = limited(Budgets { actions_per_minute: Some(1), ..Budgets::default() });
        e.set_actor("a");
        e.act("App", &click("0.1")).unwrap();
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::RateLimited);
        e.set_actor("b");
        assert!(e.act("App", &click("0.1")).is_ok(), "b has not acted");
        e.set_actor("a");
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::RateLimited);
        e.forget_actor("a"); // a closed its session and opened another
        e.set_actor("a");
        assert!(e.act("App", &click("0.1")).is_ok(), "a new session starts with a full budget");
    }

    #[test]
    fn a_policy_block_does_not_spend_a_token() {
        let clock = ManualClock::new(0);
        let mut e = Engine::new(mail(), Policy::deny(vec!["Nope".into()])).with_budgets(Budgets { actions_per_minute: Some(1), ..Budgets::default() }).with_clock(Box::new(clock));
        let mut blocked = Engine::new(FakePlatform::new("Nope"), Policy::deny(vec!["Nope".into()]));
        assert_eq!(blocked.act("Nope", &click("0.0")).unwrap_err(), ErrorCode::PolicyBlocked);
        assert!(e.act("App", &click("0.1")).is_ok());
    }

    #[test]
    fn bytes_read_per_minute_let_one_big_read_through_then_make_the_next_wait() {
        let (mut e, clock) = limited(Budgets { read_bytes_per_minute: Some(50), ..Budgets::default() });
        let size = e.tree("App").unwrap().render().len() as u64;
        assert!(size > 50, "the fixture read is larger than the allowance ({size})");
        assert_eq!(e.tree("App").unwrap_err(), ErrorCode::RateLimited);
        let d = e.take_detail().unwrap();
        assert!(d.contains("50 bytes read per minute") && d.contains("retry after"), "{d}");
        assert_eq!(e.metrics.reads, 1);
        // actions are not reads, and are not held up by the read debt
        assert!(e.act("App", &click("0.1")).is_ok());
        clock.advance(60_000 * size / 50 + 60_000);
        assert!(e.tree("App").is_ok());
    }

    #[test]
    fn clipboard_reads_and_screenshots_are_reads_and_a_clipboard_write_is_an_action() {
        let clock = ManualClock::new(0);
        let mut e = Engine::new(mail(), Policy::deny(vec![])).with_clipboard(ClipboardMode::ReadWrite)
            .with_budgets(Budgets { actions_per_minute: Some(1), read_bytes_per_minute: Some(10), ..Budgets::default() }).with_clock(Box::new(clock));
        e.capability(&Capability::ClipboardWrite { text: "x".into() }).unwrap();
        assert_eq!(e.capability(&Capability::ClipboardWrite { text: "y".into() }).unwrap_err(), ErrorCode::RateLimited);
        e.capability(&Capability::Screenshot { app: "App".into(), max_side: None }).unwrap(); // charges its size: in debt
        assert_eq!(e.capability(&Capability::ClipboardRead).unwrap_err(), ErrorCode::RateLimited);
    }

    #[test]
    fn focus_steals_per_session_end_in_a_refusal_that_says_waiting_does_not_help() {
        let clock = ManualClock::new(0);
        let mut p = mail();
        p.steal_focus = true;
        let mut e = Engine::new(p, Policy::deny(vec![])).with_budgets(Budgets { max_focus_steals: Some(2), ..Budgets::default() }).with_clock(Box::new(clock.clone()));
        e.set_actor("a");
        assert!(e.act("App", &click("0.1")).unwrap().focus_stolen);
        e.platform.set_frontmost("Terminal"); // the person switched back, so the next action steals again
        assert!(e.act("App", &click("0.1")).unwrap().focus_stolen);
        clock.advance(10_000_000);
        assert_eq!(e.act("App", &click("0.1")).unwrap_err(), ErrorCode::RateLimited);
        assert!(e.take_detail().unwrap().contains("waiting will not help"));
        e.set_actor("b");
        assert!(e.act("App", &click("0.1")).is_ok(), "b has caused none");
    }

    #[test]
    fn no_budgets_means_no_state_and_no_refusals() {
        let mut e = Engine::new(mail(), Policy::deny(vec![]));
        for _ in 0..200 { e.act("App", &click("0.1")).unwrap(); e.tree("App").unwrap(); }
        assert!(e.budget_state.is_empty());
        assert_eq!(e.metrics.rate_limited, 0);
    }
}

#[cfg(test)]
mod read_tests {
    use super::*;
    use crate::{FakePlatform, Node};

    fn form() -> Node {
        let rows: Vec<Node> = (0..20).map(|i| Node::new("", "AXTextField").with_title(format!("Field number {i}")).with_value(format!("v{i}"))).collect();
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_title("Form").with_children(rows)]);
        t.assign_ids();
        t
    }
    fn engine() -> Engine<FakePlatform> { Engine::new(FakePlatform::with_tree("Form", form()), Policy::deny(vec![])) }

    #[test]
    fn reads_are_numbered_and_a_later_read_can_be_only_what_changed() {
        let mut e = engine();
        let first = e.tree_read("Form", true, None).unwrap();
        assert!(matches!(first, TreeRead::Full { version: Some(1), .. }));
        e.act("Form", &Action::SetValue(ElementId("0.3".into()), "new".into())).unwrap();
        let TreeRead::Delta { version, base, delta } = e.tree_read("Form", true, Some(Base::Version(1))).unwrap() else { panic!("a delta") };
        assert_eq!((version, base), (2, 1));
        assert_eq!(delta.changed.len(), 1);
        assert_eq!(delta.changed[0].id, "0.3");
        assert_eq!(delta.changed[0].value.as_deref(), Some("new"));
        assert_eq!(e.metrics.reads, 2, "a delta is still one read of the app, counted as one");
    }

    #[test]
    fn one_actors_version_means_nothing_to_another() {
        let mut e = engine();
        e.set_actor("alice");
        e.tree_read("Form", true, None).unwrap();
        e.set_actor("bob");
        // bob guesses alice's version number, or asks for "the latest": he gets the whole tree, not a delta of hers
        assert!(matches!(e.tree_read("Form", true, Some(Base::Version(1))).unwrap(), TreeRead::Full { .. }));
        e.forget_actor("bob");
        assert!(matches!(e.tree_read("Form", true, Some(Base::Latest)).unwrap(), TreeRead::Full { .. }), "bob has read nothing himself");
        e.set_actor("alice");
        assert!(matches!(e.tree_read("Form", true, Some(Base::Latest)).unwrap(), TreeRead::Delta { .. }), "alice still has hers");
    }

    #[test]
    fn a_session_that_closed_leaves_nothing_to_compare_with() {
        let mut e = engine();
        e.set_actor("alice");
        e.tree_read("Form", true, None).unwrap();
        e.forget_actor("alice");
        assert!(matches!(e.tree_read("Form", true, Some(Base::Version(1))).unwrap(), TreeRead::Full { version: Some(1), .. }), "numbering starts again");
    }

    #[test]
    fn a_blocked_app_is_refused_and_nothing_of_it_is_kept() {
        let mut e = Engine::new(FakePlatform::with_tree("Form", form()), Policy::deny(vec!["Form".into()]));
        assert_eq!(e.tree_read("Form", true, None).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.tree_read("Form", true, Some(Base::Latest)).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.metrics.policy_blocks, 2);
        assert_eq!(e.views.tracked(), 0, "nothing of the blocked app was kept");
    }

    #[test]
    fn plain_reads_are_not_numbered_and_do_not_move_the_base() {
        let mut e = engine();
        e.tree_read("Form", true, None).unwrap();
        e.act("Form", &Action::SetValue(ElementId("0.3".into()), "new".into())).unwrap();
        e.tree_view("Form", true).unwrap(); // find, element_at and the like read this way
        let TreeRead::Delta { base, .. } = e.tree_read("Form", true, Some(Base::Latest)).unwrap() else { panic!() };
        assert_eq!(base, 1);
    }
}

#[cfg(test)]
mod settle_tests {
    use super::*;
    use crate::{EventKind, FakePlatform, SettleEnd};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    fn engine() -> Engine<FakePlatform> { Engine::new(FakePlatform::new("App"), Policy::deny(vec![])) }
    fn append() -> Action { Action::AppendText(ElementId("0.1".into()), "hi".into()) }
    fn quick() -> SettleConfig { SettleConfig::quiet(40) }

    /// A thread that emits an event every `every_ms` until stopped; `id` picks the source.
    fn ticker(bus: crate::FakeBus, every_ms: u64, id: impl Fn(u64) -> String + Send + 'static) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
        let stop = Arc::new(AtomicBool::new(false));
        let s = Arc::clone(&stop);
        let h = std::thread::spawn(move || {
            let mut i = 0;
            while !s.load(Ordering::Relaxed) {
                bus.emit(Event::new("App", EventKind::ValueChanged).with_id(id(i)));
                i += 1;
                std::thread::sleep(Duration::from_millis(every_ms));
            }
        });
        (stop, h)
    }

    #[test]
    fn an_action_that_changes_the_ui_settles_and_keeps_its_own_outcome() {
        let mut e = engine();
        let (o, r) = e.act_settled("App", &append(), &quick()).unwrap();
        assert!(o.verified && o.summary.contains("appended"), "{o:?}");
        assert_eq!(r.end, SettleEnd::Quiet, "{r:?}");
        assert!(r.events >= 1, "the append's own change event was counted: {r:?}");
        assert!(r.waited_ms >= 40, "waited at least the quiet period after the action: {r:?}");
        assert_eq!(e.platform.bus().subscriber_count(), 0, "the subscription is released");
    }

    #[test]
    fn a_ticking_clock_does_not_hold_the_settle_open() {
        // One source that was already firing before the action and fires again around it. The fake delivers
        // it on subscribe and after the action itself, so what is learned and what is ignored does not depend
        // on how a ticker thread happens to be scheduled (a thread starved past the 50 ms baseline window
        // left the source unlearned and every later tick counted: the settle ran to the cap, flaking on CI).
        let mut p = FakePlatform::new("App");
        p.ticking = vec![Event::new("App", EventKind::ValueChanged).with_id("0.9")];
        let mut e = Engine::new(p, Policy::deny(vec![]));
        let (_, r) = e.act_settled("App", &Action::Key("Return".into()), &SettleConfig::quiet(100)).unwrap();
        assert_eq!(r.end, SettleEnd::Quiet, "{r:?}");
        assert!(r.ignored >= 1 && r.noisy_sources == 1 && r.events == 0, "{r:?}");
        assert!(r.waited_ms < r.cap_ms, "far below the cap: {r:?}");
    }

    #[test]
    fn a_source_that_keeps_changing_is_cut_off_at_the_cap() {
        let mut e = engine();
        // a new source every time, so nothing is ever baseline noise
        let (stop, h) = ticker(e.platform.bus(), 10, |i| format!("0.{}", i + 100));
        let t0 = Instant::now();
        let (_, r) = e.act_settled("App", &Action::Key("Return".into()), &SettleConfig::quiet(250).with_cap(700)).unwrap();
        stop.store(true, Ordering::Relaxed);
        h.join().unwrap();
        assert_eq!(r.end, SettleEnd::Cap, "{r:?}");
        assert!(t0.elapsed() < Duration::from_millis(2500));
        assert!(r.line().unwrap().contains("did not settle"));
    }

    #[test]
    fn a_backend_that_cannot_subscribe_acts_without_waiting_and_says_so() {
        let mut p = FakePlatform::new("App");
        p.no_events = true;
        let mut e = Engine::new(p, Policy::deny(vec![]));
        let t0 = Instant::now();
        let (o, r) = e.act_settled("App", &append(), &SettleConfig::quiet(500)).unwrap();
        assert!(o.verified);
        assert_eq!(r.end, SettleEnd::Unsupported);
        assert!(t0.elapsed() < Duration::from_millis(200), "no wait");
        assert!(r.line().unwrap().contains("cannot report change events"));
        assert_eq!(e.settle("App", &quick()).unwrap().end, SettleEnd::Unsupported);
    }

    #[test]
    fn off_means_no_subscription_and_no_wait() {
        let mut e = engine();
        let (o, r) = e.act_settled("App", &append(), &SettleConfig::off()).unwrap();
        assert!(o.verified);
        assert_eq!(r.end, SettleEnd::Off);
        assert_eq!(r.line(), None);
        assert_eq!(e.settle("App", &SettleConfig::off()).unwrap().end, SettleEnd::Off);
    }

    #[test]
    fn a_blocked_app_is_refused_before_anything_is_subscribed_or_done() {
        let mut e = Engine::new(FakePlatform::new("App"), Policy::deny(vec!["App".into()]));
        let t0 = Instant::now();
        assert_eq!(e.act_settled("App", &append(), &SettleConfig::quiet(2000)).err(), Some(ErrorCode::PolicyBlocked));
        assert!(t0.elapsed() < Duration::from_millis(50), "refused before the 100 ms baseline listen: {:?}", t0.elapsed());
        assert_eq!(e.settle("App", &quick()).err(), Some(ErrorCode::PolicyBlocked));
        assert_eq!(e.platform.tree("App").unwrap().find_by_id("0.1").unwrap().value.as_deref(), Some(""), "nothing was typed");
    }

    #[test]
    fn a_failed_action_returns_its_error_at_once() {
        let mut e = engine();
        let t0 = Instant::now();
        let r = e.act_settled("App", &Action::Click(ElementId("9.9".into())), &SettleConfig::quiet(1000));
        assert_eq!(r.err(), Some(ErrorCode::NotFound));
        assert!(t0.elapsed() < Duration::from_millis(900), "no settle wait after an error");
        assert_eq!(e.platform.bus().subscriber_count(), 0);
    }

    #[test]
    fn settle_alone_waits_for_quiet() {
        let mut e = engine();
        let r = e.settle("App", &quick()).unwrap();
        assert_eq!((r.end, r.events), (SettleEnd::Quiet, 0));
    }
}

/// How the features meet: the risky gate on every path that can press, the dry run next to the gate and the
/// stop, a launch next to a session's own policy. Added by the integration review of the merged branches.
#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::{Bounds, Button, FakeMenu, FakePlatform, Pointer, Spot};

    /// A window with a Send button (0.0) and a Save button (0.1) side by side, each with a place on screen.
    fn placed() -> FakePlatform {
        let mut win = Node::new("", "AXWindow").with_title("Mail");
        win.bounds = Some(Bounds::new(0, 0, 400, 300));
        let mut send = Node::new("", "AXButton").with_title("Send");
        send.bounds = Some(Bounds::new(10, 10, 80, 30));
        let mut save = Node::new("", "AXButton").with_title("Save");
        save.bounds = Some(Bounds::new(110, 10, 80, 30));
        win.children = vec![send, save];
        let mut t = Node::new("", "AXApplication").with_children(vec![win]);
        t.assign_ids();
        FakePlatform::with_tree("App", t)
    }

    fn pointer_click(at: Spot) -> Action { Action::Pointer(Pointer::Click { at, button: Button::Left, count: 1 }) }
    fn el(id: &str) -> Spot { Spot::Element(ElementId(id.into())) }
    fn pt(x: i32, y: i32) -> Spot { Spot::Point { x, y } }

    fn guarded(p: FakePlatform) -> Engine<FakePlatform> {
        p.set_frontmost("App"); // pointer actions only go to the app in front
        Engine::new(p, Policy::deny(vec![])).with_risky(RiskyMode::Deny)
    }

    // ---- the risky gate must not be bypassed by the other ways to press ----

    #[test]
    fn a_pointer_click_on_send_is_refused_by_element_and_by_position() {
        let mut e = guarded(placed());
        e.tree("App").unwrap();
        assert_eq!(e.act("App", &pointer_click(el("0.0"))).unwrap_err(), ErrorCode::RiskyBlocked, "by element id");
        assert!(e.take_detail().unwrap().contains("\"Send\""));
        assert_eq!(e.act("App", &pointer_click(pt(20, 20))).unwrap_err(), ErrorCode::RiskyBlocked, "by screen position over the Send button");
        assert_eq!(e.act("App", &Action::Pointer(Pointer::Click { at: pt(20, 20), button: Button::Left, count: 2 })).unwrap_err(), ErrorCode::RiskyBlocked, "a double click is a press too");
        assert_eq!(e.metrics.risky_blocks, 3);
        assert_eq!(e.metrics.actions, 0, "nothing reached the platform");
        // the same clicks on Save, and everything that only moves or looks, still work
        assert!(e.act("App", &pointer_click(el("0.1"))).is_ok());
        assert!(e.act("App", &pointer_click(pt(120, 20))).is_ok());
        assert!(e.act("App", &Action::Pointer(Pointer::Hover { at: pt(20, 20) })).is_ok());
        assert!(e.act("App", &Action::Pointer(Pointer::Click { at: pt(20, 20), button: Button::Right, count: 1 })).is_ok(), "a right click opens a menu, it does not press");
    }

    #[test]
    fn a_point_the_gate_cannot_place_is_refused_rather_than_guessed() {
        // a backend that gives no positions at all: the gate cannot tell what is under (20, 20)
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![Node::new("", "AXButton").with_title("Send")])]);
        t.assign_ids();
        let mut e = guarded(FakePlatform::with_tree("App", t));
        assert_eq!(e.act("App", &pointer_click(pt(20, 20))).unwrap_err(), ErrorCode::RiskyBlocked);
        assert!(e.take_detail().unwrap().contains("cannot tell"), "the model is told why");
        // with the gate off the click goes through, as before
        let mut off = Engine::new(placed(), Policy::deny(vec![]));
        off.platform.set_frontmost("App");
        assert!(off.act("App", &pointer_click(pt(20, 20))).is_ok());
        assert_eq!(off.metrics.risky_reads, 0);
    }

    #[test]
    fn a_menu_choice_that_means_delete_is_refused_and_a_save_is_not() {
        let menus = vec![FakeMenu::menu("File", vec![FakeMenu::item("Save"), FakeMenu::item("Empty Trash…")]), FakeMenu::menu("Edit", vec![FakeMenu::item("Delete")])];
        let mut e = guarded(FakePlatform::new("App").with_menus(menus));
        for path in [["File", "Empty Trash…"], ["Edit", "Delete"]] {
            let a = Action::Menu { path: path.iter().map(|s| s.to_string()).collect() };
            assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::RiskyBlocked, "{path:?}");
            assert!(e.take_detail().is_some());
        }
        assert!(e.platform.chosen_menus.borrow().is_empty(), "nothing was chosen");
        assert!(e.act("App", &Action::Menu { path: vec!["File".into(), "Save".into()] }).is_ok());
        assert_eq!(e.metrics.risky_blocks, 2);
        // gate off: allowed
        let mut off = Engine::new(FakePlatform::new("App").with_menus(vec![FakeMenu::menu("Edit", vec![FakeMenu::item("Delete")])]), Policy::deny(vec![]));
        assert!(off.act("App", &Action::Menu { path: vec!["Edit".into(), "Delete".into()] }).is_ok());
    }

    // ---- a dry run says what the real call would say ----

    fn click(id: &str) -> Action { Action::Click(ElementId(id.into())) }

    #[test]
    fn a_dry_run_forecasts_the_risky_gate_for_every_way_to_press() {
        let menus = vec![FakeMenu::menu("Edit", vec![FakeMenu::item("Delete"), FakeMenu::item("Copy")])];
        let mut e = guarded(placed().with_menus(menus));
        e.tree("App").unwrap();
        for (a, why) in [
            (click("0.0"), "press by id"),
            (Action::Perform(ElementId("0.0".into()), crate::Verb::Focus), "perform"),
            (pointer_click(el("0.0")), "pointer click by id"),
            (pointer_click(pt(20, 20)), "pointer click by position"),
            (Action::Menu { path: vec!["Edit".into(), "Delete".into()] }, "menu"),
        ] {
            let p = e.plan("App", &a).unwrap();
            assert_eq!((p.verdict, p.code.as_deref()), (crate::PlanVerdict::Refused, Some("risky_blocked")), "{why}: {p:?}");
        }
        // what would be let through is forecast as such
        for a in [click("0.1"), pointer_click(pt(120, 20)), Action::Menu { path: vec!["Edit".into(), "Copy".into()] }] {
            assert_eq!(e.plan("App", &a).unwrap().verdict, crate::PlanVerdict::Would, "{a:?}");
        }
        assert_eq!(e.metrics.risky_blocks, 0, "a forecast is not a refusal: nothing is counted");
        assert_eq!(e.metrics.actions, 0);
        // with the gate off the same press is forecast as fine
        let mut off = Engine::new(placed(), Policy::deny(vec![]));
        assert_eq!(off.plan("App", &click("0.0")).unwrap().verdict, crate::PlanVerdict::Would);
    }

    #[test]
    fn a_dry_run_while_stopped_says_stopped() {
        let mut e = Engine::new(placed(), Policy::deny(vec![]));
        e.stop();
        let p = e.plan("App", &click("0.1")).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (crate::PlanVerdict::Refused, Some("stopped")), "{p:?}");
        assert!(p.render().contains("resume"), "{}", p.render());
        assert_eq!(e.metrics.stopped_refusals, 0, "a forecast is not a refused action");
        e.resume();
        assert_eq!(e.plan("App", &click("0.1")).unwrap().verdict, crate::PlanVerdict::Would);
    }

    #[test]
    fn a_dry_run_of_a_launch_does_not_need_the_app_to_be_running() {
        // "Mail" is not running (the fake only has App): a launch plan must not try to read it
        let mut e = Engine::new(FakePlatform::new("App"), Policy::deny(vec![]));
        let p = e.plan("Mail", &Action::Launch { activate: false }).unwrap();
        assert_eq!(p.verdict, crate::PlanVerdict::Would, "{p:?}");
        // and a policy block is still a refused plan that was never read
        let mut e = Engine::new(FakePlatform::new("App"), Policy::deny(vec!["Mail".into()]));
        assert_eq!(e.plan("Mail", &Action::Launch { activate: false }).unwrap().code.as_deref(), Some("policy_blocked"));
    }

    #[test]
    fn a_dry_run_reads_the_app_and_so_counts_against_the_read_budget() {
        let mut e = Engine::new(placed(), Policy::deny(vec![])).with_budgets(Budgets { read_bytes_per_minute: Some(10), ..Budgets::default() });
        assert!(e.plan("App", &click("0.1")).is_ok(), "the first read goes through and puts the session in debt");
        assert_eq!(e.plan("App", &click("0.1")).unwrap_err(), ErrorCode::RateLimited, "a loop of dry runs cannot read without limit");
        assert!(e.take_detail().unwrap().contains("retry after"));
    }

    // ---- a launch next to the session's own policy ----

    #[test]
    fn a_launch_is_checked_against_the_sessions_own_policy_once_it_runs_under_its_real_name() {
        // the session denies `Code`; it asks for `Visual Studio Code`, which only becomes `Code` once started
        let p = FakePlatform::new("Visual Studio Code").with_launch_alias("Code");
        let mut e = Engine::new(p, Policy::deny(vec![]));
        e.set_actor_policy(Some(Policy::deny(vec!["Code".into()])));
        assert_eq!(e.act("Visual Studio Code", &Action::Launch { activate: false }).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(e.metrics.policy_blocks, 1);
        // a session with no such deny launches as usual
        let mut ok = Engine::new(FakePlatform::new("Visual Studio Code").with_launch_alias("Code"), Policy::deny(vec![]));
        ok.set_actor_policy(Some(Policy::deny(vec!["Mail".into()])));
        assert!(ok.act("Visual Studio Code", &Action::Launch { activate: false }).is_ok());
    }

    // ---- the stop next to a settled action ----

    #[test]
    fn a_stopped_settled_action_is_refused_at_once_without_waiting_to_listen() {
        let mut e = Engine::new(placed(), Policy::deny(vec![]));
        e.stop();
        let t0 = Instant::now();
        let r = e.act_settled("App", &click("0.1"), &SettleConfig::quiet(2000));
        assert_eq!(r.err(), Some(ErrorCode::Stopped));
        assert!(t0.elapsed() < Duration::from_millis(50), "refused before the baseline listen: {:?}", t0.elapsed());
        assert_eq!(e.metrics.stopped_refusals, 1, "counted once");
        assert_eq!(e.platform.bus().subscriber_count(), 0);
    }

    #[test]
    fn a_refusal_detail_nobody_took_is_not_attached_to_a_later_dry_runs_error() {
        let mut e = Engine::new(placed(), Policy::deny(vec![]));
        e.last_detail = Some("retry after 5 ms".into()); // what a read that was refused left behind, unread
        assert_eq!(e.plan("Nope", &click("0.1")).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(e.peek_detail(), None, "a dry run starts with no detail of its own");
    }

    // ---- anchors (merged from the anchored-pointer branch) go through the same gate ----

    fn anch(id: &str, rx: f64, ry: f64) -> Spot { Spot::Anchor(crate::Anchor::new(ElementId(id.into()), rx, ry, 0).unwrap()) }

    #[test]
    fn an_anchored_click_or_drag_is_judged_at_the_point_it_resolves_to() {
        let mut e = guarded(placed());
        e.tree("App").unwrap();
        // the window is 400x300: (0.05, 0.1) is (20, 30), over Send; (0.375, 0.0833) is about (150, 25), over Save
        let over_send = anch("0", 0.05, 0.1);
        let over_save = anch("0", 0.375, 0.0833);
        assert_eq!(e.act("App", &pointer_click(over_send.clone())).unwrap_err(), ErrorCode::RiskyBlocked);
        assert_eq!(e.act("App", &drag(over_save.clone(), over_send.clone())).unwrap_err(), ErrorCode::RiskyBlocked);
        assert_eq!(e.act("App", &pointer_click(anch("0.0", 0.5, 0.5))).unwrap_err(), ErrorCode::RiskyBlocked, "an anchor in Send itself");
        assert!(e.act("App", &pointer_click(over_save.clone())).is_ok());
        assert!(e.act("App", &drag(over_save.clone(), anch("0.1", 0.5, 0.5))).is_ok());
        // and a dry run says the same
        assert_eq!(e.plan("App", &pointer_click(over_send)).unwrap().code.as_deref(), Some("risky_blocked"));
        assert_eq!(e.plan("App", &pointer_click(over_save)).unwrap().verdict, crate::PlanVerdict::Would);
    }

    // ---- an element end is pressed at its centre ----

    /// Save (0.1) at (110,10)-(190,40), with a small Send popover lying over Save's centre (150, 25).
    fn covered_save() -> FakePlatform {
        let mut win = Node::new("", "AXWindow").with_title("Mail");
        win.bounds = Some(Bounds::new(0, 0, 400, 300));
        let mut send = Node::new("", "AXButton").with_title("Send");
        send.bounds = Some(Bounds::new(10, 10, 80, 30));
        let mut save = Node::new("", "AXButton").with_title("Save");
        save.bounds = Some(Bounds::new(110, 10, 80, 30));
        let mut cover = Node::new("", "AXButton").with_title("Send now");
        cover.bounds = Some(Bounds::new(140, 15, 20, 20));
        let mut other = Node::new("", "AXButton").with_title("Open");
        other.bounds = Some(Bounds::new(210, 10, 80, 30));
        win.children = vec![send, save, other, cover];
        let mut t = Node::new("", "AXApplication").with_children(vec![win]);
        t.assign_ids();
        FakePlatform::with_tree("App", t)
    }

    #[test]
    fn a_pointer_end_that_names_a_harmless_element_is_refused_when_a_risky_control_covers_its_centre() {
        let mut e = guarded(covered_save());
        e.tree("App").unwrap();
        // the label of Save is fine, but the press lands on the control over it
        for (a, why) in [
            (pointer_click(el("0.1")), "click"),
            (drag(el("0.2"), el("0.1")), "drag release"),
            (drag(el("0.1"), el("0.2")), "drag start"),
            (pointer_click(anch("0.1", 0.5, 0.5)), "anchor at the centre"),
        ] {
            assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::RiskyBlocked, "{why}");
            assert!(e.take_detail().unwrap().contains("(150, 25)") || why == "anchor at the centre", "{why}");
        }
        assert_eq!(e.metrics.actions, 0);
        // an element nothing covers is pressed as before
        assert!(e.act("App", &pointer_click(el("0.2"))).is_ok());
        assert!(e.act("App", &drag(el("0.2"), el("0.2"))).is_ok());
        // a press by id (the accessibility press, no point) is judged by label alone
        assert!(e.act("App", &click("0.1")).is_ok());
        // and the dry run says the same
        for a in [pointer_click(el("0.1")), drag(el("0.2"), el("0.1"))] {
            assert_eq!(e.plan("App", &a).unwrap().code.as_deref(), Some("risky_blocked"), "{a:?}");
        }
        assert_eq!(e.plan("App", &pointer_click(el("0.2"))).unwrap().verdict, crate::PlanVerdict::Would);
    }

    #[test]
    fn an_anchors_element_is_judged_by_the_label_the_agent_read_even_when_the_point_is_clear() {
        let mut e = guarded(placed());
        e.tree("App").unwrap(); // the agent read 0.0 as "Send"
        // the UI changed under it: 0.0 now says Save, so the point it resolves to is harmless
        let mut t = placed().tree("App").unwrap();
        t.children[0].children[0].title = "Save".into();
        e.platform = placed();
        e.platform.edit_tree(|n| *n = t.clone());
        e.platform.set_frontmost("App");
        assert_eq!(e.act("App", &pointer_click(anch("0.0", 0.5, 0.5))).unwrap_err(), ErrorCode::RiskyBlocked);
        assert!(e.take_detail().unwrap().contains("\"Send\""), "judged by what was read");
    }

    #[test]
    fn a_pointer_end_whose_element_is_missing_or_has_no_position_is_refused_not_let_through() {
        // Save (0.1) is the only element with no position; everything else is placed
        let mut t = placed().tree("App").unwrap();
        t.children[0].children[1].bounds = None;
        let mut e = guarded(FakePlatform::with_tree("App", t));
        for (a, why) in [
            (pointer_click(el("0.1")), "no position"), (pointer_click(el("0.7")), "not in the read"),
            (drag(pt(20, 60), el("0.1")), "drag end, no position"), (drag(el("0.7"), pt(20, 60)), "drag start, not in the read"),
        ] {
            assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::RiskyBlocked, "{why}");
            let d = e.take_detail().unwrap();
            assert!(d.contains("cannot tell") && d.contains("--risky allow"), "{why}: {d}");
        }
        assert_eq!(e.metrics.actions, 0);
        // the dry run gives the same answer in the same cases
        for a in [pointer_click(el("0.1")), pointer_click(el("0.7")), drag(pt(20, 60), el("0.1"))] {
            let p = e.plan("App", &a).unwrap();
            assert_eq!((p.verdict, p.code.as_deref()), (crate::PlanVerdict::Refused, Some("risky_blocked")), "{a:?}: {p:?}");
            assert!(p.summary.contains("cannot"), "{}", p.summary);
        }
        // with the gate off the platform decides, as before
        let mut off = Engine::new(placed(), Policy::deny(vec![]));
        off.platform.set_frontmost("App");
        assert_eq!(off.act("App", &pointer_click(el("0.7"))).unwrap_err(), ErrorCode::NotFound);
    }

    // ---- the point gate and the drag: fail closed ----

    fn drag(from: Spot, to: Spot) -> Action { Action::Pointer(Pointer::Drag { from, to }) }

    #[test]
    fn a_drag_is_judged_at_both_ends_by_element_and_by_position() {
        let mut e = guarded(placed());
        e.tree("App").unwrap();
        // from a harmless spot onto Send: the release presses it
        for (a, why) in [
            (drag(pt(120, 20), pt(20, 20)), "point to Send's position"),
            (drag(el("0.1"), el("0.0")), "Save to Send by id"),
            (drag(pt(120, 20), el("0.0")), "point to Send by id"),
            (drag(pt(20, 20), pt(120, 20)), "from Send"),
            (drag(el("0.0"), pt(120, 20)), "from Send by id"),
        ] {
            assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::RiskyBlocked, "{why}");
            assert!(e.take_detail().is_some(), "{why}");
        }
        assert_eq!(e.metrics.actions, 0, "nothing reached the platform");
        // between harmless spots, and hover and scroll anywhere, are fine
        assert!(e.act("App", &drag(pt(120, 20), pt(150, 20))).is_ok());
        assert!(e.act("App", &drag(el("0.1"), pt(150, 25))).is_ok());
        assert!(e.act("App", &Action::Pointer(Pointer::Hover { at: pt(20, 20) })).is_ok());
        assert!(e.act("App", &Action::Pointer(Pointer::Scroll { at: pt(20, 20), dx: 0, dy: 3, unit: crate::ScrollUnit::Lines })).is_ok());
        // with the gate off, the same drag goes through
        let mut off = Engine::new(placed(), Policy::deny(vec![]));
        off.platform.set_frontmost("App");
        assert!(off.act("App", &drag(pt(120, 20), pt(20, 20))).is_ok(), "gate off: allowed as before");
    }

    #[test]
    fn a_dry_run_forecasts_a_drag_onto_send() {
        let mut e = guarded(placed());
        e.tree("App").unwrap();
        for a in [drag(pt(120, 20), pt(20, 20)), drag(el("0.1"), el("0.0")), drag(el("0.0"), pt(120, 20))] {
            let p = e.plan("App", &a).unwrap();
            assert_eq!((p.verdict, p.code.as_deref()), (crate::PlanVerdict::Refused, Some("risky_blocked")), "{a:?}: {p:?}");
        }
        assert_eq!(e.plan("App", &drag(pt(120, 20), pt(150, 20))).unwrap().verdict, crate::PlanVerdict::Would);
        assert_eq!(e.metrics.risky_blocks, 0);
    }

    #[test]
    fn one_interactive_control_with_no_position_makes_every_point_click_unjudgeable() {
        // Send is placed, but a second button reports no bounds: it could be what is under any point
        let mut t = placed().tree("App").unwrap();
        t.children[0].children.push(Node::new("", "AXButton").with_title("Mystery"));
        t.assign_ids();
        let p = FakePlatform::with_tree("App", t);
        let mut e = guarded(p);
        for a in [pointer_click(pt(120, 20)), drag(pt(120, 20), pt(150, 20))] {
            assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::RiskyBlocked, "{a:?}");
            let d = e.take_detail().unwrap();
            assert!(d.contains("report no position") && d.contains("--risky allow"), "{d}");
        }
        assert_eq!(e.plan("App", &pointer_click(pt(120, 20))).unwrap().code.as_deref(), Some("risky_blocked"));
        // a pointer end that names an element is pressed at its centre, so it needs the positions too
        assert_eq!(e.act("App", &pointer_click(el("0.1"))).unwrap_err(), ErrorCode::RiskyBlocked);
        // but a press or perform by id is by label alone, and needs none
        assert!(e.act("App", &click("0.1")).is_ok());
    }

    #[test]
    fn a_point_inside_nothing_the_app_reports_is_refused_not_cleared() {
        let mut e = guarded(placed());
        for a in [pointer_click(pt(900, 900)), drag(pt(120, 20), pt(-5, -5))] {
            assert_eq!(e.act("App", &a).unwrap_err(), ErrorCode::RiskyBlocked, "{a:?}");
            assert!(e.take_detail().unwrap().contains("inside none of the windows or elements"));
        }
    }

    #[test]
    fn overlapping_siblings_are_all_judged_not_only_the_smallest() {
        // a small harmless Save button lies on top of a larger Send button, and both hold (120, 20)
        let mut win = Node::new("", "AXWindow").with_title("Mail");
        win.bounds = Some(Bounds::new(0, 0, 400, 300));
        let mut send = Node::new("", "AXButton").with_title("Send");
        send.bounds = Some(Bounds::new(100, 0, 100, 60));
        let mut save = Node::new("", "AXButton").with_title("Save");
        save.bounds = Some(Bounds::new(110, 10, 30, 20));
        win.children = vec![save, send];
        let mut t = Node::new("", "AXApplication").with_children(vec![win]);
        t.assign_ids();
        let mut e = guarded(FakePlatform::with_tree("App", t));
        assert_eq!(e.act("App", &pointer_click(pt(120, 20))).unwrap_err(), ErrorCode::RiskyBlocked);
        assert!(e.take_detail().unwrap().contains("\"Send\""));
        assert_eq!(e.act("App", &drag(pt(120, 20), pt(300, 200))).unwrap_err(), ErrorCode::RiskyBlocked);
        // where only the harmless one is, it goes through
        assert!(e.act("App", &pointer_click(pt(300, 200))).is_ok());
    }
}

// --- anchored pointer targets: tests (begin)
#[cfg(test)]
mod anchor_tests {
    use super::*;
    use crate::{Bounds, Button, Pointer, Spot};
    use crate::plan::Verdict;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// An app with a canvas. The tree can be swapped under the engine (a window moved or was resized), every
    /// action that reaches the platform is recorded, and the reads are counted.
    struct Canvas { tree: Rc<RefCell<Node>>, seen: Rc<RefCell<Vec<Action>>>, reads: Rc<Cell<usize>> }

    impl Platform for Canvas {
        fn tree(&self, _: &str) -> Result<Node, ErrorCode> { self.reads.set(self.reads.get() + 1); Ok(self.tree.borrow().clone()) }
        fn act(&self, _: &str, a: &Action) -> Result<Outcome, ErrorCode> {
            self.seen.borrow_mut().push(a.clone());
            let Action::Pointer(p) = a else { return Ok(Outcome::new("did it", false)) };
            Ok(Outcome::new(format!("{}; effect not read back", p.describe()), false).with_delivery("event"))
        }
    }

    struct Rig { e: Engine<Canvas>, tree: Rc<RefCell<Node>>, seen: Rc<RefCell<Vec<Action>>>, reads: Rc<Cell<usize>> }

    /// A window holding a banner (optionally) and a "Canvas" group with these bounds.
    fn app(banner: bool, canvas: Option<Bounds>) -> Node {
        let mut c = Node::new("", "AXGroup").with_title("Canvas");
        c.bounds = canvas;
        let mut kids = vec![Node::new("", "AXButton").with_title("Tool"), c];
        if banner { kids.insert(0, Node::new("", "AXGroup").with_title("Banner")); }
        let mut win = Node::new("", "AXWindow").with_title("Doc").with_children(kids);
        win.bounds = Some(Bounds::new(0, 0, 2000, 2000));
        let mut t = Node::new("", "AXApplication").with_title("Paint").with_children(vec![win]);
        t.assign_ids();
        t
    }

    fn rig(heal: bool, canvas: Option<Bounds>) -> Rig {
        let tree = Rc::new(RefCell::new(app(false, canvas)));
        let (seen, reads) = (Rc::new(RefCell::new(vec![])), Rc::new(Cell::new(0)));
        let e = Engine::new(Canvas { tree: tree.clone(), seen: seen.clone(), reads: reads.clone() }, Policy::deny(vec![])).with_self_heal(heal);
        Rig { e, tree, seen, reads }
    }

    fn canvas_id(t: &Node) -> String { t.find("AXGroup", Some("Canvas")).unwrap().id.clone() }
    fn anchor(id: &str, rx: f64, ry: f64, margin: i32) -> Spot { Spot::Anchor(crate::Anchor::new(ElementId(id.into()), rx, ry, margin).unwrap()) }
    fn click(at: Spot) -> Action { Action::Pointer(Pointer::Click { at, button: Button::Left, count: 1 }) }
    fn sent(r: &Rig) -> Vec<Pointer> { r.seen.borrow().iter().map(|a| match a { Action::Pointer(p) => p.clone(), o => panic!("{o:?}") }).collect() }
    fn pt(x: i32, y: i32) -> Spot { Spot::Point { x, y } }

    #[test]
    fn the_point_comes_from_the_bounds_at_the_moment_of_acting_not_from_the_last_read() {
        for heal in [false, true] {
            let mut r = rig(heal, Some(Bounds::new(100, 100, 400, 200)));
            let read = r.e.tree("Paint").unwrap(); // what the agent saw: a canvas at (100, 100)
            let id = canvas_id(&read);
            let o = r.e.act("Paint", &click(anchor(&id, 0.5, 0.5, 0))).unwrap();
            assert_eq!(sent(&r), vec![Pointer::Click { at: pt(300, 200), button: Button::Left, count: 1 }], "heal {heal}");
            assert!(o.summary.contains("[anchor") && o.summary.contains("-> (300, 200)"), "{}", o.summary);
            // the window moved and was resized after that read: the same anchor, a different point
            *r.tree.borrow_mut() = app(false, Some(Bounds::new(1000, 50, 1000, 500)));
            r.e.act("Paint", &click(anchor(&id, 0.5, 0.5, 0))).unwrap();
            assert_eq!(sent(&r)[1], Pointer::Click { at: pt(1500, 300), button: Button::Left, count: 1 }, "heal {heal}: measured against the canvas as it is now");
            let o = r.e.act("Paint", &click(anchor(&id, 0.72, 0.18, 10))).unwrap();
            assert!(o.summary.contains(&format!("{id} at 72%,18% margin 10 -> (")), "{}", o.summary);
        }
    }

    #[test]
    fn what_reaches_the_backend_is_a_point_and_never_an_anchor() {
        let mut r = rig(false, Some(Bounds::new(0, 0, 100, 100)));
        let id = canvas_id(&r.e.tree("Paint").unwrap());
        let drag = Action::Pointer(Pointer::Drag { from: anchor(&id, 0.0, 0.5, 0), to: anchor(&id, 1.0, 0.5, 0) });
        r.e.act("Paint", &drag).unwrap();
        r.e.act("Paint", &Action::Pointer(Pointer::Hover { at: anchor(&id, 0.2, 0.2, 0) })).unwrap();
        r.e.act("Paint", &Action::Pointer(Pointer::Scroll { at: anchor(&id, 0.5, 0.5, 0), dx: 0, dy: 3, unit: crate::ScrollUnit::Lines })).unwrap();
        let seen = sent(&r);
        assert_eq!(seen.len(), 3);
        assert!(seen.iter().all(|p| !p.has_anchor()), "{seen:?}");
        assert_eq!(seen[0], Pointer::Drag { from: pt(0, 50), to: pt(99, 50) }, "both ends of a drag are resolved");
    }

    #[test]
    fn self_heal_re_aims_the_anchor_to_the_element_that_moved_and_measures_that_one() {
        let mut r = rig(true, Some(Bounds::new(0, 0, 100, 100)));
        let id = canvas_id(&r.e.tree("Paint").unwrap()); // read through the engine: self-heal remembers what it was
        // a banner appears above: every id after it shifts by one, and the canvas also moved on screen
        *r.tree.borrow_mut() = app(true, Some(Bounds::new(500, 500, 100, 100)));
        let o = r.e.act("Paint", &click(anchor(&id, 1.0, 1.0, 0))).unwrap();
        assert_eq!(sent(&r), vec![Pointer::Click { at: pt(599, 599), button: Button::Left, count: 1 }]);
        assert_eq!(o.healed_from.as_deref(), Some(id.as_str()));
        assert_eq!(r.e.metrics.heals, 1);
        // an element that is gone is refused by self-heal and nothing is sent
        *r.tree.borrow_mut() = { let mut t = app(false, None); t.children[0].children.remove(1); t.assign_ids(); t };
        assert_eq!(r.e.act("Paint", &click(anchor(&id, 0.5, 0.5, 0))).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(sent(&r).len(), 1);
    }

    #[test]
    fn an_anchor_the_element_cannot_hold_is_refused_before_anything_is_sent_and_says_why() {
        let cases = [
            ("no bounds", None, 0.5, 0, ErrorCode::Unsupported, "no position on screen"),
            ("zero width", Some(Bounds::new(10, 10, 0, 50)), 0.5, 0, ErrorCode::InvalidInput, "no width or no height"),
            ("zero height", Some(Bounds::new(10, 10, 50, 0)), 0.5, 0, ErrorCode::InvalidInput, "no width or no height"),
            ("margin as large as the element", Some(Bounds::new(10, 10, 50, 50)), 0.5, 25, ErrorCode::InvalidInput, "margin"),
        ];
        for (name, bounds, rx, margin, code, why) in cases {
            let mut r = rig(false, bounds);
            let id = canvas_id(&r.e.tree("Paint").unwrap());
            assert_eq!(r.e.act("Paint", &click(anchor(&id, rx, rx, margin))).unwrap_err(), code, "{name}");
            assert!(r.e.peek_detail().is_some_and(|d| d.contains(why)), "{name}: {:?}", r.e.peek_detail());
            assert!(r.seen.borrow().is_empty(), "{name}: nothing was sent");
        }
        let mut r = rig(false, Some(Bounds::new(0, 0, 50, 50)));
        assert_eq!(r.e.act("Paint", &click(anchor("0.9.9", 0.5, 0.5, 0))).unwrap_err(), ErrorCode::NotFound, "no such element");
        assert!(r.seen.borrow().is_empty());
    }

    #[test]
    fn a_drag_is_refused_whole_when_either_end_cannot_be_resolved() {
        let mut r = rig(false, Some(Bounds::new(0, 0, 100, 100)));
        let read = r.e.tree("Paint").unwrap();
        let (id, button) = (canvas_id(&read), read.find("AXButton", Some("Tool")).unwrap().id.clone());
        // the end is an element with no bounds (the button), the start is fine
        let drag = Action::Pointer(Pointer::Drag { from: anchor(&id, 0.5, 0.5, 0), to: anchor(&button, 0.5, 0.5, 0) });
        assert_eq!(r.e.act("Paint", &drag).unwrap_err(), ErrorCode::Unsupported);
        let drag = Action::Pointer(Pointer::Drag { from: anchor(&button, 0.5, 0.5, 0), to: anchor(&id, 0.5, 0.5, 0) });
        assert_eq!(r.e.act("Paint", &drag).unwrap_err(), ErrorCode::Unsupported);
        assert!(r.seen.borrow().is_empty(), "not even half of it was sent");
    }

    #[test]
    fn an_element_only_in_the_full_read_is_found_there() {
        // the compact read leaves off-screen elements out; an anchor in one is looked for in the full read
        struct Split(Node, Node);
        impl Platform for Split {
            fn tree(&self, _: &str) -> Result<Node, ErrorCode> { Ok(self.1.clone()) }
            fn tree_view(&self, _: &str, menus: bool) -> Result<Node, ErrorCode> { Ok(if menus { self.1.clone() } else { self.0.clone() }) }
            fn act(&self, _: &str, a: &Action) -> Result<Outcome, ErrorCode> { let Action::Pointer(p) = a else { panic!() }; Ok(Outcome::new(p.describe(), false)) }
        }
        let full = app(false, Some(Bounds::new(40, 40, 20, 20)));
        let mut compact = full.clone();
        compact.children[0].children.truncate(1); // the canvas is not in the compact read
        let id = canvas_id(&full);
        let mut e = Engine::new(Split(compact, full), Policy::deny(vec![]));
        assert_eq!(e.act("Paint", &click(anchor(&id, 0.0, 0.0, 0))).unwrap().summary.split(" [").next().unwrap(), "pointer click (40, 40)");
    }

    #[test]
    fn the_checks_that_come_before_a_pointer_action_still_come_first() {
        // a blocked app is never read, and a stopped session is refused, with an anchor as with any other target
        let r = rig(false, Some(Bounds::new(0, 0, 50, 50)));
        let mut e = Engine::new(r.e.platform, Policy::deny(vec!["Paint".into()]));
        assert_eq!(e.act("Paint", &click(anchor("0.0.1", 0.5, 0.5, 0))).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!((r.reads.get(), r.seen.borrow().len()), (0, 0));
        let mut r = rig(false, Some(Bounds::new(0, 0, 50, 50)));
        r.e.stop();
        assert_eq!(r.e.act("Paint", &click(anchor("0.0.1", 0.5, 0.5, 0))).unwrap_err(), ErrorCode::Stopped);
        assert_eq!((r.reads.get(), r.seen.borrow().len()), (0, 0));
    }

    #[test]
    fn a_dry_run_reports_the_point_it_resolves_and_sends_nothing() {
        let mut r = rig(false, Some(Bounds::new(100, 50, 200, 100)));
        let id = canvas_id(&r.e.tree("Paint").unwrap());
        let p = r.e.plan("Paint", &click(anchor(&id, 0.72, 0.18, 0))).unwrap();
        assert_eq!(p.verdict, Verdict::Would);
        assert!(p.summary.contains("(243, 68)") && p.summary.contains(&format!("{id} at 72%,18%")), "{}", p.summary);
        assert!(p.render().contains("(243, 68)"));
        // a drag says both
        let p = r.e.plan("Paint", &Action::Pointer(Pointer::Drag { from: anchor(&id, 0.0, 0.0, 0), to: pt(5, 5) })).unwrap();
        assert!(p.summary.contains("(100, 50)"), "{}", p.summary);
        // after the window moves, the forecast follows it
        *r.tree.borrow_mut() = app(false, Some(Bounds::new(0, 0, 11, 11)));
        let p = r.e.plan("Paint", &click(anchor(&id, 1.0, 1.0, 0))).unwrap();
        assert!(p.summary.contains("(10, 10)"), "{}", p.summary);
        assert!(r.seen.borrow().is_empty(), "a dry run sends nothing");
        // what would be refused is refused, with the code the action would fail with
        for (bounds, code) in [(None, "unsupported"), (Some(Bounds::new(0, 0, 0, 9)), "invalid_input")] {
            *r.tree.borrow_mut() = app(false, bounds);
            let p = r.e.plan("Paint", &click(anchor(&id, 0.5, 0.5, 0))).unwrap();
            assert_eq!((p.verdict, p.code.as_deref()), (Verdict::Refused, Some(code)), "{}", p.summary);
        }
        let p = r.e.plan("Paint", &click(anchor("0.7.7", 0.5, 0.5, 0))).unwrap();
        assert_eq!(p.code.as_deref(), Some("not_found"));
    }

    #[test]
    fn a_dry_run_forecasts_for_the_element_self_heal_would_use() {
        let mut r = rig(true, Some(Bounds::new(0, 0, 100, 100)));
        let id = canvas_id(&r.e.tree("Paint").unwrap());
        *r.tree.borrow_mut() = app(true, Some(Bounds::new(300, 300, 100, 100)));
        let p = r.e.plan("Paint", &click(anchor(&id, 0.0, 0.0, 0))).unwrap();
        assert_eq!(p.verdict, Verdict::Would);
        assert!(p.summary.contains("(300, 300)"), "the moved canvas, not whatever is at the old id: {}", p.summary);
        assert!(p.notes.iter().any(|n| n.contains("self-heal")), "{:?}", p.notes);
        *r.tree.borrow_mut() = { let mut t = app(false, None); t.children[0].children.remove(1); t.assign_ids(); t };
        let p = r.e.plan("Paint", &click(anchor(&id, 0.0, 0.0, 0))).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (Verdict::Refused, Some("not_found")));
    }
}
// --- anchored pointer targets: tests (end)

// --- app fingerprints: tests (begin)
#[cfg(test)]
mod fingerprint_tests {
    use super::*;
    use crate::Verb;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// A scripted app: what it answers to an action, who is in front, whether it is Electron, and the focus
    /// events its watch would report.
    struct Quirky {
        answer: Rc<RefCell<Result<bool, ErrorCode>>>,
        front: Rc<RefCell<Option<String>>>,
        electron: bool,
        probes: Rc<Cell<usize>>,
        empty: bool,
        focus: Rc<RefCell<Vec<FocusEvent>>>,
        shipped: bool,
    }

    impl Platform for Quirky {
        fn shipped_app_hints(&self) -> bool { self.shipped }
        fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
            let mut t = Node::new("", "AXApplication").with_title(app);
            if !self.empty { t.children = vec![Node::new("", "AXWindow").with_title("secret title").with_value("secret value")]; }
            t.assign_ids();
            Ok(t)
        }
        fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { self.answer.borrow().map(|v| Outcome::new("did it", v)) }
        fn frontmost(&self) -> Option<String> { self.front.borrow().clone() }
        fn is_electron(&self, _: &str) -> bool { self.probes.set(self.probes.get() + 1); self.electron }
        fn focus_events(&self) -> Vec<FocusEvent> { std::mem::take(&mut *self.focus.borrow_mut()) }
    }

    struct Rig { e: Engine<Quirky>, answer: Rc<RefCell<Result<bool, ErrorCode>>>, front: Rc<RefCell<Option<String>>>, probes: Rc<Cell<usize>>, focus: Rc<RefCell<Vec<FocusEvent>>> }

    fn rig(electron: bool, empty: bool, policy: Policy) -> Rig {
        let (answer, front, probes, focus) = (Rc::new(RefCell::new(Ok(true))), Rc::new(RefCell::new(Some("Terminal".to_string()))), Rc::new(Cell::new(0)), Rc::new(RefCell::new(vec![])));
        let e = Engine::new(Quirky { answer: answer.clone(), front: front.clone(), electron, probes: probes.clone(), empty, focus: focus.clone(), shipped: true }, policy);
        Rig { e, answer, front, probes, focus }
    }

    fn note_of(e: &mut Engine<Quirky>, app: &str) -> Option<String> {
        match e.tree_read(app, false, None).unwrap() { TreeRead::Full { tree, .. } => tree.note, TreeRead::Delta { .. } => panic!("a delta") }
    }
    fn typed(text: &str) -> Action { Action::TypeText(text.into()) }
    fn el() -> ElementId { ElementId("0.0".into()) }

    #[test]
    fn typing_into_a_background_app_is_learned_by_how_it_went_and_told_on_the_next_read() {
        let cases: [(Result<bool, ErrorCode>, &str); 3] = [
            (Ok(true), "hint: background typing verified"),
            (Ok(false), "hint: background typing not read back"),
            (Err(ErrorCode::VerifyFailed), "hint: background typing failed read-back"),
        ];
        for (answer, want) in cases {
            let mut r = rig(false, false, Policy::deny(vec![]));
            assert_eq!(note_of(&mut r.e, "Notes"), None, "nothing known yet: no hint, no bytes");
            *r.answer.borrow_mut() = answer;
            let _ = r.e.act("Notes", &typed("hunter2 my password"));
            // the session was told nothing at its first read, so the new fact is shown on its next one
            assert_eq!(note_of(&mut r.e, "Notes").as_deref(), Some(want), "{answer:?}");
            assert_eq!(note_of(&mut r.e, "Notes"), None, "said once");
        }
    }

    #[test]
    fn typing_into_the_front_app_or_when_the_front_is_unknown_teaches_nothing_about_the_background() {
        for front in [Some("Notes".to_string()), Some("notes [pid 4]".to_string()), None] {
            let mut r = rig(false, false, Policy::deny(vec![]));
            *r.front.borrow_mut() = front.clone();
            r.e.act("Notes", &typed("x")).unwrap();
            assert_eq!(r.e.app_hint("Notes"), None, "front {front:?}");
        }
        let mut r = rig(false, false, Policy::deny(vec![]));
        r.e.act("Notes", &typed("x")).unwrap(); // Terminal is in front
        assert_eq!(r.e.app_hint("Notes").as_deref(), Some("background typing verified"));
    }

    #[test]
    fn a_cmd_chord_refused_for_lack_of_the_front_and_unsupported_answers_are_learned() {
        let mut r = rig(false, false, Policy::deny(vec![]));
        *r.answer.borrow_mut() = Err(ErrorCode::ForegroundRequired);
        assert!(r.e.act("Pages", &Action::Key("cmd+a".into())).is_err());
        assert_eq!(r.e.app_hint("Pages").as_deref(), Some("cmd shortcuts need it in front"));
        *r.answer.borrow_mut() = Err(ErrorCode::Unsupported);
        let _ = r.e.act("Pages", &Action::Perform(el(), Verb::ScrollToVisible));
        let _ = r.e.act("Pages", &Action::Perform(el(), Verb::Focus)); // not one of the learned verbs
        assert_eq!(r.e.app_hint("Pages").as_deref(), Some("cmd shortcuts need it in front; no scroll_to_visible on some controls"));
        let _ = r.e.act("Pages", &Action::Perform(el(), Verb::Decrement));
        let _ = r.e.act("Pages", &Action::SetValue(el(), "secret".into()));
        assert_eq!(r.e.app_hint("Pages").as_deref(), Some("cmd shortcuts need it in front; no scroll_to_visible/increment on some controls; set_value unsupported on some controls"));
        assert_eq!(r.e.app_hint("Keynote"), None, "another app was not touched");
    }

    #[test]
    fn an_empty_read_a_late_steal_and_an_electron_app_are_learned() {
        let mut r = rig(true, true, Policy::deny(vec![]));
        r.e.tree("Obsidian").unwrap();
        r.e.tree("Obsidian").unwrap();
        assert_eq!(r.probes.get(), 1, "the platform is asked whether it is Electron once per app");
        assert_eq!(r.e.app_hint("Obsidian").as_deref(), Some("Electron app; a read came back empty"));
        // a late steal by the app the action was aimed at
        r.e.act("Notes", &typed("x")).unwrap();
        r.focus.borrow_mut().push(FocusEvent::Stolen { seq: 1, app: "Notes".into(), from: "Terminal".into(), to: "Notes [pid 7]".into(), after_ms: 385 });
        r.e.metrics_now();
        assert!(r.e.app_hint("Notes").unwrap().contains("may take the front"), "{:?}", r.e.app_hint("Notes"));
        // not one that was caught while the action ran, and not another app coming forward
        let mut r = rig(false, false, Policy::deny(vec![]));
        r.e.act("Notes", &typed("x")).unwrap();
        r.focus.borrow_mut().push(FocusEvent::Stolen { seq: 1, app: "Notes".into(), from: "Terminal".into(), to: "Notes".into(), after_ms: 0 });
        r.focus.borrow_mut().push(FocusEvent::Stolen { seq: 2, app: "Notes".into(), from: "Terminal".into(), to: "Calendar".into(), after_ms: 900 });
        r.e.metrics_now();
        assert!(!r.e.app_hint("Notes").unwrap().contains("front seconds"), "{:?}", r.e.app_hint("Notes"));
        assert_eq!(r.e.app_hint("Calendar"), None);
    }

    #[test]
    fn shipped_defaults_show_on_the_first_read_with_nothing_learned() {
        let mut r = rig(false, false, Policy::deny(vec![]));
        let n = note_of(&mut r.e, "TextEdit").unwrap();
        assert_eq!(n, "hint: cmd shortcuts need it in front; no scroll_to_visible/increment on some controls");
        assert_eq!(note_of(&mut r.e, "TextEdit"), None);
        let n = note_of(&mut r.e, "Code").unwrap();
        assert!(n.starts_with("hint: Electron app; cmd shortcuts need it in front; may take the front seconds"), "{n}");
    }

    #[test]
    fn without_measured_defaults_only_what_happened_is_told() {
        let mut r = rig(false, false, Policy::deny(vec![]));
        r.e.platform.shipped = false;
        assert_eq!(note_of(&mut r.e, "TextEdit"), None, "a table measured elsewhere is not applied here");
        r.e.act("TextEdit", &typed("x")).unwrap();
        assert_eq!(note_of(&mut r.e, "TextEdit").as_deref(), Some("hint: background typing verified"));
    }

    #[test]
    fn each_session_is_told_for_itself_and_what_is_learned_carries_no_content() {
        let mut r = rig(false, false, Policy::deny(vec![]));
        r.e.set_actor("a");
        r.e.act("Notes", &typed("the launch code is 7-7-7-7")).unwrap();
        *r.answer.borrow_mut() = Err(ErrorCode::VerifyFailed);
        let _ = r.e.act("Notes", &Action::SetValue(el(), "my secret value".into()));
        let _ = r.e.act("Notes", &typed("more secret words"));
        // another session reads the app for the first time: it is told what is known, which is only flags
        r.e.set_actor("b");
        let n = note_of(&mut r.e, "Notes").unwrap();
        assert_eq!(n, "hint: background typing failed read-back");
        for secret in ["launch", "7-7", "secret", "words", "Terminal"] { assert!(!n.contains(secret), "{n}"); }
        assert_eq!(note_of(&mut r.e, "Notes"), None, "b was told once");
        r.e.set_actor("a");
        assert!(note_of(&mut r.e, "Notes").is_some(), "a was not told yet: sessions are told separately");
        // a session that closes forgets what it was told, and starts over
        r.e.forget_actor("b");
        r.e.set_actor("b");
        assert!(note_of(&mut r.e, "Notes").is_some());
    }

    #[test]
    fn a_delta_never_carries_the_hint_and_a_dialog_note_is_kept() {
        let mut r = rig(false, false, Policy::deny(vec![]));
        let TreeRead::Full { version, .. } = r.e.tree_read("TextEdit", false, None).unwrap() else { panic!() };
        match r.e.tree_read("TextEdit", false, Some(Base::Version(version.unwrap()))).unwrap() {
            TreeRead::Full { tree, .. } => assert_eq!(tree.note, None, "told once already"),
            TreeRead::Delta { .. } => {}
        }
        // an app with something to say and a root that already has a note: both are kept
        struct Sheet;
        impl Platform for Sheet {
            fn tree(&self, _: &str) -> Result<Node, ErrorCode> { let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXSheet")]); t.note = Some("dialog open".into()); Ok(t) }
            fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }
            fn shipped_app_hints(&self) -> bool { true }
        }
        let mut e = Engine::new(Sheet, Policy::deny(vec![]));
        let TreeRead::Full { tree, .. } = e.tree_read("TextEdit", false, None).unwrap() else { panic!() };
        assert_eq!(tree.note.as_deref(), Some("dialog open; hint: cmd shortcuts need it in front; no scroll_to_visible/increment on some controls"));
    }

    #[test]
    fn a_blocked_app_is_not_read_for_a_hint_and_teaches_nothing() {
        let mut r = rig(true, true, Policy::deny(vec!["TextEdit".into()]));
        assert_eq!(r.e.tree_read("TextEdit", false, None).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(r.e.act("TextEdit", &typed("x")).unwrap_err(), ErrorCode::PolicyBlocked);
        assert_eq!(r.probes.get(), 0, "never even probed");
        assert_eq!(r.e.app_hint("TextEdit").as_deref(), Some("cmd shortcuts need it in front; no scroll_to_visible/increment on some controls"), "only the shipped defaults");
        // an action that did not run (the person stopped the session) is not a lesson
        let mut r = rig(false, false, Policy::deny(vec![]));
        r.e.stop();
        assert!(r.e.act("Notes", &typed("x")).is_err());
        assert_eq!(r.e.app_hint("Notes"), None);
    }
}
// --- app fingerprints: tests (end)

#[cfg(test)]
mod platform_call_tests {
    use super::*;
    use crate::FakePlatform;

    #[test]
    fn boundary_fallback_counts_reads_when_backend_reports_none() {
        struct Bare(FakePlatform);
        impl Platform for Bare {
            fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.0.tree(app) }
            fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { self.0.act(app, action) }
        }
        let mut e = Engine::new(Bare(FakePlatform::new("TextEdit")), Policy::deny(vec![]));
        assert_eq!(e.metrics_now().platform_calls, 0);
        let TreeRead::Full { version: Some(v), .. } = e.tree_read("TextEdit", false, None).unwrap() else { panic!() };
        assert_eq!(e.metrics_now().platform_calls, 1);
        let _ = e.tree_read("TextEdit", false, Some(Base::Version(v))).unwrap();
        assert_eq!(e.metrics_now().platform_calls, 2);
    }
}

/// Where a path really is: its links followed (canonical) when it is there, and when it is not, the nearest folder above it that is
/// there, followed, with the rest of the path as written. A missing leaf reads exactly as an existing one would (`/tmp/x` is
/// `/private/tmp/x` on macOS either way). A path that cannot be made absolute stays as written.
fn real_place(path: &str) -> String {
    let p = std::path::Path::new(path);
    if let Ok(c) = std::fs::canonicalize(p) { let c = c.to_string_lossy().into_owned(); if c.starts_with('/') { return c; } }
    let mut rest: Vec<std::ffi::OsString> = vec![];
    let mut at = p;
    while let Some(parent) = at.parent() {
        if let Some(name) = at.file_name() { rest.push(name.to_owned()); } else { break; }
        if let Ok(mut c) = std::fs::canonicalize(parent) {
            for n in rest.iter().rev() { c.push(n); }
            let c = c.to_string_lossy().into_owned();
            return if c.starts_with('/') { c } else { path.to_string() };
        }
        at = parent;
    }
    path.to_string()
}
