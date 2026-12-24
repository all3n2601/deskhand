//! MCP elicitation for `ask` approvals (R4.2).
//!
//! **Off unless the person turns it on** (`deskhand mcp --elicit-approvals`, `ElicitMode`). It is the weaker approver:
//! the question goes to the agent's own MCP host, so it protects nothing when that host is the agent (or does what
//! the agent says). Off, an `ask` is answered `approval_required` exactly as before.
//!
//! When it is on and a connected MCP client advertises form-mode `elicitation` in its `initialize` capabilities
//! (`"elicitation": {"form": {}}` in `2025-11-25`, or backwards-compatible `"elicitation": {}` in
//! `2025-06-18` / `2025-11-25`; `"elicitation": {"url": {}}` alone does NOT enable form mode),
//! a parked `approval_required` action is sent to the client via `elicitation/create` with a flat
//! primitive JSON Schema (`decision`: `"approve" | "deny"`, optional `reason`: string).
//!
//! Properties preserved from the existing approval flow:
//! - Bound to the exact `approval_id` (and therefore session, app, tool, full arguments, element fingerprint).
//! - Single use (retried once with `approval_id`, which the engine spends before dispatching).
//! - Expiring (checked against `expires_ms` both before sending and after receiving the response).
//! - Audited (`approver.attach`, `approval.request`, `approval.decision` with optional sanitized `reason`,
//!   `approval.used`, `approver.detach` — in daemon mode via the daemon's hash-chained `FileLog`, and in
//!   in-process mode via an optional `AuditSink`).
//! - Authoritative prompt/auth modes preserved: if the daemon runs `--approver prompt` or `--approver auth`,
//!   socket decisions are refused (`prompt_only: true`), so elicitation does not attach and falls back to
//!   returning `approval_required`.
//! - Clients lacking form-mode elicitation (or using `2025-03-26` or stateless `2026-07-28`) keep the
//!   exact existing `approval_required` behavior.
use crate::backend::Backend;
use deskhand_core::{
    sanitize_untrusted, Action, Api, ApprovalNotice, ApprovalView, AuditSink, Base, BatchSummary,
    CapResult, Capability, Check, ErrorCode, Event, EventKind, Metrics, NewEntry, Node, Outcome,
    Plan, RefTable, SettleConfig, SettleReport, TreeRead,
};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Audit client label recorded for MCP elicitation decisions.
pub const ELICITATION_CLIENT: &str = "mcp-elicitation";

/// Maximum length of the optional `reason` string accepted from an elicitation response.
pub const MAX_REASON_CHARS: usize = 200;

/// The most of an approval's summary the elicitation message shows. The engine's summaries are bounded by what they
/// describe (a label cut at 100 characters, typed text at 120, at most 20 file names), and the part that matters most
/// is often at the END (the self-heal warning that the element moved, the list of files an upload hands over), so a
/// longer one loses its middle, never its start or its end.
pub const MAX_SUMMARY_CHARS: usize = 4000;

/// `s` as one clean line (`sanitize_untrusted`), and when it is longer than `max` characters, its start and its end
/// with the middle replaced by a note of how much was left out.
pub fn cut_middle(s: &str, max: usize) -> String {
    let clean = sanitize_untrusted(s, usize::MAX);
    let n = clean.chars().count();
    if n <= max { return clean; }
    let keep = max.saturating_sub(40);
    let (head, tail) = (keep / 2, keep - keep / 2);
    let start: String = clean.chars().take(head).collect();
    let end: String = clean.chars().skip(n - tail).collect();
    format!("{start} [... {} characters left out ...] {end}", n - head - tail)
}

/// What `Backend::elicit_approval` returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElicitResolution {
    /// The user approved this exact `notice.id` and the decision was recorded.
    /// Retry the exact action once with `approval_id = notice.id`.
    Approved,
    /// The user denied, declined, cancelled, or answered with an invalid response (recorded as denied).
    Denied(String),
    /// The approval lapsed before the user answered (never approved).
    Expired(String),
    /// Elicitation is unavailable or refused by daemon policy; fall back to `approval_required`.
    Fallback,
}

/// Configuration derived from the negotiated MCP protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElicitConfig {
    /// `2025-11-25` defines explicit `"mode": "form"`; `2025-06-18` omits `"mode"`.
    pub include_mode_field: bool,
}

/// Parsed outcome of a client's response to `elicitation/create`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElicitOutcome {
    Approve { reason: Option<String> },
    Deny { reason: Option<String> },
    Declined,
    Cancelled,
    /// The approval lapsed (its expiry passed while waiting for the answer): nothing is decided.
    Expired,
    /// The client cancelled the `tools/call` this elicitation is part of (`notifications/cancelled`).
    OuterCancelled,
    Invalid(String),
}

