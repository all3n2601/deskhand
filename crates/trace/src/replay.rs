//! Replay as a product (R7.2): re-run a recorded trace through an [`Api`] (the engine, or a client of a
//! daemon), with every gate the engine has.
//!
//! The rules this module exists to keep:
//!
//! * **Replay never goes around a gate.** It is written against [`Api`], not against a platform: every
//!   read is `Api::tree`, every action is `Api::act` (or `act_settled`), every dry run is `Api::plan`.
//!   Policy, the risky-action gate, budgets, the taint guard, the user stop and secret bindings are all
//!   decided there, under the policy of the engine that replays, never the one that recorded.
//! * **Gates fail closed.** A refusal (`policy_blocked`, `risky_blocked`, `tainted`, `rate_limited`,
//!   `stopped`, `user_active`, `foreground_required`) ends the run. It is never read as "the app changed".
//! * **A recorded id is never trusted by itself.** Before an action that names an element, the app is read
//!   again and the element is found by what it was (role, title, and the roles and titles above it), taken
//!   from the last recorded read. Exactly one match is a target. None, or more than one, is a divergence:
//!   the run stops and says why rather than guessing.
//! * **A report never holds typed text or element values**, only labels, counts and codes, so it can be
//!   kept, shared and shown next to the trace.
use crate::{Op, Res, Trace, TraceAction};
use deskhand_core::{
    quote_title, Action, Api, ElementId, ErrorCode, Node, Outcome, PlanVerdict, SettleConfig,
    DEFAULT_QUIET_MS,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const REPORT_FORMAT: &str = "deskhand-replay-report";
pub const REPORT_VERSION: u32 = 1;

/// The most `--speed` can speed settle waits up: past it a settle wait rounds to nothing and is off.
pub const MAX_SPEED: f64 = 1000.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplayOptions {
    /// Plan every action (`Api::plan`) and execute nothing. Reads are still made: finding a target needs one.
    pub dry_run: bool,
    /// After each step, compare the read-back (and a re-read tree) with the recorded one.
    pub verify: bool,
    /// Stop at the first divergence (default). Off: carry on past divergences, still never past a refusal or an error.
    pub stop_on_diverge: bool,
    /// Settle waits (after each action, for the app to go quiet) last 1/`speed` as long. `> 0`.
    pub speed: f64,
}

impl Default for ReplayOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            verify: false,
            stop_on_diverge: true,
            speed: 1.0,
        }
    }
}

impl ReplayOptions {
    pub fn validate(&self) -> Result<(), String> {
        if !(self.speed.is_finite() && self.speed > 0.0 && self.speed <= MAX_SPEED) {
            return Err(format!("speed must be above 0 and at most {MAX_SPEED}"));
        }
        Ok(())
    }

