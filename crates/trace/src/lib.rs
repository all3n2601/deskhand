//! deskhand-trace: the trace format, a recorder, and a replayer.
//!
//! A trace is JSON Lines. Line 1 is a [`Header`]; every following line is a [`Step`]:
//! one call an agent made and exactly what it got back. Replaying a trace re-issues the
//! calls against a backend and compares every result with the recorded one, so
//! "the agent run is reproducible" becomes a checkable statement rather than a hope.
pub mod live;
pub mod replay;
pub use live::LiveRecorder;
pub mod view;
pub use replay::{replay_trace, Divergence, ModeInfo, ReplayOptions, ReplayReport, Resolved, StepReport, StepStatus, TraceInfo, Verdict, MAX_SPEED, MAX_STEPS, MAX_TRACE_BYTES, REPORT_FORMAT, REPORT_VERSION};
pub use view::{diff_lines, load_view_input, render_html, render_html_with_replay, trace_looks_redacted, AuditChainBadge, DiffLine, ViewInput, ViewOptions, TREE_LINE_CAP};

use deskhand_core::{Action, Api, Check, ElementId, ErrorCode, Metrics, Node, Outcome, PointerArgs};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Instant;

pub const FORMAT: &str = "deskhand-trace";
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub format: String,
    pub version: u32,
    /// Which backend produced it: `fake`, `macos`, ...
    pub backend: String,
    /// For fake traces, the scenario that must be loaded to replay it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<String>,
    pub started_ms: u64,
}

impl Header {
    pub fn new(backend: &str, scenario: Option<&str>, started_ms: u64) -> Self {
        Self { format: FORMAT.into(), version: VERSION, backend: backend.into(), scenario: scenario.map(String::from), started_ms }
    }
}

/// A recorded action. Mirrors `deskhand_core::Action` in a stable wire shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TraceAction {
    Click { id: String },
    AppendText { id: String, text: String },
    SetValue { id: String, text: String },
    Perform { id: String, verb: String },
    TypeText { text: String },
    // ---- r4.5 secrets: the name only. Replaying loads the value again in the engine; the trace never holds it.
    TypeSecret { name: String },
    // ---- end r4.5 secrets ----
    Key { key: String },
    Launch { activate: bool },
    Activate,
    Quit, // zoom and quit_app
    Menu { path: Vec<String> },
    Undo,
    Pointer(PointerArgs),
    // ---- wave3/windows ----
    Window { id: String, #[serde(flatten)] op: deskhand_core::WindowOp },
    // ---- end wave3/windows ----
}

impl From<&Action> for TraceAction {
    fn from(a: &Action) -> Self {
        match a {
            Action::Click(ElementId(id)) => Self::Click { id: id.clone() },
            Action::AppendText(ElementId(id), text) => Self::AppendText { id: id.clone(), text: text.clone() },
            Action::SetValue(ElementId(id), text) => Self::SetValue { id: id.clone(), text: text.clone() },
            Action::Perform(ElementId(id), v) => Self::Perform { id: id.clone(), verb: v.label() },
            Action::TypeText(text) => Self::TypeText { text: text.clone() },
            Action::TypeSecret { name } => Self::TypeSecret { name: name.clone() }, // r4.5 secrets
            Action::Key(key) => Self::Key { key: key.clone() },
            Action::Launch { activate } => Self::Launch { activate: *activate },
            Action::Activate => Self::Activate,
            Action::Quit => Self::Quit,
            Action::Menu { path } => Self::Menu { path: path.clone() },
            Action::Undo => Self::Undo,
            Action::Pointer(p) => Self::Pointer(p.args()),
            Action::Window { id, op, .. } => Self::Window { id: id.clone(), op: *op }, // wave3/windows
        }
    }
}