/// How `serve_stdio_eliciting` gets approvals answered. The default is `Off`.
pub enum ElicitMode {
    /// Never elicit: an `ask` is answered `approval_required` (refused in-process, where nobody else can approve).
    Off,
    /// In-process `deskhand mcp`: the client's answer is applied to the local engine, each decision written to this
    /// audit log first (no record, no decision). There is no in-process elicitation without an audit log.
    Local(Box<dyn AuditSink>),
    /// `deskhand mcp --daemon`: the answer goes to the daemon over a separate approver connection scoped to this
    /// agent's session; the daemon writes the record.
    Remote(Box<dyn ApprovalDecider>),
}

/// One line read from the client, or why there are no more.
#[derive(Debug)]
pub enum Incoming {
    Line(String),
    /// A line that is not UTF-8.
    BadUtf8,
    /// A line longer than the cap. Its rest was dropped up to its newline, and reading goes on (as in `serve_stdio`).
    Oversize,
    Eof,
    Error(String),
}

/// 128 random bits from the operating system, as hex, for one elicitation's request id.
fn request_nonce() -> Option<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).ok()?;
    Some(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Read `input` line by line on a thread of its own, through the bounded reader (`read_bounded_line`, each line at
/// most `max_line` bytes), so the server can stop waiting for an answer (a deadline) without a read that blocks
/// forever. A longer line is reported as `Oversize` and dropped up to its newline (`discard_line`, at most
/// `max_discard` bytes; a line that never ends is an `Error` and the end of reading), exactly as `serve_stdio`
/// treats one. The channel is bounded, so a client that floods the server is held back by the pipe, not by memory.
pub fn spawn_reader(input: impl Read + Send + 'static, max_line: usize, max_discard: u64) -> Receiver<Incoming> {
    let (tx, rx) = sync_channel(16);
    std::thread::spawn(move || {
        let mut r = std::io::BufReader::new(input);
        loop {
            let item = match deskhand_rpc::read_bounded_line(&mut r, max_line) {
                Ok(None) => Incoming::Eof,
                Ok(Some(buf)) => String::from_utf8(buf).map_or(Incoming::BadUtf8, Incoming::Line),
                Err(deskhand_rpc::LineError::Oversize { .. }) => match deskhand_rpc::discard_line(&mut r, max_discard) {
                    Ok(_) => Incoming::Oversize,
                    Err(e) => {
                        // the line never ended: say it was too long, then stop reading
                        let _ = tx.send(Incoming::Oversize);
                        Incoming::Error(e.to_string())
                    }
                },
                Err(deskhand_rpc::LineError::Io(e)) => Incoming::Error(e.to_string()),
            };
            let last = matches!(item, Incoming::Eof | Incoming::Error(_));
            if tx.send(item).is_err() || last { return; }
        }
    });
    rx
}

/// Return true if `params.capabilities.elicitation` advertises form-mode elicitation under a
/// protocol version that supports it (`2025-06-18` or `2025-11-25`).
///
/// Per MCP `2025-11-25`: an empty object `{}` is backwards-compatible shorthand for form mode;
/// explicit `{"form": {}}` enables form mode; `{"url": {}}` alone does NOT enable form mode.
pub fn client_supports_form(params: &Value, negotiated_version: &str) -> bool {
    if !matches!(negotiated_version, "2025-11-25" | "2025-06-18") {
        return false;
    }
    let Some(elicit) = params
        .get("capabilities")
        .and_then(|c| c.get("elicitation"))
        .and_then(Value::as_object)
    else {
        return false;
    };
    elicit.is_empty() || elicit.get("form").is_some_and(Value::is_object)
}

/// Build an MCP `elicitation/create` JSON-RPC 2.0 request for a parked approval.
///
/// Untrusted fields (`notice.id`, `notice.summary`) are sanitized (control/bidi/zero-width chars
/// stripped, line breaks collapsed) before inclusion in `message`; a very long summary loses its middle
/// (`cut_middle`), never its end.
pub fn build_request(req_id: &Value, notice: &ApprovalNotice, now_ms: u64, cfg: ElicitConfig) -> Value {
    let id = sanitize_untrusted(&notice.id, 40);
    let summary = cut_middle(&notice.summary, MAX_SUMMARY_CHARS);
    let left_secs = notice.expires_ms.saturating_sub(now_ms).div_ceil(1000);
    let message = format!(
        "deskhand approval {id}: {summary} (lapses in {left_secs} s). Approve to run this exact action once, or deny."
    );
    let mut params = json!({
        "message": message,
        "requestedSchema": {
            "type": "object",
            "properties": {
                "decision": {
                    "type": "string",
                    "title": "Decision",
                    "description": "Approve this exact action once, or deny it",
                    "enum": ["approve", "deny"]
                },
                "reason": {
                    "type": "string",
                    "title": "Reason (optional)",
                    "description": "Optional note recorded in the audit log",
                    "maxLength": MAX_REASON_CHARS
                }
            },
            "required": ["decision"]
        }
    });
    if cfg.include_mode_field {
        params["mode"] = json!("form");
    }
    json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "method": "elicitation/create",
        "params": params
    })
}