    /// The settle wait after each action: the usual quiet period, shortened by `speed` (off when it rounds to 0).
    pub fn settle(&self) -> SettleConfig {
        let quiet = (DEFAULT_QUIET_MS as f64 / self.speed).round() as u64;
        if quiet == 0 {
            SettleConfig::off()
        } else {
            SettleConfig::quiet(quiet)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    /// Done (or read), and nothing differed.
    Ok,
    /// A dry run: the engine says it would do this.
    Planned,
    /// Not repeated: the recording says it failed, and a step that changed nothing is not worth a second try.
    Skipped,
    /// The app is not what the recording saw (target gone, ambiguous, read-back differs ...).
    Diverged,
    /// A gate said no. Nothing was done.
    Refused,
    /// Something else went wrong (backend, daemon, a trace this build cannot read).
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Ok,
    Diverged,
    Refused,
    Error,
}

impl Verdict {
    /// 0 ok, 1 diverged, 2 refused, 3 error.
    pub fn exit_code(self) -> u8 {
        match self {
            Verdict::Ok => 0,
            Verdict::Diverged => 1,
            Verdict::Refused => 2,
            Verdict::Error => 3,
        }
    }
}

/// An element found again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolved {
    pub from: String,
    pub to: String,
    pub role: String,
    pub title: String,
    /// How it was told apart: `unique` (the only element with that role, title and ancestors, then and now).
    pub how: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Divergence {
    /// `target_missing`, `label_changed`, `role_changed`, `target_moved`, `target_ambiguous`, `no_recorded_read`,
    /// `id_not_in_recorded_read`, `unreplayable`, `readback_differs`, `tree_changed`, `act_failed`.
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepReport {
    pub i: u64,
    /// `tree` or `act`.
    pub op: String,
    pub app: String,
    /// What was done, without any text: `click`, `append_text`, `key` ...
    pub action: String,
    pub status: StepStatus,
    /// The error code behind a refusal or an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Why, in a sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolved: Vec<Resolved>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divergence: Option<Divergence>,
    /// The engine's own summary of what a dry run would do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Whether the engine's read-back confirmed the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceInfo {
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<String>,
    pub steps: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModeInfo {
    pub dry_run: bool,
    pub verify: bool,
    pub stop_on_diverge: bool,
    pub speed: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayReport {
    pub format: String,
    pub version: u32,
    pub trace: TraceInfo,
    pub mode: ModeInfo,
    pub verdict: Verdict,
    pub exit_code: u8,
    /// A reason the replay could not start (a redacted trace, a bad option).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The step the run stopped at, if it did not get to the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_at: Option<u64>,
    pub steps: Vec<StepReport>,
}

impl ReplayReport {
    pub fn count(&self, s: StepStatus) -> usize {
        self.steps.iter().filter(|r| r.status == s).count()
    }

    /// Steps of the trace that were never reached.
    pub fn not_run(&self) -> usize {
        self.trace.steps.saturating_sub(self.steps.len())
    }

    /// The report as the viewer and SDKs read it.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let r: Self =
            serde_json::from_str(text).map_err(|e| format!("not a replay report: {e}"))?;
        if r.format != REPORT_FORMAT {
            return Err(format!(
                "not a {REPORT_FORMAT} file (format is {:?})",
                r.format
            ));
        }
        if r.version != REPORT_VERSION {
            return Err(format!("unsupported replay report version {}", r.version));
        }
        Ok(r)
    }
}

impl ReplayReport {
    /// The human summary: one line per step, then the verdict. Everything in it came from the report, so it
    /// holds no typed text either.
    pub fn render(&self) -> String {
        let mut modes = vec![];
        if self.mode.dry_run {
            modes.push("dry run");
        }
        if self.mode.verify {
            modes.push("verify");
        }
        if !self.mode.stop_on_diverge {
            modes.push("past divergences");
        }
        let modes = if modes.is_empty() {
            String::new()
        } else {
            format!(" ({})", modes.join(", "))
        };
        let mut out = format!(
            "replay of a {} trace, {} steps{modes}\n",
            self.trace.backend, self.trace.steps
        );
        if let Some(e) = &self.error {
            out.push_str(&format!("error: {e}\n"));
        }
        for s in &self.steps {
            let tag = match s.status {
                StepStatus::Ok => "ok",
                StepStatus::Planned => "planned",
                StepStatus::Skipped => "skipped",
                StepStatus::Diverged => "DIVERGED",
                StepStatus::Refused => "REFUSED",
                StepStatus::Error => "ERROR",
            };
            out.push_str(&format!(
                "  #{:<3} {:<9} {:<14} {tag}",
                s.i,
                s.action,
                deskhand_core::shown(&s.app)
            ));
            for r in &s.resolved {
                if r.from != r.to {
                    out.push_str(&format!(
                        "  found again: {} -> {}",
                        deskhand_core::token(&r.from),
                        deskhand_core::token(&r.to)
                    ));
                }
            }
            if let Some(d) = &s.divergence {
                out.push_str(&format!("  {}: {}", d.kind, d.detail));
            } else if let Some(why) = &s.reason {
                out.push_str(&format!("  {why}"));
            } else if let Some(plan) = &s.plan {
                out.push_str(&format!("  {plan}"));
            }
            out.push('\n');
        }
        let verdict = match self.verdict {
            Verdict::Ok => "ok",
            Verdict::Diverged => "diverged",
            Verdict::Refused => "refused",
            Verdict::Error => "error",
        };
        out.push_str(&format!("result: {verdict}"));
        if let Some(at) = self.stopped_at {
            out.push_str(&format!(
                ", stopped at step {at}; {} step(s) not run",
                self.not_run()
            ));
        }
        out.push_str(&format!(" (exit {})\n", self.exit_code));
        out
    }
}

/// Which status an error code means. Gates say no (`Refused`); an app that is not as recorded is a
/// divergence; anything else (backend, daemon, a build that cannot do it) is an error. Unknown or new codes
/// are errors, never "fine".
pub fn classify(code: ErrorCode) -> StepStatus {
    match code {
        ErrorCode::PolicyBlocked
        | ErrorCode::RiskyBlocked
        | ErrorCode::Tainted
        | ErrorCode::RateLimited
        | ErrorCode::Stopped
        | ErrorCode::UserActive
        | ErrorCode::ForegroundRequired => StepStatus::Refused,
        ErrorCode::NotFound | ErrorCode::VerifyFailed | ErrorCode::Conflict => StepStatus::Diverged,
        ErrorCode::PermissionDenied
        | ErrorCode::Unsupported
        | ErrorCode::InvalidInput
        | ErrorCode::Unavailable
        | ErrorCode::Locked
        | ErrorCode::NoLease
        | ErrorCode::NoSession
        | ErrorCode::Timeout => StepStatus::Error,
    }
}

fn why(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::PolicyBlocked => "refused by policy",
        ErrorCode::RiskyBlocked => "refused by the risky-action gate",
        ErrorCode::Tainted => "refused by the taint guard: this session read another app's content",
        ErrorCode::RateLimited => "refused by a budget",
        ErrorCode::Stopped => "stopped: the person pressed Escape twice (`deskhand resume` lifts it)",
        ErrorCode::UserActive => "held back: the person is using the keyboard or mouse",
        ErrorCode::ForegroundRequired => "refused: this step needs the app in front, and background-only mode does not allow that",
        ErrorCode::NotFound => "not found in the app now",
        ErrorCode::VerifyFailed => "the read-back did not match what was meant",
        ErrorCode::Conflict => "the app's state does not allow this now",
        _ => "could not be done",
    }
}

fn kind_of(a: &TraceAction) -> String {
    serde_json::to_value(a)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str().map(String::from)))
        .unwrap_or_else(|| "action".into())
}

fn blank(i: u64, op: &str, app: &str, action: &str) -> StepReport {
    StepReport {
        i,
        op: op.into(),
        app: app.into(),
        action: action.into(),
        status: StepStatus::Ok,
        code: None,
        reason: None,
        resolved: vec![],
        divergence: None,
        plan: None,
        verified: None,
    }
}

fn diverge(sr: &mut StepReport, kind: &str, detail: String) {
    sr.status = StepStatus::Diverged;
    sr.reason = Some(detail.clone());
    sr.divergence = Some(Divergence {
        kind: kind.into(),
        detail,
    });
}

/// Record a failed call on the report, with the engine's own detail (which word the risky gate matched, which
/// secret has no binding ...) when it has one.
fn failed<A: Api>(api: &mut A, sr: &mut StepReport, code: ErrorCode, what: &str) {
    let detail = api.error_detail();
    let reason = match detail {
        Some(d) => format!("{}: {d}", why(code)),
        None => why(code).to_string(),
    };
    sr.status = classify(code);
    sr.code = Some(code.as_str().into());
    if sr.status == StepStatus::Diverged {
        sr.divergence = Some(Divergence {
            kind: what.into(),
            detail: format!("{code}: {reason}"),
        });
    }
    sr.reason = Some(reason);
}

// ---- finding an element again ----

type Above = Vec<(String, String)>;

/// Every node with this role and title (and, when given, exactly these ancestors), in tree order.
fn look_alikes<'a>(
    tree: &'a Node,
    role: &str,
    title: &str,
    above: Option<&Above>,
) -> Vec<&'a Node> {
    fn go<'a>(
        n: &'a Node,
        role: &str,
        title: &str,
        want: Option<&Above>,
        path: &mut Above,
        out: &mut Vec<&'a Node>,
    ) {
        if n.role == role && n.title == title && want.is_none_or(|w| w == path) {
            out.push(n);
        }
        path.push((n.role.clone(), n.title.clone()));
        for c in &n.children {
            go(c, role, title, want, path, out);
        }
        path.pop();
    }
    let mut out = vec![];
    go(tree, role, title, above, &mut vec![], &mut out);
    out
}

/// The node with this id and the (role, title) of each ancestor, root first.
fn at_id<'a>(tree: &'a Node, id: &str) -> Option<(&'a Node, Above)> {
    fn go<'a>(n: &'a Node, id: &str, path: &mut Above) -> Option<(&'a Node, Above)> {
        if n.id == id {
            return Some((n, path.clone()));
        }
        path.push((n.role.clone(), n.title.clone()));
        let found = n.children.iter().find_map(|c| go(c, id, path));
        path.pop();
        found
    }
    go(tree, id, &mut vec![])
}