/// Fails only for a `Perform` verb this build does not know (a trace written by a newer one).
impl TryFrom<&TraceAction> for Action {
    type Error = ();
    fn try_from(a: &TraceAction) -> Result<Self, ()> {
        Ok(match a {
            TraceAction::Click { id } => Action::Click(ElementId(id.clone())),
            TraceAction::AppendText { id, text } => Action::AppendText(ElementId(id.clone()), text.clone()),
            TraceAction::SetValue { id, text } => Action::SetValue(ElementId(id.clone()), text.clone()),
            TraceAction::TypeText { text } => Action::TypeText(text.clone()),
            TraceAction::TypeSecret { name } => Action::TypeSecret { name: name.clone() }, // r4.5 secrets
            TraceAction::Key { key } => Action::Key(key.clone()),
            TraceAction::Launch { activate } => Action::Launch { activate: *activate },
            TraceAction::Activate => Action::Activate,
            TraceAction::Quit => Action::Quit,
            TraceAction::Menu { path } => Action::Menu { path: path.clone() },
            TraceAction::Undo => Action::Undo,
            TraceAction::Pointer(a) => Action::Pointer(deskhand_core::Pointer::parse(a).map_err(|_| ())?),
            TraceAction::Perform { id, verb } => Action::Perform(ElementId(id.clone()), deskhand_core::Verb::parse(verb).ok_or(())?),
            TraceAction::Window { id, op } => { op.validate().map_err(|_| ())?; Action::Window { id: id.clone(), title: None, op: *op } } // wave3/windows
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
// a pointer action's flat form carries the anchor fields; boxing it would change nothing on the wire
#[allow(clippy::large_enum_variant)]
pub enum Op {
    Tree { app: String },
    Act { app: String, action: TraceAction },
    /// A browser request (`browser_*` tools that have no element to point at: tabs, navigation, the form list, a JS dialog, a
    /// request for credentials). Written as `{"op":"browser","app":"Chrome","request":{"op":"navigate",...}}`. A picture of
    /// the page (`screenshot`) is never recorded. A credentials request holds field ids and a ticket only: the person types
    /// the secret into the browser, so it is in no step.
    Browser { app: String, request: deskhand_core::BrowserOp },
    /// A `run_steps` batch kept as one segment (R3.4): the calls it made, in order, each with its own result, nested here
    /// instead of written one by one. Replay, `recipe from-trace` and workflows read the nested steps as if they stood alone
    /// (`Trace::flattened`); the segment adds how the batch ended.
    Batch(Batch),
}

/// One `run_steps` batch (see `Op::Batch`). Step numbers are 1-based, as the answer to the model counts them; the nested
/// steps are numbered from 0, as in a trace, and include the undos a rollback made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    /// Steps in the batch (all were checked before the first ran).
    pub planned: usize,
    #[serde(default)]
    pub rollback: bool,
    /// The step that failed, if one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<usize>,
    /// Steps whose value edit was put back, by the rollback or by an `undo` step of the batch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rolled_back: Vec<usize>,
    /// Steps that could not be put back, or cannot be (a press, a key, a menu choice).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_rolled_back: Vec<usize>,
    /// The session ended, or another batch began, before this one said it was over.
    #[serde(default, skip_serializing_if = "is_false")]
    pub incomplete: bool,
    pub steps: Vec<Step>,
}

fn is_false(b: &bool) -> bool { !*b }

impl Batch {
    /// The segment's own result: ok if every step went through and nothing was cut short.
    pub fn result(&self) -> Res {
        if self.failed_at.is_some() { Res::Err("step_failed".into()) }
        else if self.incomplete { Res::Err("incomplete".into()) }
        else { Res::Ok(Value::Object(Default::default())) }
    }

    /// One line for a person reading a trace.
    pub fn describe(&self) -> String {
        let mut s = format!("run_steps: {} step(s) planned, {} call(s) recorded", self.planned, self.steps.len());
        if let Some(f) = self.failed_at { s.push_str(&format!(", failed at step {f}")); }
        if self.rollback { s.push_str(", rollback asked"); }
        if !self.rolled_back.is_empty() { s.push_str(&format!(", rolled back: {}", join_steps(&self.rolled_back))); }
        if !self.not_rolled_back.is_empty() { s.push_str(&format!(", not rolled back: {}", join_steps(&self.not_rolled_back))); }
        if self.incomplete { s.push_str(", cut short"); }
        s
    }
}

fn join_steps(v: &[usize]) -> String { v.iter().map(usize::to_string).collect::<Vec<_>>().join(",") }

/// Where a flattened step came from: the batch (counted from 1 in the trace) and its place in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchSeat { pub batch: usize, pub at: usize, pub of: usize, /// How the batch ended (`Batch::describe`).
    pub outcome: String }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Res {
    Ok(Value),
    Err(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub i: u64,
    /// Milliseconds since the recording started. Timing is data, not identity: replay ignores it.
    pub t_ms: u64,
    #[serde(flatten)]
    pub op: Op,
    pub result: Res,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trace {
    pub header: Header,
    pub steps: Vec<Step>,
}

/// Whether `s` is exactly what redaction writes in place of a text (`<redacted: N chars>`, `<redacted: 1 char>`,
/// `<redacted: path>`), so a second pass leaves it alone instead of counting the placeholder's own length.
fn is_placeholder(s: &str) -> bool {
    if s == "<redacted: path>" || s == "<redacted: 1 char>" { return true; }
    s.strip_prefix("<redacted: ").and_then(|r| r.strip_suffix(" chars>")).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// `<redacted: N chars>` for a text, unless it already is a placeholder.
fn blank(s: &str) -> String {
    if is_placeholder(s) { s.to_string() } else { format!("<redacted: {} chars>", s.chars().count()) }
}

/// An address cut to its scheme and host plus `<redacted: path>`; one already cut is left as it is.
fn blank_url(s: &str) -> String {
    const CUT: &str = " <redacted: path>";
    if let Some(head) = s.strip_suffix(CUT) { if deskhand_core::origin_for_log(head) == head { return s.to_string(); } }
    format!("{}{CUT}", deskhand_core::origin_for_log(s))
}

/// Replace the text in a JSON value that came from or went into an app: `value`, `before`, `after`, `text`, a dialog's
/// `message` (the page's own prompt, which can hold a one-time code or personal details) and a result's `summary` (an upload's
/// names the chosen files) strings become `<redacted: N chars>`, a `url` keeps only its scheme and host, and a frame's `path`
/// and a page's `page` (an address with its path) become `<redacted: path>`. Running it again changes nothing.
fn redact_json(v: &mut Value) {
    match v {
        Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                if matches!(k.as_str(), "value" | "before" | "after" | "text" | "message" | "summary") {
                    if let Value::String(s) = x { *x = Value::String(blank(s)); continue; }
                }
                // a frames result: the path of a frame, and the page's own address with its path
                if matches!(k.as_str(), "path" | "page") {
                    if let Value::String(_) = x { *x = Value::String("<redacted: path>".into()); continue; }
                }
                // a browser result's address (a tab, a form): where it points, not the path or query
                if k == "url" {
                    if let Value::String(s) = x { *x = Value::String(blank_url(s)); continue; }
                }
                redact_json(x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(redact_json),
        _ => {}
    }
}

/// What a browser request carries that is the person's or the model's words: the text a `prompt` dialog is answered with,
/// and the path and query of an address (kept: scheme and host).
fn redact_browser(op: &mut deskhand_core::BrowserOp) {
    use deskhand_core::BrowserOp;
    match op {
        BrowserOp::HandleDialog { prompt_text: Some(t), .. } => *t = blank(t),
        BrowserOp::OpenTab { url } | BrowserOp::Navigate { url, .. } => *url = blank_url(url),
        BrowserOp::ReadText { query: Some(q), .. } => *q = blank(q),
        // local file paths name the person's files and folders; the count of files is all that stays
        BrowserOp::UploadFile { paths, .. } => paths.iter_mut().for_each(|p| *p = "<redacted: path>".into()),
        // the reason is the model's words to the person, and may name the account or the task
        BrowserOp::RequestCredentials { reason: Some(r), .. } => *r = blank(r),
        _ => {}
    }
}

/// `Trace::redacted` for a list of steps; a batch segment's nested steps are redacted the same way.
fn redact_steps(steps: &[Step]) -> Vec<Step> {
    steps.iter().map(|s| {
        let mut s = s.clone();
        if let Op::Act { action: TraceAction::AppendText { text, .. } | TraceAction::SetValue { text, .. } | TraceAction::TypeText { text }, .. } = &mut s.op {
            *text = blank(text);
        }
        // one key at a time can spell anything, so a bare character is as private as typed text
        if let Op::Act { action: TraceAction::Key { key }, .. } = &mut s.op {
            if key.chars().count() == 1 { *key = "<redacted: 1 char>".into(); }
        }
        if let Op::Browser { request, .. } = &mut s.op { redact_browser(request); }
        if let Op::Batch(b) = &mut s.op { b.steps = redact_steps(&b.steps); }
        if let Res::Ok(v) = &mut s.result { redact_json(v); }
        s
    }).collect()
}

impl Trace {
    /// A copy with every typed text and every element value, before and after, removed (only their
    /// lengths stay). Titles and roles are kept, so the shape of the run is still readable. A recording of
    /// a real app holds whatever was on screen and whatever was typed: share this, not the original.
    /// A redacted trace is for reading, not for replay or for turning into a workflow.
    /// Redacting a redacted trace changes nothing.
    pub fn redacted(&self) -> Trace {
        Trace { header: self.header.clone(), steps: redact_steps(&self.steps) }
    }

    /// Every step in the order it ran, with the steps of a batch segment in place of the segment, numbered 0, 1, 2 ... from the
    /// start. What replay and the importers read: a batch is one segment in the file and still replays one call at a time.
    pub fn flattened(&self) -> Trace {
        Trace { header: self.header.clone(), steps: self.flat().into_iter().map(|(s, _)| s).collect() }
    }

    /// `flattened`, saying for each step which batch it came from, if any.
    pub fn flat(&self) -> Vec<(Step, Option<BatchSeat>)> {
        fn walk(steps: &[Step], seat: Option<BatchSeat>, batches: &mut usize, out: &mut Vec<(Step, Option<BatchSeat>)>) {
            for s in steps {
                match &s.op {
                    Op::Batch(b) => {
                        *batches += 1;
                        let batch = *batches;
                        for (k, inner) in b.steps.iter().enumerate() {
                            let here = Some(BatchSeat { batch, at: k + 1, of: b.steps.len(), outcome: b.describe() });
                            walk(std::slice::from_ref(inner), here, batches, out);
                        }
                    }
                    _ => {
                        let mut s = s.clone();
                        s.i = out.len() as u64;
                        out.push((s, seat.clone()));
                    }
                }
            }
        }
        let mut out = vec![];
        walk(&self.steps, None, &mut 0, &mut out);
        out
    }

    /// How many calls the trace holds once batches are opened up (what a replay counts against its step limit).
    pub fn flat_len(&self) -> usize {
        fn count(steps: &[Step]) -> usize { steps.iter().map(|s| match &s.op { Op::Batch(b) => count(&b.steps), _ => 1 }).sum() }
        count(&self.steps)
    }

    /// Write the trace to `path`, readable only by the current user (mode 0600 on Unix).
    pub fn write_private(&self, path: &std::path::Path) -> std::io::Result<()> {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(path)?.write_all(self.to_jsonl().as_bytes())
    }

    pub fn to_jsonl(&self) -> String {
        let mut out = serde_json::to_string(&self.header).unwrap_or_default();
        out.push('\n');
        for s in &self.steps {
            out.push_str(&serde_json::to_string(s).unwrap_or_default());
            out.push('\n');
        }
        out
    }

    pub fn from_jsonl(text: &str) -> Result<Self, String> {
        // A recording whose writer died mid-line ends without a newline and with half a step: that last piece is dropped, so
        // what was complete still replays. Any other bad line is an error, as before.
        let text = match (text.ends_with('\n'), text.rfind('\n')) {
            (false, Some(cut)) if serde_json::from_str::<Step>(&text[cut + 1..]).is_err() => &text[..=cut],
            _ => text,
        };
        let mut lines = text.lines().filter(|l| !l.trim().is_empty());
        let header: Header = serde_json::from_str(lines.next().ok_or("empty trace")?).map_err(|e| format!("header: {e}"))?;
        if header.format != FORMAT {
            return Err(format!("not a {FORMAT} file (format is {:?})", header.format));
        }
        if header.version != VERSION {
            return Err(format!("unsupported trace version {} (this build reads {VERSION})", header.version));
        }
        let mut steps = vec![];
        for (n, l) in lines.enumerate() {
            let s: Step = serde_json::from_str(l).map_err(|e| format!("step {}: {e}", n + 1))?;
            if s.i != n as u64 {
                return Err(format!("step {}: index is {} (steps must run 0, 1, 2 ...)", n + 1, s.i));
            }
            if let Op::Batch(b) = &s.op {
                for (k, inner) in b.steps.iter().enumerate() {
                    if inner.i != k as u64 { return Err(format!("step {}: the batch's step {} has index {} (they must run 0, 1, 2 ...)", n + 1, k + 1, inner.i)); }
                    if matches!(inner.op, Op::Batch(_)) { return Err(format!("step {}: a batch cannot hold a batch", n + 1)); }
                }
            }
            steps.push(s);
        }
        Ok(Self { header, steps })
    }
}

/// Zero the fields that measure the run rather than describe it (timings), and drop the one that is about this
/// session's undo history (`undoable`): a recording from before it existed must still match a replay.
pub(crate) fn normalize(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        if o.contains_key("elapsed_ms") {
            o.insert("elapsed_ms".into(), Value::from(0));
        }
        o.remove("undoable");
    }
    v
}

fn to_res<T: Serialize>(r: &Result<T, ErrorCode>) -> Res {
    match r {
        Ok(v) => Res::Ok(normalize(serde_json::to_value(v).unwrap_or(Value::Null))),
        Err(e) => Res::Err(e.as_str().to_string()),
    }
}

/// Wraps any `Api` and records every `tree` and `act` call with its result.
pub struct Recorder<A: Api> {
    inner: A,
    start: Instant,
    steps: Vec<Step>,
    /// A `run_steps` batch that has begun and not ended: its calls collect here and are written as one segment (R3.4).
    open: Option<OpenBatch>,
}

struct OpenBatch { planned: usize, rollback: bool, t_ms: u64, steps: Vec<Step> }

impl<A: Api> Recorder<A> {
    pub fn new(inner: A) -> Self { Self { inner, start: Instant::now(), steps: vec![], open: None } }

    /// Write the open batch, if there is one, as one segment: how it ended if the caller said, else as cut short.
    fn close_batch(&mut self, summary: Option<&deskhand_core::BatchSummary>) {
        let Some(o) = self.open.take() else { return };
        let b = Batch {
            planned: o.planned,
            rollback: o.rollback,
            failed_at: summary.and_then(|s| s.failed_at),
            rolled_back: summary.map(|s| s.rolled_back.clone()).unwrap_or_default(),
            not_rolled_back: summary.map(|s| s.not_rolled_back.clone()).unwrap_or_default(),
            incomplete: summary.is_none(),
            steps: o.steps,
        };
        let result = b.result();
        let i = self.steps.len() as u64;
        self.steps.push(Step { i, t_ms: o.t_ms, op: Op::Batch(b), result });
    }

    pub fn steps(&self) -> &[Step] { &self.steps }

    /// The wrapped backend, e.g. to inspect the app's final state after a run.
    pub fn inner(&self) -> &A { &self.inner }

    pub fn into_trace(mut self, header: Header) -> Trace {
        self.close_batch(None); // a batch that never said it ended is kept, marked incomplete
        Trace { header, steps: self.steps }
    }

    /// The step for an action and what it got. A refused or failed action is recorded without its text: most failures put
    /// nothing anywhere (a password or card field refuses it, for one), but a timeout or a stop by the person can come after
    /// part of the text was typed, and the text is cleared all the same to err toward privacy. A trace must not hold what the
    /// model tried to type and was stopped from typing. Same rule as the live recorder, with one exception: `verify_failed` means the action ran and the app took
    /// the text but did not read it back as asked, so the text is what made the result and a replay needs it.
    fn act_op(app: &str, action: &Action, result: Result<(), ErrorCode>) -> Op {
        let mut a = TraceAction::from(action);
        if matches!(result, Err(e) if e != ErrorCode::VerifyFailed) {
            if let TraceAction::AppendText { text, .. } | TraceAction::SetValue { text, .. } | TraceAction::TypeText { text } = &mut a { text.clear(); }
        }
        Op::Act { app: app.into(), action: a }
    }

    fn push(&mut self, op: Op, result: Res) {
        let t_ms = self.start.elapsed().as_millis() as u64;
        if let Some(o) = self.open.as_mut() {
            let i = o.steps.len() as u64;
            o.steps.push(Step { i, t_ms, op, result });
            return;
        }
        let i = self.steps.len() as u64;
        self.steps.push(Step { i, t_ms, op, result });
    }
}

impl<A: Api> Api for Recorder<A> {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> {
        let r = self.inner.tree(app);
        self.push(Op::Tree { app: app.into() }, to_res(&r));
        r
    }

    fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        let r = self.inner.act(app, action);
        self.push(Self::act_op(app, action, r.as_ref().map(drop).map_err(|e| *e)), to_res(&r));
        r
    }

    /// The action is recorded exactly as a plain `act` is; the wait for quiet is not part of the trace.
    fn act_settled(&mut self, app: &str, action: &Action, cfg: &deskhand_core::SettleConfig) -> Result<(Outcome, deskhand_core::SettleReport), ErrorCode> {
        let r = self.inner.act_settled(app, action, cfg);
        let plain = r.as_ref().map(|(o, _)| o.clone()).map_err(|e| *e);
        self.push(Self::act_op(app, action, plain.as_ref().map(drop).map_err(|e| *e)), to_res(&plain));
        r
    }

    fn settle(&mut self, app: &str, cfg: &deskhand_core::SettleConfig) -> Result<deskhand_core::SettleReport, ErrorCode> { self.inner.settle(app, cfg) }

    /// A `run_steps` batch: the calls between the two marks are one segment of the trace (R3.4). The marks go on to the wrapped
    /// backend too (a daemon audits them).
    fn batch_begin(&mut self, planned: usize, rollback: bool) -> Result<(), ErrorCode> {
        self.close_batch(None); // one still open is cut short, never lost
        self.open = Some(OpenBatch { planned, rollback, t_ms: self.start.elapsed().as_millis() as u64, steps: vec![] });
        self.inner.batch_begin(planned, rollback)
    }

    fn batch_end(&mut self, summary: &deskhand_core::BatchSummary) -> Result<(), ErrorCode> {
        self.close_batch(Some(summary));
        self.inner.batch_end(summary)
    }

    // Not part of the observable agent<->app conversation, so not recorded.
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { self.inner.diagnostics() }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { self.inner.metrics() }

    /// A dry run changes nothing and is not part of the recorded conversation: passed through, never recorded.
    fn plan(&mut self, app: &str, action: &Action) -> Result<deskhand_core::Plan, ErrorCode> { self.inner.plan(app, action) }

    /// Listing apps is not part of trace format v1, so it passes through unrecorded.
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> {
        self.inner.apps()
    }
    fn app_infos(&mut self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> { self.inner.app_infos() }

    /// A stop is not an action to replay, and the detail of an error is not part of trace format v1: passed through.
    fn resume(&mut self) -> Result<(), ErrorCode> { self.inner.resume() }
    fn error_detail(&mut self) -> Option<String> { self.inner.error_detail() }
    /// An approval is not part of trace format v1 either: both pass straight through (a wrapper that swallowed the id would
    /// make every retry of an approved action look unapproved).
    fn set_approval_id(&mut self, id: Option<String>) { self.inner.set_approval_id(id) }
    fn risky_mode(&mut self) -> Option<deskhand_core::RiskyMode> { self.inner.risky_mode() }
    fn approval_notice(&mut self) -> Option<deskhand_core::ApprovalNotice> { self.inner.approval_notice() }

    /// Browser requests are recorded (`Op::Browser`), except a picture of the page. Clipboard text and screenshots are
    /// private and not part of the trace: passed through, never recorded.
    fn capability(&mut self, r: &deskhand_core::Capability) -> Result<deskhand_core::CapResult, ErrorCode> {
        let res = self.inner.capability(r);
        if let deskhand_core::Capability::Browser { app, op } = r {
            if !matches!(op, deskhand_core::BrowserOp::Screenshot { .. }) {
                self.push(Op::Browser { app: app.clone(), request: op.clone() }, to_res(&res));
            }
        }
        res
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub step: u64,
    pub expected: Res,
    pub got: Res,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub steps: usize,
    pub mismatches: Vec<Mismatch>,
}

impl Report {
    pub fn identical(&self) -> bool { self.mismatches.is_empty() }
}

/// Re-issue every recorded call against `api` and compare each result with the recording.
/// Never stops at the first difference: the report lists them all.
pub fn replay<A: Api>(trace: &Trace, api: &mut A) -> Report {
    let mut mismatches = vec![];
    let trace = &trace.flattened(); // a batch segment replays one call at a time
    for s in &trace.steps {
        let got = match &s.op {
            Op::Tree { app } => to_res(&api.tree(app)),
            Op::Act { app, action } => match Action::try_from(action) {
                Ok(a) => to_res(&api.act(app, &a)),
                Err(()) => Res::Err("unsupported".into()),
            },
            Op::Browser { app, request } => to_res(&api.capability(&deskhand_core::Capability::Browser { app: app.clone(), op: request.clone() })),
            Op::Batch(_) => Res::Err("unsupported".into()), // flattened away above
        };
        if got != s.result {
            mismatches.push(Mismatch { step: s.i, expected: s.result.clone(), got });
        }
    }
    Report { steps: trace.steps.len(), mismatches }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::{Engine, FakePlatform, Policy};

    #[test]
    fn a_redacted_trace_keeps_the_shape_but_none_of_the_text() {
        let t = record_session();
        let text = t.to_jsonl();
        assert!(text.contains("hello"), "the original has what was typed");
        let r = t.redacted();
        let out = r.to_jsonl();
        assert!(!out.contains("hello"), "typed text and the value read back are gone: {out}");
        assert!(out.contains("<redacted: 5 chars>"), "{out}");
        assert_eq!(r.steps.len(), t.steps.len());
        assert!(out.contains("AXTextArea") && out.contains("\"op\":\"act\""), "roles and operations stay");
        assert_eq!(t.to_jsonl(), text, "the original is untouched");
    }

    #[test]
    fn the_text_of_a_refused_step_is_not_kept_and_the_text_of_one_that_landed_is() {
        let mut r = Recorder::new(engine());
        r.tree("TextEdit").unwrap();
        // an element that is not there refuses, whatever the text
        let refused = r.act("TextEdit", &Action::AppendText(ElementId("8.8".into()), "4111111111111111".into()));
        assert!(refused.is_err(), "{refused:?}");
        let bad_id = r.act("TextEdit", &Action::SetValue(ElementId("9.9".into()), "4111222233334444".into()));
        assert!(bad_id.is_err());
        r.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "landed-text".into())).unwrap();
        let text = r.into_trace(Header::new("fake", Some("default"), 0)).to_jsonl();
        assert!(!text.contains("4111111111111111") && !text.contains("4111222233334444"), "{text}");
        assert!(text.contains("landed-text"), "what landed is kept, it is what a replay does: {text}");
    }

    #[test]
    fn a_typed_secret_is_recorded_by_name_and_the_value_is_absent() {
        let secret = "vault-fixture-value-1";
        let secrets = deskhand_core::Secrets::memory(
            vec![("vault".into(), vec!["TextEdit".into()])],
            vec![("vault".into(), secret.into())],
        );
        let fp = FakePlatform::new("TextEdit");
        fp.set_focus("AXSecureTextField", true);
        let engine = Engine::new(fp, Policy::deny(vec![])).with_secrets(secrets);
        let mut r = Recorder::new(engine);
        r.act("TextEdit", &deskhand_core::Action::TypeSecret { name: "vault".into() }).unwrap();
        let text = r.into_trace(Header::new("fake", None, 0)).to_jsonl();
        assert!(text.contains("type_secret") && text.contains("vault"), "{text}");
        assert!(!text.contains(secret), "trace leaked ({} bytes)", text.len());
    }

    #[test]
    fn a_half_written_last_line_is_dropped_and_a_bad_line_elsewhere_is_still_an_error() {
        let full = record_session().to_jsonl();
        let n = full.lines().count();
        let cut = &full[..full.len() - 7]; // no final newline, the last step cut short
        let t = Trace::from_jsonl(cut).unwrap();
        assert_eq!(t.steps.len(), n - 2, "the header and the broken step are not steps");
        // a complete final line that is bad is not forgiven, nor is a bad line in the middle
        let bad_end = format!("{}\n{{\"nope\":1}}\n", full.trim_end());
        assert!(Trace::from_jsonl(&bad_end).is_err());
        let mut lines: Vec<&str> = full.lines().collect();
        lines[1] = "{broken";
        assert!(Trace::from_jsonl(&lines.join("\n")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_trace_is_written_for_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("dh-trace-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        record_session().write_private(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(Trace::from_jsonl(&std::fs::read_to_string(&path).unwrap()).is_ok());
        let _ = std::fs::remove_file(&path);
    }

    fn engine() -> Engine<FakePlatform> { Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])) }

    #[test]
    fn a_recorder_passes_the_approval_id_and_the_notice_through() {
        // mutation check: swallow them (a no-op default) and the first assert fails
        let ask = deskhand_core::AskRules { apps: vec!["TextEdit".into()], ..Default::default() };
        let mut r = Recorder::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]).with_ask(ask)).with_approver(true));
        let a = Action::AppendText(ElementId("0.1".into()), "hi".into());
        assert_eq!(r.act("TextEdit", &a).unwrap_err(), ErrorCode::ApprovalRequired);
        assert!(r.approval_notice().is_some(), "the typed notice came through the wrapper");
        r.set_approval_id(Some("ap-9-000000".into()));
        assert_eq!(r.act("TextEdit", &a).unwrap_err(), ErrorCode::ApprovalDenied);
        assert!(r.error_detail().unwrap().contains("not one of this session's"), "the id reached the engine");
    }