/// Strictly parse and validate a client's response to `elicitation/create`.
/// Anything unexpected fails closed (`Invalid`), never approving.
pub fn parse_response(msg: &Value) -> ElicitOutcome {
    if let Some(e) = msg.get("error") {
        let m = e
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("elicitation error");
        return ElicitOutcome::Invalid(sanitize_untrusted(m, 120));
    }
    let Some(result) = msg.get("result").and_then(Value::as_object) else {
        return ElicitOutcome::Invalid("missing result object".into());
    };
    match result.get("action").and_then(Value::as_str) {
        Some("decline") => ElicitOutcome::Declined,
        Some("cancel") => ElicitOutcome::Cancelled,
        Some("accept") => {
            let Some(content) = result.get("content").and_then(Value::as_object) else {
                return ElicitOutcome::Invalid("accept missing content object".into());
            };
            let decision = match content.get("decision").and_then(Value::as_str) {
                Some("approve") => true,
                Some("deny") => false,
                other => {
                    return ElicitOutcome::Invalid(format!(
                        "invalid decision {:?} (expected \"approve\" or \"deny\")",
                        other
                    ));
                }
            };
            let reason = match content.get("reason") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let clean = sanitize_untrusted(s, MAX_REASON_CHARS);
                    (!clean.is_empty()).then_some(clean)
                }
                Some(_) => {
                    return ElicitOutcome::Invalid("reason must be a string".into());
                }
            };
            if decision {
                ElicitOutcome::Approve { reason }
            } else {
                ElicitOutcome::Deny { reason }
            }
        }
        other => ElicitOutcome::Invalid(format!(
            "invalid action {:?} (expected \"accept\", \"decline\", or \"cancel\")",
            other
        )),
    }
}

/// Separate approval decision channel used by daemon-backed MCP elicitation.
pub trait ApprovalDecider {
    /// Attach as an approver (`client=mcp-elicitation`). Returns `Ok(true)` if ready,
    /// `Ok(false)` if the daemon is in prompt/auth-only mode (fall back to `approval_required`).
    fn attach(&mut self) -> Result<bool, ErrorCode>;
    fn decide(&mut self, id: &str, approve: bool, reason: Option<&str>) -> Result<ApprovalView, ErrorCode>;
    fn detach(&mut self) {}
}

/// Opens a dedicated bare socket connection (`Client::connect_bare`) to the daemon for elicitation
/// decisions, leaving the agent's session connection unable to call `approvals.*`.
///
/// The connection is an approver for the agent's own session only (`session`: its id, from the agent's connection):
/// the daemon parks that session's `ask` and no other's, and this connection cannot list or decide another session's
/// requests. If the agent's connection is replaced (a daemon restart), the new session has no approver here and its
/// `ask` is refused at once: it fails closed.
pub struct RemoteDecider {
    socket: PathBuf,
    session: String,
    client: Option<deskhand_rpc::Client>,
}

impl RemoteDecider {
    pub fn new(socket: PathBuf, session: String) -> Self {
        Self { socket, session, client: None }
    }
}

impl ApprovalDecider for RemoteDecider {
    fn attach(&mut self) -> Result<bool, ErrorCode> {
        let mut c = deskhand_rpc::Client::connect_bare(&self.socket)?;
        let (_list, prompt_only) = c.approvals_list_for(None, false, ELICITATION_CLIENT, Some(&self.session))?;
        if prompt_only {
            // Daemon runs --approver prompt or --approver auth: leave decisions strictly to it.
            drop(c);
            return Ok(false);
        }
        self.client = Some(c);
        Ok(true)
    }

    fn decide(&mut self, id: &str, approve: bool, reason: Option<&str>) -> Result<ApprovalView, ErrorCode> {
        let c = self.client.as_mut().ok_or(ErrorCode::Unavailable)?;
        c.approvals_decide_with_reason(id, approve, ELICITATION_CLIENT, reason)
    }

    fn detach(&mut self) {
        self.client.take();
    }
}

fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Wraps a `Backend` with the stdio stream so `tools::call` can send `elicitation/create`
/// requests and receive the user's decision mid-`tools/call` when the client supports form mode.
pub struct Eliciting<'a, B, W> {
    inner: &'a mut B,
    rx: Receiver<Incoming>,
    output: W,
    decider: Option<Box<dyn ApprovalDecider>>,
    audit: Option<Box<dyn AuditSink>>,
    active: bool,
    local_attached: bool,
    include_mode_field: bool,
    next_req_id: u64,
    audit_session: String,
    /// The id of the `tools/call` being answered (an elicitation is part of it).
    outer_id: Option<Value>,
    /// The client cancelled that `tools/call` while it waited: its reply is not sent.
    outer_cancelled: bool,
    /// The end of the input (or a read error) seen while waiting for an answer, for the main loop.
    stashed: Option<Incoming>,
}

impl<'a, B: Backend, W: Write> Eliciting<'a, B, W> {
    pub fn new(
        inner: &'a mut B,
        rx: Receiver<Incoming>,
        output: W,
        decider: Option<Box<dyn ApprovalDecider>>,
        audit: Option<Box<dyn AuditSink>>,
    ) -> Self {
        Self {
            inner,
            rx,
            output,
            decider,
            audit,
            active: false,
            local_attached: false,
            include_mode_field: false,
            next_req_id: 1,
            audit_session: "mcp-local".to_string(),
            outer_id: None,
            outer_cancelled: false,
            stashed: None,
        }
    }

    /// The next thing from the client: what a wait for an answer set aside first.
    /// The backend this session wraps: `serve_stdio_eliciting_with`'s `before` hook runs on it between requests.
    pub fn backend(&mut self) -> &mut B { self.inner }

    pub fn next_incoming(&mut self) -> Incoming {
        if let Some(i) = self.stashed.take() { return i; }
        self.rx.recv().unwrap_or(Incoming::Eof)
    }

    /// Write one message to the client.
    pub fn send(&mut self, v: &Value) -> std::io::Result<()> {
        writeln!(self.output, "{v}")?;
        self.output.flush()
    }

    /// A request is about to be handled; `id` is its id when it is a `tools/call` (whose cancellation ends a wait).
    pub fn begin_request(&mut self, id: Option<Value>) {
        self.outer_id = id;
        self.outer_cancelled = false;
    }

    /// The request is handled: whether the client cancelled it meanwhile (then it gets no reply).
    pub fn end_request(&mut self) -> bool {
        self.outer_id = None;
        std::mem::take(&mut self.outer_cancelled)
    }

    fn write_audit(&mut self, event: &str, detail: Option<String>, result: &str) -> Result<(), ErrorCode> {
        let Some(sink) = self.audit.as_mut() else { return Ok(()); };
        sink.append(NewEntry {
            ts_ms: self.inner.now_ms(),
            session: self.audit_session.clone(),
            event: event.to_string(),
            app: None,
            detail,
            result: result.to_string(),
        })?;
        Ok(())
    }