/// Find `id` of the recorded read again in the fresh read: the one element with its role, title and
/// ancestors. Anything but exactly one, then and now, is a divergence that says what changed.
fn resolve(recorded: &Node, fresh: &Node, id: &str) -> Result<Resolved, Divergence> {
    let d = |kind: &str, detail: String| Divergence {
        kind: kind.into(),
        detail,
    };
    let Some((meant, above)) = at_id(recorded, id) else {
        return Err(d("id_not_in_recorded_read", format!("element {} is not in the last recorded read of the app, so what it meant is not known", deskhand_core::token(id))));
    };
    let (role, title) = (meant.role.clone(), meant.title.clone());
    let label = format!("{} {}", deskhand_core::token(&role), quote_title(&title));
    if look_alikes(recorded, &role, &title, Some(&above)).len() > 1 {
        return Err(d("target_ambiguous", format!("{label} was one of several look-alikes when it was recorded, so which one was meant cannot be told")));
    }
    let found = look_alikes(fresh, &role, &title, Some(&above));
    match found.as_slice() {
        [one] => Ok(Resolved {
            from: id.into(),
            to: one.id.clone(),
            role,
            title,
            how: "unique".into(),
        }),
        [] => {
            if !look_alikes(fresh, &role, &title, None).is_empty() {
                return Err(d("target_moved", format!("{label} is in the app, but not under the same windows and groups as when it was recorded")));
            }
            // only to explain: what sits at the same place now in the same neighbourhood. It is never the target.
            if let Some((now, now_above)) = at_id(fresh, id) {
                if now_above == above && now.role == role {
                    return Err(d(
                        "label_changed",
                        format!(
                            "{} was labelled {} when it was recorded; it is {} now",
                            deskhand_core::token(&role),
                            quote_title(&title),
                            quote_title(&now.title)
                        ),
                    ));
                }
                if now_above == above && now.title == title {
                    return Err(d(
                        "role_changed",
                        format!(
                            "{} was a {} when it was recorded; it is a {} now",
                            quote_title(&title),
                            deskhand_core::token(&role),
                            deskhand_core::token(&now.role)
                        ),
                    ));
                }
            }
            Err(d(
                "target_missing",
                format!("{label} is not in the app now"),
            ))
        }
        many => Err(d(
            "target_ambiguous",
            format!(
                "{} elements look like {label} now, and which one was meant cannot be told",
                many.len()
            ),
        )),
    }
}

fn element_ids(a: &Action) -> Vec<String> {
    let mut ids: Vec<String> = match a {
        Action::Click(ElementId(i))
        | Action::AppendText(ElementId(i), _)
        | Action::SetValue(ElementId(i), _)
        | Action::Perform(ElementId(i), _) => vec![i.clone()],
        Action::Pointer(p) => p
            .spots()
            .into_iter()
            .filter_map(|s| s.element_id().map(String::from))
            .collect(),
        _ => vec![],
    };
    ids.dedup();
    let mut seen = std::collections::HashSet::new();
    ids.retain(|i| seen.insert(i.clone()));
    ids
}

fn retarget(a: &Action, map: &HashMap<String, String>) -> Action {
    let to = |i: &ElementId| ElementId(map.get(&i.0).cloned().unwrap_or_else(|| i.0.clone()));
    match a {
        Action::Click(i) => Action::Click(to(i)),
        Action::AppendText(i, t) => Action::AppendText(to(i), t.clone()),
        Action::SetValue(i, t) => Action::SetValue(to(i), t.clone()),
        Action::Perform(i, v) => Action::Perform(to(i), v.clone()),
        Action::Pointer(p) => Action::Pointer(
            p.map_elements(|id| map.get(id).cloned().unwrap_or_else(|| id.to_string())),
        ),
        other => other.clone(),
    }
}

// ---- comparing with the recording (--verify) ----

fn skeleton(n: &Node, out: &mut Vec<(String, String)>) {
    out.push((n.role.clone(), n.title.clone()));
    for c in &n.children {
        skeleton(c, out);
    }
}

/// Roles and titles in order: the shape of the app, not what is typed in it.
fn tree_difference(recorded: &Node, fresh: &Node) -> Option<String> {
    let (mut a, mut b) = (vec![], vec![]);
    skeleton(recorded, &mut a);
    skeleton(fresh, &mut b);
    if a == b {
        return None;
    }
    let at = a
        .iter()
        .zip(&b)
        .position(|(x, y)| x != y)
        .unwrap_or(a.len().min(b.len()));
    let show = |v: &[(String, String)]| {
        v.get(at).map_or("nothing".to_string(), |(r, t)| {
            format!("{} {}", deskhand_core::token(r), quote_title(t))
        })
    };
    Some(format!("{} elements were recorded and {} are there now; the first difference is at element {at}: recorded {}, now {}", a.len(), b.len(), show(&a), show(&b)))
}

/// What the action's read-back said then and now. Lengths only: the report never holds the text.
fn readback_difference(recorded: &serde_json::Value, got: &Outcome) -> Option<String> {
    let rec: Outcome = serde_json::from_value(recorded.clone()).ok()?;
    if rec.verified && !got.verified {
        return Some("the recording's read-back confirmed the change; this time it did not".into());
    }
    if rec.after != got.after {
        let n = |v: &Option<String>| {
            v.as_ref().map_or("no value".to_string(), |s| {
                format!("{} chars", s.chars().count())
            })
        };
        return Some(format!(
            "the value read back differs (recorded {}, now {})",
            n(&rec.after),
            n(&got.after)
        ));
    }
    None
}