    fn record_session() -> Trace {
        let mut r = Recorder::new(engine());
        r.tree("TextEdit").unwrap();
        r.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "hello".into())).unwrap();
        let _ = r.act("TextEdit", &Action::AppendText(ElementId("9.9".into()), "x".into())); // an error is data too
        r.tree("TextEdit").unwrap();
        r.into_trace(Header::new("fake", Some("default"), 0))
    }

    /// A batch the way `run_steps` makes it: begin, calls, end.
    fn record_batch() -> Trace {
        let mut r = Recorder::new(engine());
        r.tree("TextEdit").unwrap();
        r.batch_begin(3, true).unwrap();
        r.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "secret-words".into())).unwrap();
        let _ = r.act("TextEdit", &Action::Click(ElementId("9.9".into()))); // fails
        r.act("TextEdit", &Action::Undo).unwrap();
        r.batch_end(&deskhand_core::BatchSummary { planned: 3, rollback: true, ran: 2, failed_at: Some(2), rolled_back: vec![1], ..Default::default() }).unwrap();
        r.tree("TextEdit").unwrap();
        r.into_trace(Header::new("fake", Some("default"), 0))
    }

    #[test]
    fn a_batch_is_one_segment_with_its_calls_and_results_nested_and_how_it_ended() {
        let t = record_batch();
        assert_eq!(t.steps.len(), 3, "a read, the batch, a read: {:?}", t.steps.iter().map(|s| &s.op).collect::<Vec<_>>());
        let Op::Batch(b) = &t.steps[1].op else { panic!("{:?}", t.steps[1]) };
        assert_eq!((b.planned, b.rollback, b.failed_at, b.rolled_back.clone(), b.incomplete), (3, true, Some(2), vec![1], false));
        assert_eq!(b.steps.iter().map(|s| s.i).collect::<Vec<_>>(), [0, 1, 2], "the calls are numbered from 0 inside the segment");
        assert!(matches!(&b.steps[0].op, Op::Act { action: TraceAction::AppendText { .. }, .. }) && matches!(b.steps[0].result, Res::Ok(_)));
        assert_eq!(b.steps[1].result, Res::Err("not_found".into()), "a failed call keeps its own result");
        assert_eq!(t.steps[1].result, Res::Err("step_failed".into()), "and the segment says it did not go through");
        assert_eq!(t.steps.iter().map(|s| s.i).collect::<Vec<_>>(), [0, 1, 2]);
        // the file format round-trips it
        assert_eq!(Trace::from_jsonl(&t.to_jsonl()).unwrap(), t);
        assert_eq!(t.to_jsonl().lines().filter(|l| l.contains("\"op\":\"batch\"")).count(), 1, "one line for the whole batch");
    }

    #[test]
    fn a_batch_replays_as_the_calls_it_holds() {
        let t = record_batch();
        let flat = t.flattened();
        assert_eq!(flat.steps.len(), 5, "{:?}", flat.steps.iter().map(|s| &s.op).collect::<Vec<_>>());
        assert_eq!(flat.steps.iter().map(|s| s.i).collect::<Vec<_>>(), [0, 1, 2, 3, 4], "numbered as one run");
        assert_eq!(t.flat_len(), 5);
        assert!(flat.steps.iter().all(|s| !matches!(s.op, Op::Batch(_))));
        // the same calls issued one by one against a fresh app give the same results as the recording has for them
        let mut fresh = engine();
        let report = replay(&t, &mut fresh);
        assert!(report.identical(), "{:?}", report.mismatches);
        assert_eq!(report.steps, 5);
    }

    #[test]
    fn redacting_a_trace_reaches_into_a_batch() {
        let t = record_batch();
        assert!(t.to_jsonl().contains("secret-words"));
        let r = t.redacted().to_jsonl();
        assert!(!r.contains("secret-words"), "typed text nested in a batch is removed too: {r}");
        assert!(r.contains("<redacted: 12 chars>") && r.contains("\"op\":\"batch\""), "{r}");
    }

    #[test]
    fn a_batch_that_never_ended_is_kept_and_marked_incomplete() {
        let mut r = Recorder::new(engine());
        r.batch_begin(2, false).unwrap();
        r.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "a".into())).unwrap();
        let t = r.into_trace(Header::new("fake", None, 0));
        let Op::Batch(b) = &t.steps[0].op else { panic!() };
        assert!(b.incomplete && b.steps.len() == 1, "{b:?}");
        assert_eq!(t.steps[0].result, Res::Err("incomplete".into()));
    }

    #[test]
    fn a_batch_segment_with_wrong_numbering_or_a_batch_inside_it_is_refused_on_load() {
        let t = record_batch();
        let mut bad = t.clone();
        let Op::Batch(b) = &mut bad.steps[1].op else { panic!() };
        b.steps[1].i = 7;
        assert!(Trace::from_jsonl(&bad.to_jsonl()).unwrap_err().contains("must run 0, 1, 2"), "numbering");
        let mut nested = t.clone();
        let inner = nested.steps[1].clone();
        let Op::Batch(b) = &mut nested.steps[1].op else { panic!() };
        b.steps[0] = Step { i: 0, ..inner };
        assert!(Trace::from_jsonl(&nested.to_jsonl()).unwrap_err().contains("cannot hold a batch"));
    }

    /// A browser that opens tabs and takes pictures, counting what it was asked.
    struct Tabs(std::cell::Cell<i64>);
    impl deskhand_core::Platform for Tabs {
        fn tree(&self, app: &str) -> Result<Node, ErrorCode> { Ok(Node::new("", "AXApplication").with_title(app)) }
        fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }
        fn capability(&self, req: &deskhand_core::Capability) -> Result<deskhand_core::CapResult, ErrorCode> {
            use deskhand_core::{BrowserOp, CapResult, Capability, TabInfo};
            let Capability::Browser { op, .. } = req else { return Err(ErrorCode::Unsupported) };
            match op {
                BrowserOp::OpenTab { url } => {
                    self.0.set(self.0.get() + 1);
                    Ok(CapResult::Tab(TabInfo { id: self.0.get(), title: Some("T".into()), url: Some(url.clone()), active: false, owner: None, loading: false, current: false }))
                }
                BrowserOp::HandleDialog { .. } => Ok(CapResult::Done { summary: "accepted".into(), verified: false }),
                BrowserOp::Screenshot { .. } => Err(ErrorCode::ForegroundRequired),
                _ => Err(ErrorCode::Unsupported),
            }
        }
    }

    fn browser_session() -> Trace {
        use deskhand_core::{BrowserOp, Capability};
        let mut r = Recorder::new(Engine::new(Tabs(std::cell::Cell::new(0)), Policy::deny(vec![])));
        let b = |op| Capability::Browser { app: "Chrome".into(), op };
        r.capability(&b(BrowserOp::OpenTab { url: "https://a.test/private/path?token=1".into() })).unwrap();
        let _ = r.capability(&b(BrowserOp::Screenshot { max_side: None }));
        r.capability(&b(BrowserOp::HandleDialog { id: "d1".into(), accept: true, prompt_text: Some("my answer".into()) })).unwrap();
        let _ = r.capability(&Capability::ClipboardRead);
        r.into_trace(Header::new("fake", None, 0))
    }

    #[test]
    fn browser_requests_are_recorded_and_pictures_and_the_clipboard_are_not() {
        let t = browser_session();
        assert_eq!(t.steps.len(), 2, "{t:?}");
        assert!(matches!(&t.steps[0].op, Op::Browser { app, request: deskhand_core::BrowserOp::OpenTab { .. } } if app == "Chrome"));
        assert!(matches!(&t.steps[1].op, Op::Browser { request: deskhand_core::BrowserOp::HandleDialog { .. }, .. }));
        let text = t.to_jsonl();
        assert!(text.contains(r#""op":"browser","app":"Chrome","request":{"op":"open_tab""#), "{text}");
        // the wire shape reads back
        assert_eq!(Trace::from_jsonl(&text).unwrap(), t);
        // and replays: the second browser opens tab 1 again, as the first did
        assert!(replay(&t, &mut Engine::new(Tabs(std::cell::Cell::new(0)), Policy::deny(vec![]))).identical());
        // a browser that is not in the recorded state is caught
        assert!(!replay(&t, &mut Engine::new(Tabs(std::cell::Cell::new(5)), Policy::deny(vec![]))).identical());
    }

    #[test]
    fn a_redacted_browser_step_keeps_the_host_and_drops_the_path_and_the_answer() {
        let red = browser_session().redacted().to_jsonl();
        assert!(!red.contains("private") && !red.contains("token") && !red.contains("my answer"), "{red}");
        assert!(red.contains("https://a.test <redacted: path>") && red.contains("<redacted: 9 chars>"), "{red}");
    }

    #[test]
    fn a_redacted_trace_drops_upload_paths_credential_reasons_and_frame_addresses() {
        use deskhand_core::{BrowserOp, CapResult, Capability, FrameInfo};
        struct B;
        impl deskhand_core::Platform for B {
            fn tree(&self, app: &str) -> Result<Node, ErrorCode> { Ok(Node::new("", "AXApplication").with_title(app)) }
            fn act(&self, _: &str, _: &Action) -> Result<Outcome, ErrorCode> { Err(ErrorCode::Unsupported) }
            fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
                let Capability::Browser { op, .. } = req else { return Err(ErrorCode::Unsupported) };
                match op {
                    BrowserOp::Frames => Ok(CapResult::Frames {
                        page: "https://page.test/account/secretpage".into(),
                        frames: vec![FrameInfo { id: None, title: "T".into(), origin: "https://f.test".into(), path: "/frames/secretframe".into(), supported: false, reason: None, challenge: None, third_party: false }],
                        more: false,
                    }),
                    BrowserOp::UploadFile { .. } => Ok(CapResult::Done { summary: "selected 1 file in 0.1: 'tax-return.pdf'; the field holds them".into(), verified: true }),
                    BrowserOp::PageState => Ok(CapResult::PageState { debugger: true, dialog: Some(deskhand_core::DialogInfo { id: "d1".into(), kind: "prompt".into(), message: "Your code is 482913 for jdoe".into() }) }),
                    _ => Ok(CapResult::Done { summary: "ok".into(), verified: false }),
                }
            }
        }
        let mut r = Recorder::new(Engine::new(B, Policy::deny(vec![])));
        let b = |op| Capability::Browser { app: "Chrome".into(), op };
        let _ = r.capability(&b(BrowserOp::UploadFile { id: "0.1".into(), paths: vec!["/Users/someone/Documents/tax-return.pdf".into()] }));
        let _ = r.capability(&b(BrowserOp::RequestCredentials { fields: vec![], reason: Some("log in to acme-payroll as jdoe".into()), timeout_s: None }));
        let _ = r.capability(&b(BrowserOp::Frames));
        let _ = r.capability(&b(BrowserOp::PageState));
        let t = r.into_trace(Header::new("fake", None, 0));
        let original = t.to_jsonl();
        for needle in ["tax-return", "/Users/someone", "acme-payroll", "jdoe", "secretpage", "secretframe", "482913"] {
            assert!(original.contains(needle), "the recording has {needle}: {original}");
        }
        let red = t.redacted().to_jsonl();
        for needle in ["tax-return", "/Users/someone", "acme-payroll", "jdoe", "secretpage", "secretframe", "/account", "/frames", "482913", "Your code"] {
            assert!(!red.contains(needle), "{needle} leaked: {red}");
        }
        assert_eq!(t.redacted().redacted().to_jsonl(), red, "redacting twice changes nothing");
        assert!(red.contains("f.test"), "the frame's host is not a path: {red}");
    }

    #[test]
    fn typed_text_and_single_keys_are_redacted_and_chords_are_not() {
        let mut r = Recorder::new(engine());
        r.tree("TextEdit").unwrap();
        r.act("TextEdit", &Action::TypeText("hunter2".into())).unwrap();
        r.act("TextEdit", &Action::Key("h".into())).unwrap();
        r.act("TextEdit", &Action::Key("cmd+a".into())).unwrap();
        r.act("TextEdit", &Action::Key("Return".into())).unwrap();
        let t = r.into_trace(Header::new("fake", Some("default"), 0));
        // the recording keeps everything (it is for replay) and replays exactly
        assert!(t.to_jsonl().contains("hunter2"));
        let red = t.redacted().to_jsonl();
        assert!(!red.contains("hunter2"), "{red}");
        assert!(red.contains("<redacted: 7 chars>"));
        assert!(!red.contains(r#""key":"h""#), "a lone character is as private as typed text");
        assert!(red.contains("cmd+a") && red.contains("Return"), "shortcuts say nothing private");
    }

    #[test]
    fn menu_and_undo_are_recorded_and_replay_and_a_dry_run_is_not_recorded() {
        let mut r = Recorder::new(engine());
        r.tree("TextEdit").unwrap();
        r.act("TextEdit", &Action::SetValue(ElementId("0.1".into()), "one".into())).unwrap();
        // a dry run is not part of the conversation
        assert!(r.plan("TextEdit", &Action::Undo).unwrap().code.is_none());
        r.act("TextEdit", &Action::Undo).unwrap();
        let _ = r.act("TextEdit", &Action::Menu { path: vec!["File".into(), "Save".into()] }); // the fake has no menus: an error is data too
        let t = r.into_trace(Header::new("fake", Some("default"), 0));
        assert_eq!(t.steps.len(), 4, "tree, set, undo, menu");
        assert!(matches!(&t.steps[2].op, Op::Act { action: TraceAction::Undo, .. }));
        assert!(matches!(&t.steps[3].op, Op::Act { action: TraceAction::Menu { path }, .. } if path == &["File", "Save"]));
        assert_eq!(t.steps[3].result, Res::Err("not_found".into()));
        let text = t.to_jsonl();
        assert!(!text.contains("\"undo\":"), "the engine's undo record is not part of the outcome");
        let back = Trace::from_jsonl(&text).unwrap();
        assert_eq!(back.to_jsonl(), text);
        // wave3/windows: a window operation is recorded without the title the engine filled in, and replays
        for op in [deskhand_core::WindowOp::Move { x: 5, y: 6 }, deskhand_core::WindowOp::Resize { w: 300, h: 200 }, deskhand_core::WindowOp::Close, deskhand_core::WindowOp::Raise] {
            let a = Action::Window { id: "0".into(), title: Some("secret".into()), op };
            let wire: TraceAction = (&a).into();
            assert!(!serde_json::to_string(&wire).unwrap().contains("secret"));
            assert_eq!(serde_json::from_str::<TraceAction>(&serde_json::to_string(&wire).unwrap()).unwrap(), wire);
            assert!(matches!(Action::try_from(&wire).unwrap(), Action::Window { id, title: None, op: o } if id == "0" && o == op));
        }
        assert_eq!(serde_json::to_string(&TraceAction::from(&Action::Window { id: "0".into(), title: None, op: deskhand_core::WindowOp::Move { x: 5, y: 6 } })).unwrap(), r#"{"type":"window","id":"0","op":"move","x":5,"y":6}"#);
        let out_of_range = TraceAction::Window { id: "0".into(), op: deskhand_core::WindowOp::Resize { w: 1, h: 1 } };
        assert!(Action::try_from(&out_of_range).is_err(), "a trace is checked again when it is replayed");
        for a in [Action::Undo, Action::Menu { path: vec!["A".into(), "B".into()] }] {
            let wire: TraceAction = (&a).into();
            assert_eq!(format!("{:?}", Action::try_from(&wire).unwrap()), format!("{a:?}"));
        }
        let rep = replay(&t, &mut engine());
        assert!(rep.identical(), "{:?}", rep.mismatches);
    }

    #[test]
    fn pointer_actions_are_recorded_replayed_and_keep_their_place() {
        use deskhand_core::{Button, Pointer, Spot};
        let click = Action::Pointer(Pointer::Click { at: Spot::Point { x: 4, y: 5 }, button: Button::Right, count: 1 });
        let mut r = Recorder::new(engine());
        r.tree("TextEdit").unwrap();
        r.act("TextEdit", &click).unwrap();
        r.act("TextEdit", &Action::Pointer(Pointer::Scroll { at: Spot::Element(ElementId("0.1".into())), dx: 0, dy: 3, unit: deskhand_core::ScrollUnit::Lines })).unwrap();
        let t = r.into_trace(Header::new("fake", Some("default"), 0));
        let text = t.to_jsonl();
        assert!(text.contains(r#""type":"pointer","kind":"right_click","x":4,"y":5"#), "{text}");
        // it reads back as the same action
        let Op::Act { action, .. } = &t.steps[1].op else { panic!() };
        assert_eq!(Action::try_from(action).map(|a| format!("{a:?}")), Ok(format!("{click:?}")));
        // a trace naming a pointer kind this build does not know is refused rather than guessed at
        let odd = TraceAction::Pointer(deskhand_core::PointerArgs { kind: "tap".into(), x: Some(1), y: Some(1), ..Default::default() });
        assert!(Action::try_from(&odd).is_err());
        // a pointer position is not private text: redaction leaves it
        assert!(t.redacted().to_jsonl().contains(r#""x":4"#));
    }

    // --- anchored pointer targets
    #[test]
    fn an_anchored_pointer_action_is_recorded_as_an_anchor_so_a_replay_measures_it_again() {
        use deskhand_core::{Anchor, Button, Pointer, Spot};
        let click = Action::Pointer(Pointer::Click { at: Spot::Anchor(Anchor::new(ElementId("0.1".into()), 0.72, 0.18, 3).unwrap()), button: Button::Left, count: 1 });
        let wire: TraceAction = (&click).into();
        let text = serde_json::to_string(&wire).unwrap();
        assert_eq!(text, r#"{"type":"pointer","kind":"click","id":"0.1","rx":0.72,"ry":0.18,"margin":3}"#, "the fractions, not a point that was true once");
        let back: TraceAction = serde_json::from_str(&text).unwrap();
        assert_eq!(format!("{:?}", Action::try_from(&back).unwrap()), format!("{click:?}"));
    }

    #[test]
    fn records_calls_results_and_errors() {
        let t = record_session();
        assert_eq!(t.steps.len(), 4);
        assert_eq!(t.steps[2].result, Res::Err("not_found".into()));
        assert!(matches!(&t.steps[1].op, Op::Act { action: TraceAction::AppendText { text, .. }, .. } if text == "hello"));
        assert_eq!(t.steps.iter().map(|s| s.i).collect::<Vec<_>>(), [0, 1, 2, 3]);
    }

    #[test]
    fn jsonl_round_trips_exactly() {
        let t = record_session();
        let text = t.to_jsonl();
        assert_eq!(text.lines().count(), 5);
        assert_eq!(Trace::from_jsonl(&text).unwrap(), t);
    }

    #[test]
    fn a_quit_is_recorded_replayed_and_goes_through_the_file_unchanged() {
        // zoom and quit_app: the action is a bare tag, and the end of the app is what a replay finds again
        let mut rec = Recorder::new(engine());
        rec.tree("TextEdit").unwrap();
        rec.act("TextEdit", &Action::Quit).unwrap();
        assert!(rec.tree("TextEdit").is_err(), "the app is gone");
        let t = rec.into_trace(Header::new("fake", Some("default"), 0));
        assert!(matches!(&t.steps[1].op, Op::Act { action: TraceAction::Quit, .. }));
        assert!(t.to_jsonl().contains(r#""action":{"type":"quit"}"#), "{}", t.to_jsonl());
        assert_eq!(Trace::from_jsonl(&t.to_jsonl()).unwrap(), t);
        let report = replay(&t, &mut engine());
        assert!(report.identical(), "{:?}", report.mismatches);
        assert!(matches!(Action::try_from(&TraceAction::Quit), Ok(Action::Quit)));
    }

    #[test]
    fn replay_on_a_fresh_identical_backend_is_bit_for_bit() {
        let t = record_session();
        let report = replay(&t, &mut engine());
        assert!(report.identical(), "{:?}", report.mismatches);
        assert_eq!(report.steps, 4);
    }

    #[test]
    fn two_recordings_of_the_same_run_are_identical_apart_from_timing() {
        let strip = |t: &Trace| t.steps.iter().map(|s| (s.op.clone(), s.result.clone())).collect::<Vec<_>>();
        assert_eq!(strip(&record_session()), strip(&record_session()));
    }

    #[test]
    fn replay_reports_every_difference_not_just_the_first() {
        let t = record_session();
        let mut other = FakePlatform::new("TextEdit");
        other.corrupt_writes = true; // a backend that behaves differently
        let report = replay(&t, &mut Engine::new(other, Policy::deny(vec![])));
        assert!(!report.identical());
        let steps: Vec<_> = report.mismatches.iter().map(|m| m.step).collect();
        assert!(steps.contains(&1), "the append now fails verification: {steps:?}");
        assert!(steps.contains(&3), "and the final tree differs: {steps:?}");
    }

    #[test]
    fn a_different_app_state_is_caught() {
        let t = record_session();
        let other = Engine::new(FakePlatform::with_tree("TextEdit", Node::new("", "AXApplication")), Policy::deny(vec![]));
        assert!(!replay(&t, &mut { other }).identical());
    }

    #[test]
    fn bad_files_are_rejected_clearly() {
        assert!(Trace::from_jsonl("").unwrap_err().contains("empty"));
        assert!(Trace::from_jsonl("{\"format\":\"other\",\"version\":1,\"backend\":\"x\",\"started_ms\":0}").unwrap_err().contains("not a"));
        let t = record_session().to_jsonl().replace("\"version\":1", "\"version\":99");
        assert!(Trace::from_jsonl(&t).unwrap_err().contains("unsupported trace version"));
        let mut lines: Vec<_> = record_session().to_jsonl().lines().map(String::from).collect();
        lines.swap(1, 2);
        assert!(Trace::from_jsonl(&lines.join("\n")).unwrap_err().contains("index"));
    }
}