    /// Inspect an `initialize` request and its negotiated response; activate elicitation only if
    /// the client advertised form-mode capability and the backend/daemon permits it.
    pub fn maybe_enable(&mut self, init_params: &Value, negotiated_version: &str) {
        if self.active || !client_supports_form(init_params, negotiated_version) {
            return;
        }
        self.include_mode_field = negotiated_version == "2025-11-25";
        if let Some(d) = self.decider.as_mut() {
            match d.attach() {
                Ok(true) => self.active = true,
                Ok(false) => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "note: daemon uses --approver prompt/auth; MCP elicitation will fall back to approval_required"
                    );
                }
                Err(code) => {
                    let _ = writeln!(
                        std::io::stderr(),
                        "note: could not attach MCP elicitation approver ({code}); falling back to approval_required"
                    );
                }
            }
            return;
        }
        // In-process backend: fail closed if an audit sink was configured and refuses the attach entry.
        if self.write_audit("approver.attach", Some(format!("client={ELICITATION_CLIENT}")), "ok").is_err() {
            let _ = writeln!(
                std::io::stderr(),
                "note: audit log refused approver.attach; MCP elicitation stays disabled"
            );
            return;
        }
        if self.inner.enable_elicitation_approver().is_ok() {
            self.active = true;
            self.local_attached = true;
        }
    }

    /// Wait for the answer to elicitation `req_id` until `deadline` (the approval's expiry). Only a response whose id is
    /// exactly `req_id` is an answer: a late one to an earlier elicitation is dropped. A cancellation of this
    /// elicitation, or of the `tools/call` it is part of, ends the wait; so does the end of the input. Any other
    /// request meanwhile is answered busy.
    fn read_response(&mut self, req_id: &Value, deadline: Instant) -> ElicitOutcome {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() { return ElicitOutcome::Expired; }
            let line = match self.rx.recv_timeout(left) {
                Ok(Incoming::Line(l)) => l,
                Ok(Incoming::BadUtf8) => return ElicitOutcome::Invalid("a line that is not UTF-8 while awaiting elicitation response".into()),
                // as `serve_stdio` does: answered, dropped, and the wait goes on (it is no answer to this request)
                Ok(Incoming::Oversize) => {
                    let _ = self.send(&json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32600, "message": "request too large"}}));
                    continue;
                }
                Err(RecvTimeoutError::Timeout) => return ElicitOutcome::Expired,
                Err(RecvTimeoutError::Disconnected) => {
                    self.stashed = Some(Incoming::Eof);
                    return ElicitOutcome::Invalid("client closed connection before answering elicitation".into());
                }
                Ok(end) => {
                    let why = match &end {
                        Incoming::Error(e) => format!("read error: {e}"),
                        _ => "client closed connection before answering elicitation".to_string(),
                    };
                    self.stashed = Some(end);
                    return ElicitOutcome::Invalid(why);
                }
            };
            if line.trim().is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                return ElicitOutcome::Invalid("malformed JSON while awaiting elicitation response".into());
            };
            let Some(obj) = msg.as_object() else {
                continue;
            };
            if obj.get("id") == Some(req_id) && obj.get("method").is_none() {
                return parse_response(&msg);
            }
            if let Some(method) = obj.get("method").and_then(Value::as_str) {
                if method == "notifications/cancelled" {
                    let cancelled = obj.get("params").and_then(|p| p.get("requestId"));
                    if cancelled == Some(req_id) {
                        return ElicitOutcome::Cancelled;
                    }
                    if cancelled.is_some() && cancelled == self.outer_id.as_ref() {
                        self.outer_cancelled = true;
                        return ElicitOutcome::OuterCancelled;
                    }
                    continue;
                }
                if let Some(other_id) = obj.get("id") {
                    let busy = json!({
                        "jsonrpc": "2.0",
                        "id": other_id,
                        "error": {"code": -32000, "message": "busy waiting for elicitation response"}
                    });
                    let _ = self.send(&busy);
                }
            }
            // a response to anything else (an earlier elicitation answered late): not an answer to this one
        }
    }

    /// Tell the client the server no longer waits for elicitation `req_id` (it may close its dialog).
    fn withdraw(&mut self, req_id: &Value, reason: &str) {
        let _ = self.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {"requestId": req_id, "reason": reason}
        }));
    }

    fn apply_decision(&mut self, id: &str, approve: bool, reason: Option<&str>) -> Result<ApprovalView, ErrorCode> {
        if let Some(d) = self.decider.as_mut() {
            // Daemon's Hub writes the audit entry before applying the decision.
            return d.decide(id, approve, reason);
        }
        // In-process mode: write the audit entry BEFORE applying the decision (fail closed).
        let verdict = if approve { "approved" } else { "denied" };
        let mut detail = format!("id={id} by {ELICITATION_CLIENT} (client {ELICITATION_CLIENT})");
        if let Some(r) = deskhand_core::approval_reason_field(reason) {
            detail.push_str(&r);
        }
        self.write_audit("approval.decision", Some(detail), verdict)?;
        let res = self.inner.decide_elicitation(id, approve);
        if let Err(code) = res {
            let _ = self.write_audit("approval.decision", Some(format!("id={id} not applied")), code.as_str());
        }
        res
    }
}

impl<B, W> Drop for Eliciting<'_, B, W> {
    fn drop(&mut self) {
        if let Some(d) = self.decider.as_mut() {
            d.detach();
        }
        if self.local_attached {
            if let Some(sink) = self.audit.as_mut() {
                let _ = sink.append(NewEntry {
                    ts_ms: system_now_ms(),
                    session: self.audit_session.clone(),
                    event: "approver.detach".to_string(),
                    app: None,
                    detail: Some(format!("client={ELICITATION_CLIENT}")),
                    result: "ok".to_string(),
                });
            }
        }
    }
}