/// Re-run `trace` through `api`. See the module docs for the rules.
pub fn replay_trace<A: Api>(trace: &Trace, api: &mut A, opts: &ReplayOptions) -> ReplayReport {
    let mut report = ReplayReport {
        format: REPORT_FORMAT.into(),
        version: REPORT_VERSION,
        trace: TraceInfo {
            backend: trace.header.backend.clone(),
            scenario: trace.header.scenario.clone(),
            steps: trace.steps.len(),
        },
        mode: ModeInfo {
            dry_run: opts.dry_run,
            verify: opts.verify,
            stop_on_diverge: opts.stop_on_diverge,
            speed: opts.speed,
        },
        verdict: Verdict::Ok,
        exit_code: 0,
        error: None,
        stopped_at: None,
        steps: vec![],
    };
    let refuse_to_start = |mut r: ReplayReport, why: String| {
        r.verdict = Verdict::Error;
        r.exit_code = Verdict::Error.exit_code();
        r.error = Some(why);
        r
    };
    if let Err(e) = opts.validate() {
        return refuse_to_start(report, e);
    }
    if crate::trace_looks_redacted(trace) {
        return refuse_to_start(report, "this trace is redacted (typed text and values were removed), so it cannot be replayed: replay the original".into());
    }
    let cfg = opts.settle();
    let mut last_read: HashMap<String, usize> = HashMap::new(); // app -> the recorded tree step the agent last saw
    for (idx, step) in trace.steps.iter().enumerate() {
        let (op, app, action) = match &step.op {
            Op::Tree { app } => ("tree", app.as_str(), "read".to_string()),
            Op::Act { app, action } => ("act", app.as_str(), kind_of(action)),
        };
        let mut sr = blank(step.i, op, app, &action);
        match (&step.result, &step.op) {
            (Res::Err(code), _) => {
                sr.status = StepStatus::Skipped;
                sr.reason = Some(format!(
                    "recorded as an error ({code}); a step that changed nothing is not repeated"
                ));
            }
            (Res::Ok(rec), Op::Tree { app }) => match api.tree(app) {
                Ok(fresh) => {
                    if opts.verify {
                        if let Some(diff) = serde_json::from_value::<Node>(rec.clone())
                            .ok()
                            .and_then(|r| tree_difference(&r, &fresh))
                        {
                            diverge(&mut sr, "tree_changed", diff);
                        }
                    }
                }
                Err(code) => failed(api, &mut sr, code, "read_failed"),
            },
            (Res::Ok(rec), Op::Act { app, action }) => run_act(
                trace, &last_read, api, opts, &cfg, app, action, rec, &mut sr,
            ),
        }
        if matches!((&step.op, &step.result), (Op::Tree { .. }, Res::Ok(_))) {
            last_read.insert(app.to_string(), idx); // what the agent saw, whether or not it still matches
        }
        let stop = match sr.status {
            StepStatus::Refused | StepStatus::Error => true,
            StepStatus::Diverged => opts.stop_on_diverge,
            _ => false,
        };
        report.steps.push(sr);
        if stop {
            if idx + 1 < trace.steps.len() {
                report.stopped_at = Some(step.i);
            }
            break;
        }
    }
    report.verdict = if report.count(StepStatus::Error) > 0 {
        Verdict::Error
    } else if report.count(StepStatus::Refused) > 0 {
        Verdict::Refused
    } else if report.count(StepStatus::Diverged) > 0 {
        Verdict::Diverged
    } else {
        Verdict::Ok
    };
    report.exit_code = report.verdict.exit_code();
    report
}