impl<B: Backend, W> Api for Eliciting<'_, B, W> {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { self.inner.tree(app) }
    fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, ErrorCode> { self.inner.tree_view(app, menus) }
    fn tree_read(&mut self, app: &str, menus: bool, since: Option<Base>) -> Result<TreeRead, ErrorCode> { self.inner.tree_read(app, menus, since) }
    fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> { self.inner.act(app, action) }
    fn act_settled(&mut self, app: &str, action: &Action, cfg: &SettleConfig) -> Result<(Outcome, SettleReport), ErrorCode> { self.inner.act_settled(app, action, cfg) }
    fn settle(&mut self, app: &str, cfg: &SettleConfig) -> Result<SettleReport, ErrorCode> { self.inner.settle(app, cfg) }
    fn plan(&mut self, app: &str, action: &Action) -> Result<Plan, ErrorCode> { self.inner.plan(app, action) }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { self.inner.diagnostics() }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { self.inner.metrics() }
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { self.inner.apps() }
    fn app_infos(&mut self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> { self.inner.app_infos() }
    fn session_was_reset(&self) -> bool { self.inner.session_was_reset() }
    fn resume(&mut self) -> Result<(), ErrorCode> { self.inner.resume() }
    fn error_detail(&mut self) -> Option<String> { self.inner.error_detail() }
    fn set_approval_id(&mut self, id: Option<String>) { self.inner.set_approval_id(id) }
    fn approval_notice(&mut self) -> Option<ApprovalNotice> { self.inner.approval_notice() }
    fn batch_begin(&mut self, planned: usize, rollback: bool) -> Result<(), ErrorCode> { self.inner.batch_begin(planned, rollback) }
    fn batch_end(&mut self, summary: &BatchSummary) -> Result<(), ErrorCode> { self.inner.batch_end(summary) }
    fn capability(&mut self, req: &Capability) -> Result<CapResult, ErrorCode> { self.inner.capability(req) }
}

impl<B: Backend, W: Write> Backend for Eliciting<'_, B, W> {
    fn watch(&mut self, app: &str, kinds: Option<Vec<EventKind>>, max: usize, window: std::time::Duration) -> Result<Vec<Event>, ErrorCode> {
        self.inner.watch(app, kinds, max, window)
    }
    fn refs(&mut self) -> &mut RefTable { self.inner.refs() }
    fn instructions(&self) -> &'static str { self.inner.instructions() }
    fn tool_list(&self) -> Value { self.inner.tool_list() }
    // R7.6 window leases: the wrapper must hand these on, or with elicitation on a daemon's leases would read as absent
    fn window_lease(&mut self, app: &str, window: &str, take: bool) -> Option<Result<Option<deskhand_core::LeasedWindow>, ErrorCode>> {
        self.inner.window_lease(app, window, take)
    }
    fn lease_views(&mut self, app: &str) -> Option<(Option<String>, Vec<deskhand_core::LeaseView>)> { self.inner.lease_views(app) }
    fn refused_by_person(&mut self) -> bool { self.inner.refused_by_person() }
    fn now_ms(&self) -> u64 { self.inner.now_ms() }
    fn elicitation_active(&self) -> bool { self.active }

    fn elicit_approval(&mut self, notice: &ApprovalNotice) -> ElicitResolution {
        if !self.active {
            return ElicitResolution::Fallback;
        }
        let id = sanitize_untrusted(&notice.id, 40);
        let now_before = self.inner.now_ms();
        if now_before >= notice.expires_ms {
            return ElicitResolution::Expired(format!(
                "error: approval_expired: approval {id} lapsed before it could be asked via MCP elicitation. Nothing was done"
            ));
        }
        if self.decider.is_none() {
            let _ = self.write_audit("approval.request", Some(format!("id={id} via {ELICITATION_CLIENT}")), "ok");
        }
        // an id the client cannot guess: an answer sent ahead of the question (pipelined behind the
        // tools/call) cannot match it. No random numbers: no elicitation, the approval goes the usual way
        let Some(nonce) = request_nonce() else {
            return ElicitResolution::Fallback;
        };
        let req_id = json!(format!("deskhand-elicit-{}-{nonce}", self.next_req_id));
        self.next_req_id += 1;
        let req = build_request(
            &req_id,
            notice,
            now_before,
            ElicitConfig { include_mode_field: self.include_mode_field },
        );
        if self.send(&req).is_err() {
            return ElicitResolution::Fallback;
        }
        // wait no longer than the approval lives: past its expiry no answer can count
        let deadline = Instant::now() + Duration::from_millis(notice.expires_ms.saturating_sub(now_before));
        let outcome = self.read_response(&req_id, deadline);
        match outcome {
            ElicitOutcome::Expired => self.withdraw(&req_id, "the approval lapsed"),
            ElicitOutcome::OuterCancelled => self.withdraw(&req_id, "the tool call was cancelled"),
            _ => {}
        }
        let now_after = self.inner.now_ms();
        if now_after >= notice.expires_ms {
            return ElicitResolution::Expired(format!(
                "error: approval_expired: approval {id} lapsed before the MCP elicitation response arrived. Nothing was done"
            ));
        }
        let (approve, reason, label) = match outcome {
            ElicitOutcome::Approve { reason } => (true, reason, "approved"),
            ElicitOutcome::Deny { reason } => (false, reason, "denied"),
            ElicitOutcome::Declined => (false, Some("elicitation declined".into()), "declined"),
            ElicitOutcome::Cancelled => (false, Some("elicitation cancelled".into()), "cancelled"),
            ElicitOutcome::OuterCancelled => (false, Some("tool call cancelled".into()), "cancelled"),
            ElicitOutcome::Invalid(why) => (false, Some(format!("invalid elicitation response: {why}")), "invalid response"),
            ElicitOutcome::Expired => {
                return ElicitResolution::Expired(format!(
                    "error: approval_expired: approval {id} lapsed. Nothing was done"
                ));
            }
        };
        match self.apply_decision(&notice.id, approve, reason.as_deref()) {
            Ok(_) if approve => ElicitResolution::Approved,
            Ok(_) => {
                let why_note = reason
                    .as_deref()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                ElicitResolution::Denied(format!(
                    "error: approval_denied: approval {id} was not approved via MCP elicitation: {label}{why_note}. Nothing was done. Do not retry it and do not look for another way to do it"
                ))
            }
            Err(ErrorCode::ApprovalExpired) => ElicitResolution::Expired(format!(
                "error: approval_expired: approval {id} lapsed before the decision was applied. Nothing was done"
            )),
            Err(ErrorCode::PolicyBlocked) => ElicitResolution::Fallback,
            Err(code) => ElicitResolution::Denied(format!(
                "error: approval_denied: could not record MCP elicitation decision for {id} ({code}). Nothing was done"
            )),
        }
    }

    fn note_elicitation_used(&mut self, id: &str, ok: bool) {
        if self.decider.is_none() {
            let clean = sanitize_untrusted(id, 40);
            let _ = self.write_audit("approval.used", Some(format!("id={clean}")), if ok { "ok" } else { "error" });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_detection_matches_mcp_2025_06_18_and_2025_11_25_rules() {
        assert!(client_supports_form(&json!({"capabilities": {"elicitation": {"form": {}}}}), "2025-11-25"));
        assert!(client_supports_form(&json!({"capabilities": {"elicitation": {"form": {}, "url": {}}}}), "2025-11-25"));
        assert!(client_supports_form(&json!({"capabilities": {"elicitation": {}}}), "2025-11-25"));
        assert!(client_supports_form(&json!({"capabilities": {"elicitation": {}}}), "2025-06-18"));
        // URL-only must NOT enable form mode
        assert!(!client_supports_form(&json!({"capabilities": {"elicitation": {"url": {}}}}), "2025-11-25"));
        // Pre-elicitation version and missing capability must stay off
        assert!(!client_supports_form(&json!({"capabilities": {"elicitation": {}}}), "2025-03-26"));
        assert!(!client_supports_form(&json!({"capabilities": {}}), "2025-11-25"));
        assert!(!client_supports_form(&json!({"capabilities": {"elicitation": true}}), "2025-11-25"));
    }

    #[test]
    fn request_sanitizes_untrusted_text_and_respects_protocol_mode_field() {
        let notice = ApprovalNotice {
            id: "ap-1-abc\n".into(),
            summary: "press AXButton \"Send\u{202e}\nFAKE\"".into(),
            expires_ms: 120_000,
            expires_in_ms: 60_000,
        };
        let req = build_request(&json!("e1"), &notice, 60_000, ElicitConfig { include_mode_field: true });
        assert_eq!(req["method"], "elicitation/create");
        assert_eq!(req["params"]["mode"], "form");
        let msg = req["params"]["message"].as_str().unwrap();
        assert!(msg.contains("ap-1-abc") && msg.contains("lapses in 60 s"), "{msg}");
        assert!(!msg.contains('\n') && !msg.contains('\u{202e}'), "{msg:?}");
        assert_eq!(req["params"]["requestedSchema"]["properties"]["decision"]["enum"], json!(["approve", "deny"]));
        assert_eq!(req["params"]["requestedSchema"]["required"], json!(["decision"]));

        let legacy = build_request(&json!("e2"), &notice, 60_000, ElicitConfig { include_mode_field: false });
        assert!(legacy["params"].get("mode").is_none(), "2025-06-18 omits mode");
    }

    #[test]
    fn response_parser_fails_closed_on_anything_invalid() {
        assert_eq!(
            parse_response(&json!({"result": {"action": "accept", "content": {"decision": "approve", "reason": "ok\n\u{202e}!"}}})),
            ElicitOutcome::Approve { reason: Some("ok !".into()) }
        );
        assert_eq!(
            parse_response(&json!({"result": {"action": "accept", "content": {"decision": "deny"}}})),
            ElicitOutcome::Deny { reason: None }
        );
        assert_eq!(parse_response(&json!({"result": {"action": "decline"}})), ElicitOutcome::Declined);
        assert_eq!(parse_response(&json!({"result": {"action": "cancel"}})), ElicitOutcome::Cancelled);
        for bad in [
            json!({}),
            json!({"error": {"code": -32601, "message": "not supported"}}),
            json!({"result": {"action": "maybe"}}),
            json!({"result": {"action": "accept"}}),
            json!({"result": {"action": "accept", "content": {"decision": "yes"}}}),
            json!({"result": {"action": "accept", "content": {"decision": "approve", "reason": 42}}}),
        ] {
            assert!(matches!(parse_response(&bad), ElicitOutcome::Invalid(_)), "{bad}");
        }
    }

    #[test]
    fn the_end_of_a_long_summary_reaches_the_person() {
        // mutation check: cap the summary from the start again (`sanitize_untrusted(&notice.summary, 300)`) and the
        // self-heal warning at the end is cut off
        use deskhand_core::approvals::{describe_for_person, node_label, Ctx};
        let label = node_label(&deskhand_core::Node::new("0.1", "AXTextArea").with_title("L".repeat(100)));
        let typed = "t".repeat(200);
        let labels = [Some(label)];
        let summary = describe_for_person(
            "Mail",
            &Action::AppendText(deskhand_core::ElementId("0.1".into()), typed),
            &Ctx { labels: &labels, healed_from: Some("0.9"), ..Default::default() },
        );
        assert!(summary.chars().count() > 300, "the case the review named: {}", summary.chars().count());
        let notice = ApprovalNotice { id: "ap-1-x".into(), summary, expires_ms: 120_000, expires_in_ms: 60_000 };
        let msg = build_request(&json!("e1"), &notice, 60_000, ElicitConfig { include_mode_field: true })["params"]["message"]
            .as_str().unwrap().to_string();
        assert!(msg.contains("which has moved: this is the element that is there now]"), "{msg}");
        assert!(msg.contains(&"L".repeat(100)) && msg.contains("append 200 characters"), "{msg}");

        // longer than any summary should be: the start and the end stay, the middle goes, and says so
        let files: Vec<String> = (0..20).map(|i| format!("/Users/x/{}/file-{i}.pdf", "d".repeat(300))).collect();
        let huge = format!("choose these 20 files in a file field: {}", files.join(", "));
        let cut = cut_middle(&huge, MAX_SUMMARY_CHARS);
        assert!(cut.chars().count() <= MAX_SUMMARY_CHARS, "{}", cut.chars().count());
        assert!(cut.starts_with("choose these 20 files") && cut.ends_with("file-19.pdf"), "{cut}");
        assert!(cut.contains("characters left out"), "{cut}");
        assert_eq!(cut_middle("short", MAX_SUMMARY_CHARS), "short");
    }

    #[test]
    fn the_reader_caps_a_line_resyncs_and_keeps_a_last_line_without_newline() {
        let rx = spawn_reader(std::io::Cursor::new(b"one\n\xff\ntwo".to_vec()), 16, 1 << 20);
        assert!(matches!(rx.recv().unwrap(), Incoming::Line(l) if l == "one"));
        assert!(matches!(rx.recv().unwrap(), Incoming::BadUtf8));
        assert!(matches!(rx.recv().unwrap(), Incoming::Line(l) if l == "two"));
        assert!(matches!(rx.recv().unwrap(), Incoming::Eof));
        // exactly the cap is a line; one byte more is not: it is dropped to its newline and reading goes on
        let rx = spawn_reader(std::io::Cursor::new(format!("{}\n{}\nnext\n", "a".repeat(16), "b".repeat(40)).into_bytes()), 16, 1 << 20);
        assert!(matches!(rx.recv().unwrap(), Incoming::Line(l) if l.len() == 16));
        assert!(matches!(rx.recv().unwrap(), Incoming::Oversize));
        assert!(matches!(rx.recv().unwrap(), Incoming::Line(l) if l == "next"), "nothing of the long line is read as a message");
        assert!(matches!(rx.recv().unwrap(), Incoming::Eof));
        // a line that never ends is too long and then the end of reading
        let rx = spawn_reader(std::io::Cursor::new(vec![b'c'; 200]), 16, 64);
        assert!(matches!(rx.recv().unwrap(), Incoming::Oversize));
        assert!(matches!(rx.recv().unwrap(), Incoming::Error(_)));
        assert!(rx.recv().is_err());
    }
}