#[allow(clippy::too_many_arguments)]
fn run_act<A: Api>(
    trace: &Trace,
    last_read: &HashMap<String, usize>,
    api: &mut A,
    opts: &ReplayOptions,
    cfg: &SettleConfig,
    app: &str,
    recorded: &TraceAction,
    recorded_result: &serde_json::Value,
    sr: &mut StepReport,
) {
    let Ok(mut action) = Action::try_from(recorded) else {
        sr.status = StepStatus::Error;
        sr.code = Some(ErrorCode::Unsupported.as_str().into());
        sr.reason = Some("this build does not know this action (or its arguments are out of range): the trace may come from a newer version".into());
        return;
    };
    if matches!(action, Action::Window { .. }) {
        diverge(sr, "unreplayable", "a window is named by a position, and the trace keeps no title to tell it apart by, so it cannot be found again; do it by hand".into());
        return;
    }
    let ids = element_ids(&action);
    if !ids.is_empty() {
        let Some(&at) = last_read.get(app) else {
            diverge(sr, "no_recorded_read", "the trace has no earlier read of this app, so what the element ids meant is not known".into());
            return;
        };
        let Res::Ok(rec_tree) = &trace.steps[at].result else {
            return;
        };
        let Ok(rec_tree) = serde_json::from_value::<Node>(rec_tree.clone()) else {
            sr.status = StepStatus::Error;
            sr.reason =
                Some("the recorded read of the app is not a tree this build can read".into());
            return;
        };
        let fresh = match api.tree(app) {
            Ok(t) => t,
            Err(code) => return failed(api, sr, code, "read_failed"),
        };
        let mut map = HashMap::new();
        for id in &ids {
            match resolve(&rec_tree, &fresh, id) {
                Ok(r) => {
                    map.insert(r.from.clone(), r.to.clone());
                    sr.resolved.push(r);
                }
                Err(d) => {
                    sr.resolved.clear();
                    return diverge(sr, &d.kind, d.detail);
                }
            }
        }
        action = retarget(&action, &map);
    }
    if opts.dry_run {
        match api.plan(app, &action) {
            Ok(p) if p.verdict == PlanVerdict::Refused => {
                let code = p
                    .code
                    .as_deref()
                    .and_then(ErrorCode::from_code)
                    .unwrap_or(ErrorCode::Unsupported);
                sr.status = classify(code);
                sr.code = Some(code.as_str().into());
                sr.reason = Some(p.summary.clone());
                if sr.status == StepStatus::Diverged {
                    sr.divergence = Some(Divergence {
                        kind: "act_failed".into(),
                        detail: p.summary,
                    });
                }
            }
            Ok(p) => {
                sr.status = StepStatus::Planned;
                if p.verdict == PlanVerdict::Doubtful {
                    sr.reason = Some("the engine doubts this will work".into());
                }
                sr.plan = Some(p.summary);
            }
            Err(code) => failed(api, sr, code, "act_failed"),
        }
        return;
    }
    let done = if cfg.is_off() {
        api.act(app, &action)
    } else {
        api.act_settled(app, &action, cfg).map(|(o, _)| o)
    };
    match done {
        Ok(o) => {
            sr.verified = Some(o.verified);
            if opts.verify {
                if let Some(diff) = readback_difference(recorded_result, &o) {
                    diverge(sr, "readback_differs", diff);
                }
            }
        }
        Err(code) => failed(api, sr, code, "act_failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Header, Recorder};
    use deskhand_core::{
        Budgets, Engine, FakePlatform, ManualClock, Platform, Pointer, Policy, RiskyMode, Secrets,
    };
    use std::cell::Cell;
    use std::rc::Rc;

    const APP: &str = "Notes";

    fn button(title: &str) -> Node {
        Node::new("", "AXButton").with_title(title)
    }
    fn field(title: &str) -> Node {
        Node::new("", "AXTextField")
            .with_title(title)
            .with_value("")
    }
    fn app_tree(kids: Vec<Node>) -> Node {
        let mut t = Node::new("", "AXApplication")
            .with_title(APP)
            .with_children(vec![Node::new("", "AXWindow")
                .with_title("Compose")
                .with_children(kids)]);
        t.assign_ids();
        t
    }
    /// A form: Name, Email, Save, Send.
    fn form() -> Node {
        app_tree(vec![
            field("Name"),
            field("Email"),
            button("Save"),
            button("Send"),
        ])
    }
    fn platform(tree: Node) -> FakePlatform {
        FakePlatform::with_tree(APP, tree)
    }
    fn engine(tree: Node) -> Engine<FakePlatform> {
        Engine::new(platform(tree), Policy::deny(vec![]))
    }
    fn id_of(tree: &Node, role: &str, title: &str) -> String {
        tree.find(role, Some(title)).unwrap().id.clone()
    }

    /// Record an agent filling the form under a permissive engine: read, type a name, press Save.
    fn record(tree: Node) -> Trace {
        let mut r = Recorder::new(engine(tree.clone()));
        let t = r.tree(APP).unwrap();
        r.act(
            APP,
            &Action::AppendText(ElementId(id_of(&t, "AXTextField", "Name")), "Ada".into()),
        )
        .unwrap();
        r.act(
            APP,
            &Action::Click(ElementId(id_of(&t, "AXButton", "Save"))),
        )
        .unwrap();
        r.into_trace(Header::new("fake", None, 0))
    }

    /// A trace written by hand: each action "succeeded" with a plain outcome (what an agent would have seen).
    fn hand(acts: Vec<TraceAction>) -> Trace {
        let ok = Res::Ok(serde_json::to_value(Outcome::new("done", true)).unwrap());
        let steps = acts
            .into_iter()
            .enumerate()
            .map(|(i, action)| crate::Step {
                i: i as u64,
                t_ms: 0,
                op: Op::Act {
                    app: APP.into(),
                    action,
                },
                result: ok.clone(),
            })
            .collect();
        Trace {
            header: Header::new("fake", None, 0),
            steps,
        }
    }

    fn quick() -> ReplayOptions {
        ReplayOptions {
            speed: MAX_SPEED,
            ..ReplayOptions::default()
        }
    }

    fn statuses(r: &ReplayReport) -> Vec<StepStatus> {
        r.steps.iter().map(|s| s.status).collect()
    }

    /// A platform that counts what reaches the app, to show what replay did not do.
    struct Counting {
        inner: FakePlatform,
        acts: Rc<Cell<usize>>,
        secrets: Rc<Cell<usize>>,
    }
    impl Platform for Counting {
        fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
            self.inner.tree(app)
        }
        fn act(&self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> {
            self.acts.set(self.acts.get() + 1);
            self.inner.act(app, a)
        }
        fn type_secret(&self, app: &str, s: &deskhand_core::Secret) -> Result<Outcome, ErrorCode> {
            self.secrets.set(self.secrets.get() + 1);
            self.inner.type_secret(app, s)
        }
        fn apps(&self) -> Result<Vec<String>, ErrorCode> {
            self.inner.apps()
        }
        fn take_user_stop(&self) -> bool {
            self.inner.take_user_stop()
        }
    }
    fn counting(tree: Node) -> (Counting, Rc<Cell<usize>>, Rc<Cell<usize>>) {
        let (a, s) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        (
            Counting {
                inner: platform(tree),
                acts: a.clone(),
                secrets: s.clone(),
            },
            a,
            s,
        )
    }

    #[test]
    fn a_trace_replays_through_the_engine_and_the_app_ends_up_as_recorded() {
        let t = record(form());
        let mut e = engine(form());
        let r = replay_trace(&t, &mut e, &quick());
        assert_eq!(r.verdict, Verdict::Ok, "{r:?}");
        assert_eq!(r.exit_code, 0);
        assert_eq!(statuses(&r), [StepStatus::Ok; 3]);
        assert_eq!(r.not_run(), 0);
        assert_eq!(
            r.steps[1].resolved.len(),
            1,
            "the name field was found again, not assumed"
        );
        assert_eq!(r.steps[1].resolved[0].how, "unique");
        let after = e.tree(APP).unwrap();
        assert_eq!(
            after
                .find("AXTextField", Some("Name"))
                .unwrap()
                .value
                .as_deref(),
            Some("Ada")
        );
        assert!(
            e.metrics().unwrap().actions >= 2,
            "the actions went through the engine"
        );
    }

    #[test]
    fn verify_mode_is_quiet_when_the_app_answers_as_it_did() {
        let t = record(form());
        let r = replay_trace(
            &t,
            &mut engine(form()),
            &ReplayOptions {
                verify: true,
                ..quick()
            },
        );
        assert_eq!(r.verdict, Verdict::Ok, "{r:?}");
    }

    #[test]
    fn a_moved_element_is_found_by_what_it_is_not_by_the_recorded_id() {
        let t = record(form());
        // a banner now sits above the fields: every recorded id points at something else
        let shifted = app_tree(vec![
            Node::new("", "AXGroup").with_title("Banner"),
            field("Name"),
            field("Email"),
            button("Save"),
            button("Send"),
        ]);
        let recorded_name = id_of(&form(), "AXTextField", "Name");
        let new_name = id_of(&shifted, "AXTextField", "Name");
        assert_ne!(recorded_name, new_name);
        let mut e = engine(shifted);
        let r = replay_trace(&t, &mut e, &quick());
        assert_eq!(r.verdict, Verdict::Ok, "{r:?}");
        assert_eq!(
            (
                r.steps[1].resolved[0].from.as_str(),
                r.steps[1].resolved[0].to.as_str()
            ),
            (recorded_name.as_str(), new_name.as_str())
        );
        let after = e.tree(APP).unwrap();
        assert_eq!(
            after
                .find("AXTextField", Some("Name"))
                .unwrap()
                .value
                .as_deref(),
            Some("Ada"),
            "typed into the right field"
        );
        assert_eq!(
            after
                .find("AXTextField", Some("Email"))
                .unwrap()
                .value
                .as_deref(),
            Some(""),
            "and not into the one the old id named"
        );
    }

    #[test]
    fn a_relabelled_element_stops_the_run_with_a_diverged_report() {
        let t = record(form());
        let renamed = app_tree(vec![
            field("Full name"),
            field("Email"),
            button("Save"),
            button("Send"),
        ]);
        let mut e = engine(renamed);
        let r = replay_trace(&t, &mut e, &quick());
        assert_eq!(r.verdict, Verdict::Diverged);
        assert_eq!(r.exit_code, 1);
        assert_eq!(r.stopped_at, Some(1));
        assert_eq!(statuses(&r), [StepStatus::Ok, StepStatus::Diverged]);
        assert_eq!(r.not_run(), 1, "the Save press was not tried");
        let d = r.steps[1].divergence.as_ref().unwrap();
        assert_eq!(d.kind, "label_changed", "{d:?}");
        assert!(
            d.detail.contains("Name") && d.detail.contains("Full name"),
            "{d:?}"
        );
        let after = e.tree(APP).unwrap();
        assert_eq!(
            after
                .find("AXTextField", Some("Full name"))
                .unwrap()
                .value
                .as_deref(),
            Some(""),
            "nothing was typed anywhere"
        );
    }

    #[test]
    fn a_changed_role_is_reported_as_one() {
        let t = record(form());
        let other = app_tree(vec![
            Node::new("", "AXComboBox")
                .with_title("Name")
                .with_value(""),
            field("Email"),
            button("Save"),
            button("Send"),
        ]);
        let r = replay_trace(&t, &mut engine(other), &quick());
        assert_eq!(r.steps[1].divergence.as_ref().unwrap().kind, "role_changed");
    }

    #[test]
    fn with_stop_on_diverge_off_the_run_carries_on_past_a_divergence_and_says_so() {
        let t = record(form());
        let renamed = app_tree(vec![
            field("Full name"),
            field("Email"),
            button("Save"),
            button("Send"),
        ]);
        let r = replay_trace(
            &t,
            &mut engine(renamed),
            &ReplayOptions {
                stop_on_diverge: false,
                ..quick()
            },
        );
        assert_eq!(
            statuses(&r),
            [StepStatus::Ok, StepStatus::Diverged, StepStatus::Ok]
        );
        assert_eq!(
            r.verdict,
            Verdict::Diverged,
            "a divergence is never forgotten"
        );
        assert_eq!(r.stopped_at, None);
    }

    #[test]
    fn two_elements_that_look_alike_now_are_ambiguous_and_nothing_is_guessed() {
        let t = record(form());
        let twice = app_tree(vec![
            field("Name"),
            field("Name"),
            field("Email"),
            button("Save"),
            button("Send"),
        ]);
        let mut e = engine(twice);
        let r = replay_trace(&t, &mut e, &quick());
        assert_eq!(r.verdict, Verdict::Diverged);
        assert_eq!(
            r.steps[1].divergence.as_ref().unwrap().kind,
            "target_ambiguous"
        );
        let after = e.tree(APP).unwrap();
        assert!(
            after.children[0]
                .children
                .iter()
                .all(|c| c.value.as_deref() != Some("Ada")),
            "neither was typed into"
        );
    }

    #[test]
    fn a_recording_of_two_look_alikes_cannot_say_which_was_meant() {
        let twice = app_tree(vec![field("Name"), field("Name"), button("Save")]);
        let mut r = Recorder::new(engine(twice.clone()));
        let t = r.tree(APP).unwrap();
        r.act(
            APP,
            &Action::AppendText(ElementId(t.children[0].children[1].id.clone()), "x".into()),
        )
        .unwrap();
        let trace = r.into_trace(Header::new("fake", None, 0));
        let rep = replay_trace(&trace, &mut engine(twice), &quick());
        assert_eq!(
            rep.steps[1].divergence.as_ref().unwrap().kind,
            "target_ambiguous"
        );
    }

    #[test]
    fn a_pointer_action_on_an_element_is_found_again_the_same_way() {
        use deskhand_core::{Button, Spot};
        let mut r = Recorder::new(engine(form()));
        let t = r.tree(APP).unwrap();
        r.act(
            APP,
            &Action::Pointer(Pointer::Click {
                at: Spot::Element(ElementId(id_of(&t, "AXButton", "Save"))),
                button: Button::Left,
                count: 1,
            }),
        )
        .ok();
        let trace = r.into_trace(Header::new("fake", None, 0));
        let renamed = app_tree(vec![
            field("Name"),
            field("Email"),
            button("Store"),
            button("Send"),
        ]);
        let rep = replay_trace(&trace, &mut engine(renamed), &quick());
        assert_eq!(
            rep.steps[1].divergence.as_ref().unwrap().kind,
            "label_changed",
            "{rep:?}"
        );
    }

    #[test]
    fn a_stricter_policy_refuses_a_trace_recorded_under_a_looser_one() {
        let t = record(form()); // recorded under `Policy::deny(vec![])`: everything allowed
        let (p, acts, _) = counting(form());
        let mut strict = Engine::new(p, Policy::deny(vec![APP.into()]));
        let r = replay_trace(&t, &mut strict, &quick());
        assert_eq!(r.verdict, Verdict::Refused, "{r:?}");
        assert_eq!(r.exit_code, 2);
        assert_eq!(r.steps[0].code.as_deref(), Some("policy_blocked"));
        assert_eq!(acts.get(), 0, "nothing reached the app");
        assert_eq!(r.not_run(), 2);
        // an allow-list that leaves the app out is the same
        let mut only_other = Engine::new(platform(form()), Policy::allow_only(vec!["Mail".into()]));
        assert_eq!(
            replay_trace(&t, &mut only_other, &quick()).verdict,
            Verdict::Refused
        );
    }

    #[test]
    fn an_action_that_needs_no_read_is_still_judged_by_the_policy_of_the_replaying_engine() {
        // typed text and keys name no element, so replay reads nothing first: the act itself is the gate
        let t = hand(vec![
            TraceAction::TypeText {
                text: "hello".into(),
            },
            TraceAction::Key {
                key: "Return".into(),
            },
        ]);
        let (p, acts, _) = counting(form());
        let mut strict = Engine::new(p, Policy::deny(vec![APP.into()]));
        let rep = replay_trace(&t, &mut strict, &quick());
        assert_eq!((rep.verdict, rep.exit_code), (Verdict::Refused, 2));
        assert_eq!(rep.steps[0].code.as_deref(), Some("policy_blocked"));
        assert_eq!(rep.steps.len(), 1, "and the run stopped there");
        assert_eq!(acts.get(), 0);
    }

    #[test]
    fn the_risky_gate_of_the_replaying_engine_refuses_a_send_press() {
        let mut r = Recorder::new(engine(form()));
        let t0 = r.tree(APP).unwrap();
        r.act(
            APP,
            &Action::Click(ElementId(id_of(&t0, "AXButton", "Send"))),
        )
        .unwrap();
        let t = r.into_trace(Header::new("fake", None, 0));
        let (p, acts, _) = counting(form());
        let mut gated = Engine::new(p, Policy::deny(vec![])).with_risky(RiskyMode::Deny);
        let rep = replay_trace(&t, &mut gated, &quick());
        assert_eq!(
            (rep.verdict, rep.exit_code),
            (Verdict::Refused, 2),
            "{rep:?}"
        );
        assert_eq!(rep.steps[1].code.as_deref(), Some("risky_blocked"));
        assert_eq!(acts.get(), 0, "the press never reached the app");
        // the same trace is fine where the gate is off
        assert_eq!(
            replay_trace(&t, &mut engine(form()), &quick()).verdict,
            Verdict::Ok
        );
    }

    #[test]
    fn a_budget_of_the_replaying_engine_stops_the_run() {
        let t = record(form()); // two actions
        let e = engine(form())
            .with_budgets(Budgets {
                actions_per_minute: Some(1),
                ..Budgets::default()
            })
            .with_clock(Box::new(ManualClock::new(0)));
        let mut e = e;
        let r = replay_trace(&t, &mut e, &quick());
        assert_eq!(r.verdict, Verdict::Refused, "{r:?}");
        assert_eq!(
            r.steps.last().unwrap().code.as_deref(),
            Some("rate_limited")
        );
        assert_eq!(
            statuses(&r),
            [StepStatus::Ok, StepStatus::Ok, StepStatus::Refused]
        );
    }

    #[test]
    fn a_user_stop_ends_the_replay_and_nothing_is_done() {
        let t = record(form());
        let p = platform(form());
        p.press_escape_twice();
        let mut e = Engine::new(p, Policy::deny(vec![]));
        let r = replay_trace(&t, &mut e, &quick());
        assert_eq!(r.verdict, Verdict::Refused, "{r:?}");
        assert_eq!(
            r.steps.iter().filter_map(|s| s.code.as_deref()).next(),
            Some("stopped")
        );
        assert_eq!(
            e.tree(APP)
                .unwrap()
                .find("AXTextField", Some("Name"))
                .unwrap()
                .value
                .as_deref(),
            Some("")
        );
    }

    #[test]
    fn the_taint_guard_of_the_replaying_engine_applies() {
        use deskhand_core::{FakeDesktop, TaintConfig, TaintMode};
        // reading Mail taints the session; acting in Notes after that is refused, as it would have been live
        let desk = |_: ()| {
            FakeDesktop::new()
                .with("Mail", FakePlatform::new("Mail"))
                .with(APP, platform(form()))
        };
        let mut r = Recorder::new(Engine::new(desk(()), Policy::deny(vec![])));
        r.tree("Mail").unwrap();
        let t0 = r.tree(APP).unwrap();
        r.act(
            APP,
            &Action::AppendText(ElementId(id_of(&t0, "AXTextField", "Name")), "x".into()),
        )
        .unwrap();
        let trace = r.into_trace(Header::new("fake", None, 0));
        let mut guarded = Engine::new(desk(()), Policy::deny(vec![])).with_taint(TaintConfig {
            mode: TaintMode::Enforce,
            ..TaintConfig::default()
        });
        let rep = replay_trace(&trace, &mut guarded, &quick());
        assert_eq!(rep.verdict, Verdict::Refused, "{rep:?}");
        assert!(
            rep.steps
                .iter()
                .any(|s| s.code.as_deref() == Some("tainted")),
            "{rep:?}"
        );
    }

    #[test]
    fn a_typed_secret_replays_only_where_the_same_named_binding_exists() {
        let value = "vault-fixture-value-1";
        let mut tree = Node::new("", "AXApplication")
            .with_title(APP)
            .with_children(vec![Node::new("", "AXTextArea").with_value("")]);
        tree.assign_ids();
        let secure = |bound: bool| {
            let p = FakePlatform::with_tree(APP, tree.clone());
            p.set_focus("AXSecureTextField", true);
            let secrets = if bound {
                Secrets::memory(
                    vec![("vault".into(), vec![APP.into()])],
                    vec![("vault".into(), value.into())],
                )
            } else {
                Secrets::none()
            };
            Engine::new(p, Policy::deny(vec![])).with_secrets(secrets)
        };
        let mut rec = Recorder::new(secure(true));
        rec.act(
            APP,
            &Action::TypeSecret {
                name: "vault".into(),
            },
        )
        .unwrap();
        let t = rec.into_trace(Header::new("fake", None, 0));
        assert!(!t.to_jsonl().contains(value));
        // no binding here: refused, and the report says which secret
        let r = replay_trace(&t, &mut secure(false), &quick());
        assert_eq!((r.verdict, r.exit_code), (Verdict::Refused, 2), "{r:?}");
        assert!(
            r.steps[0].reason.as_deref().unwrap_or("").contains("vault"),
            "{r:?}"
        );
        // the binding exists: it types, and neither the report nor the trace ever holds the value
        let r = replay_trace(&t, &mut secure(true), &quick());
        assert_eq!(r.verdict, Verdict::Ok, "{r:?}");
        assert!(!r.to_json().contains(value));
        assert!(r.to_json().contains("type_secret"));
    }

    #[test]
    fn a_dry_run_plans_every_action_and_executes_none() {
        let t = record(form());
        let (p, acts, secrets) = counting(form());
        let mut e = Engine::new(p, Policy::deny(vec![]));
        let before = e.tree(APP).unwrap();
        let r = replay_trace(
            &t,
            &mut e,
            &ReplayOptions {
                dry_run: true,
                ..quick()
            },
        );
        assert_eq!(r.verdict, Verdict::Ok, "{r:?}");
        assert_eq!(
            statuses(&r),
            [StepStatus::Ok, StepStatus::Planned, StepStatus::Planned]
        );
        assert!(
            r.steps[1].plan.as_deref().unwrap_or("").len() > 3,
            "the engine's own forecast is in the report"
        );
        assert_eq!(acts.get(), 0, "zero actions reached the platform");
        assert_eq!(secrets.get(), 0);
        assert_eq!(e.tree(APP).unwrap(), before, "and the app is as it was");
        assert_eq!(e.metrics().unwrap().actions, 0);
    }

    #[test]
    fn a_dry_run_still_reports_a_refusal_and_a_divergence() {
        let t = record(form());
        let (p, acts, _) = counting(form());
        let r = replay_trace(
            &t,
            &mut Engine::new(p, Policy::deny(vec![APP.into()])),
            &ReplayOptions {
                dry_run: true,
                ..quick()
            },
        );
        assert_eq!(r.verdict, Verdict::Refused);
        assert_eq!(acts.get(), 0);
        let renamed = app_tree(vec![
            field("Full name"),
            field("Email"),
            button("Save"),
            button("Send"),
        ]);
        let r = replay_trace(
            &t,
            &mut engine(renamed),
            &ReplayOptions {
                dry_run: true,
                ..quick()
            },
        );
        assert_eq!(r.verdict, Verdict::Diverged);
        // a plan the engine refuses is a refusal, with its code
        let mut rec = Recorder::new(engine(form()));
        let t0 = rec.tree(APP).unwrap();
        rec.act(
            APP,
            &Action::Click(ElementId(id_of(&t0, "AXButton", "Send"))),
        )
        .unwrap();
        let trace = rec.into_trace(Header::new("fake", None, 0));
        let r = replay_trace(
            &trace,
            &mut Engine::new(platform(form()), Policy::deny(vec![])).with_risky(RiskyMode::Deny),
            &ReplayOptions {
                dry_run: true,
                ..quick()
            },
        );
        assert_eq!(
            (r.verdict, r.steps[1].code.as_deref()),
            (Verdict::Refused, Some("risky_blocked")),
            "{r:?}"
        );
    }

    #[test]
    fn verify_reports_a_read_back_that_differs_from_the_recording() {
        let t = record(form());
        // the Name field already holds text here, so the value after the append is not what was recorded
        let mut other = form();
        other
            .find_by_id_mut(&id_of(&form(), "AXTextField", "Name"))
            .unwrap()
            .value = Some("Dr ".into());
        let plain = replay_trace(&t, &mut engine(other.clone()), &quick());
        assert_eq!(
            plain.verdict,
            Verdict::Ok,
            "without --verify a different starting value is not looked at"
        );
        let r = replay_trace(
            &t,
            &mut engine(other),
            &ReplayOptions {
                verify: true,
                ..quick()
            },
        );
        assert_eq!(r.verdict, Verdict::Diverged, "{r:?}");
        let d = r.steps[1].divergence.as_ref().unwrap();
        assert_eq!(d.kind, "readback_differs");
        assert!(
            !r.to_json().contains("Dr ") && !r.to_json().contains("Ada"),
            "lengths, never the text: {}",
            r.to_json()
        );
    }

    #[test]
    fn verify_compares_a_re_read_tree_with_the_recorded_one() {
        let t = record(form());
        let other = app_tree(vec![
            field("Name"),
            field("Email"),
            button("Save"),
            button("Send"),
            button("Extra"),
        ]);
        let r = replay_trace(
            &t,
            &mut engine(other),
            &ReplayOptions {
                verify: true,
                ..quick()
            },
        );
        assert_eq!(r.steps[0].status, StepStatus::Diverged);
        assert_eq!(r.steps[0].divergence.as_ref().unwrap().kind, "tree_changed");
    }

    #[test]
    fn a_step_that_failed_in_the_recording_is_not_repeated() {
        let mut rec = Recorder::new(engine(form()));
        rec.tree(APP).unwrap();
        let _ = rec.act(APP, &Action::Click(ElementId("9.9".into()))); // not_found, recorded as data
        let t = rec.into_trace(Header::new("fake", None, 0));
        let (p, acts, _) = counting(form());
        let r = replay_trace(&t, &mut Engine::new(p, Policy::deny(vec![])), &quick());
        assert_eq!(statuses(&r), [StepStatus::Ok, StepStatus::Skipped]);
        assert_eq!(r.verdict, Verdict::Ok);
        assert_eq!(acts.get(), 0);
    }

    #[test]
    fn an_element_action_with_no_earlier_read_cannot_be_found_again_and_is_not_attempted() {
        let t = hand(vec![TraceAction::Click { id: "0.2".into() }]);
        let (p, acts, _) = counting(form());
        let r = replay_trace(&t, &mut Engine::new(p, Policy::deny(vec![])), &quick());
        assert_eq!(r.verdict, Verdict::Diverged);
        assert_eq!(
            r.steps[0].divergence.as_ref().unwrap().kind,
            "no_recorded_read"
        );
        assert_eq!(acts.get(), 0);
    }

    #[test]
    fn a_window_step_is_not_replayed_because_its_id_is_a_position_the_trace_has_no_title_for() {
        let t = hand(vec![TraceAction::Window {
            id: "0".into(),
            op: deskhand_core::WindowOp::Close,
        }]);
        let (p, acts, _) = counting(form());
        let r = replay_trace(&t, &mut Engine::new(p, Policy::deny(vec![])), &quick());
        assert_eq!(
            (
                r.verdict,
                r.steps[0].divergence.as_ref().map(|d| d.kind.as_str())
            ),
            (Verdict::Diverged, Some("unreplayable")),
            "{r:?}"
        );
        assert_eq!(acts.get(), 0, "a window was not closed on a guess");
    }

    #[test]
    fn a_redacted_trace_is_refused_rather_than_replayed_with_placeholder_text() {
        let t = record(form()).redacted();
        let (p, acts, _) = counting(form());
        let r = replay_trace(&t, &mut Engine::new(p, Policy::deny(vec![])), &quick());
        assert_eq!((r.verdict, r.exit_code), (Verdict::Error, 3));
        assert!(
            r.error.as_deref().unwrap_or("").contains("redacted"),
            "{r:?}"
        );
        assert_eq!(acts.get(), 0);
    }

    #[test]
    fn a_bad_speed_is_an_error_and_speed_shortens_the_settle_wait() {
        let t = record(form());
        for speed in [0.0, -1.0, f64::NAN, f64::INFINITY, MAX_SPEED * 2.0] {
            let r = replay_trace(
                &t,
                &mut engine(form()),
                &ReplayOptions {
                    speed,
                    ..ReplayOptions::default()
                },
            );
            assert_eq!(r.verdict, Verdict::Error, "speed {speed}");
        }
        let at = |speed| {
            ReplayOptions {
                speed,
                ..ReplayOptions::default()
            }
            .settle()
        };
        assert_eq!(at(1.0).quiet_ms, DEFAULT_QUIET_MS);
        assert_eq!(at(5.0).quiet_ms, DEFAULT_QUIET_MS / 5);
        assert!(at(MAX_SPEED).is_off());
    }

    #[test]
    fn the_report_round_trips_as_json_and_carries_no_typed_text() {
        let t = record(form());
        let r = replay_trace(
            &t,
            &mut engine(form()),
            &ReplayOptions {
                verify: true,
                ..quick()
            },
        );
        let json = r.to_json();
        assert!(!json.contains("Ada"), "{json}");
        assert_eq!(ReplayReport::from_json(&json).unwrap(), r);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            (
                v["format"].as_str(),
                v["verdict"].as_str(),
                v["exit_code"].as_u64()
            ),
            (Some(REPORT_FORMAT), Some("ok"), Some(0))
        );
        assert!(ReplayReport::from_json("{}").is_err());
    }

    #[test]
    fn the_summary_names_each_step_and_the_way_it_ended() {
        let t = record(form());
        let renamed = app_tree(vec![
            field("Full name"),
            field("Email"),
            button("Save"),
            button("Send"),
        ]);
        let text = replay_trace(&t, &mut engine(renamed), &quick()).render();
        assert!(
            text.contains("DIVERGED")
                && text.contains("label_changed")
                && text.contains("stopped at step 1; 1 step(s) not run (exit 1)"),
            "{text}"
        );
        let ok = replay_trace(&t, &mut engine(form()), &quick()).render();
        assert!(
            ok.contains("result: ok (exit 0)") && !ok.contains("Ada"),
            "{ok}"
        );
    }

    #[test]
    fn exit_codes_are_0_ok_1_diverged_2_refused_3_error() {
        assert_eq!(
            [
                Verdict::Ok,
                Verdict::Diverged,
                Verdict::Refused,
                Verdict::Error
            ]
            .map(Verdict::exit_code),
            [0, 1, 2, 3]
        );
    }

    #[test]
    fn an_error_from_the_backend_is_an_error_not_a_divergence() {
        struct Broken;
        impl Platform for Broken {
            fn tree(&self, _: &str) -> Result<Node, ErrorCode> {
                Err(ErrorCode::Unavailable)
            }
            fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> {
                Err(ErrorCode::Unavailable)
            }
        }
        let t = record(form());
        let r = replay_trace(&t, &mut Engine::new(Broken, Policy::deny(vec![])), &quick());
        assert_eq!((r.verdict, r.exit_code), (Verdict::Error, 3));
    }
}
