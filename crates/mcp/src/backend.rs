use crate::tools::{self, ToolResult};
use deskhand_core::{
    Action, Api, Base, CapResult, Capability, Check, Engine, ErrorCode, Event, EventKind, EventSink, Metrics, Node, Outcome, Platform, RefTable, SettleConfig, SettleReport, TreeRead,
};
use serde_json::Value;
use deskhand_rpc::Client;
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the MCP tools need: the native `Api`, plus a bounded wait for change events.
pub trait Backend: Api {
    /// Collect events for `app` until `max` arrive or `window` passes, whichever is first.
    fn watch(&mut self, app: &str, kinds: Option<Vec<EventKind>>, max: usize, window: Duration)
        -> Result<Vec<Event>, ErrorCode>;

    /// The short names (`e12`) this session has given to elements it printed; see `deskhand_core::RefTable`.
    fn refs(&mut self) -> &mut RefTable;

    /// What the server tells the model about how to use its tools.
    fn instructions(&self) -> &'static str { crate::protocol::INSTRUCTIONS }

    /// The tools this server advertises.
    fn tool_list(&self) -> Value { tools::with_data_note(tools::list()) }

    /// R7.6: take (`take`) or let go of the lease on one window of `app`, by the id `list_windows` gave. Answers the window as the
    /// daemon resolved it (a take only). `None`: this backend has no sessions, so nothing to lease (in-process).
    fn window_lease(&mut self, _app: &str, _window: &str, _take: bool) -> Option<Result<Option<deskhand_core::LeasedWindow>, ErrorCode>> { None }

    /// R7.6: the leases on `app` and this session's own id, for `list_windows` to say who holds what. `None`: nothing to say
    /// (in-process, or a daemon too old to list leases).
    fn lease_views(&mut self, _app: &str) -> Option<(Option<String>, Vec<deskhand_core::LeaseView>)> { None }

    /// R7.6: the last failed call was refused because the person took the app or a window of it back, as the daemon says in a field of
    /// its own (never from the words of the detail). Read right after the failed call. In-process there is no person's hold.
    fn refused_by_person(&mut self) -> bool { false }

    /// Run a tool. `None` means no such tool.
    fn tool_call(&mut self, name: &str, arguments: &Value) -> Option<ToolResult> where Self: Sized {
        tools::call(self, name, arguments)
    }

    /// Current wall-clock time in ms matching `ApprovalNotice::expires_ms`.
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    /// Whether MCP elicitation is active for this session.
    fn elicitation_active(&self) -> bool { false }

    /// Mark the in-process backend as having an elicitation approver connected.
    fn enable_elicitation_approver(&mut self) -> Result<(), ErrorCode> { Err(ErrorCode::Unsupported) }

    /// Apply a decision from MCP elicitation to an in-process backend.
    fn decide_elicitation(&mut self, _id: &str, _approve: bool) -> Result<deskhand_core::ApprovalView, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    /// Ask the connected MCP client to approve or deny a parked action.
    fn elicit_approval(&mut self, _notice: &deskhand_core::ApprovalNotice) -> crate::elicitation::ElicitResolution {
        crate::elicitation::ElicitResolution::Fallback
    }

    /// Record that an elicitation-approved action completed its single retry.
    fn note_elicitation_used(&mut self, _id: &str, _ok: bool) {}
}

/// In-process backend: an `Engine` with no daemon (so no sessions, leases or audit log).
pub struct Local<P: Platform>(pub Engine<P>);

impl<P: Platform> Api for Local<P> {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { self.0.tree(app) }
    fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, ErrorCode> { self.0.tree_view(app, menus) }
    fn tree_read(&mut self, app: &str, menus: bool, since: Option<Base>) -> Result<TreeRead, ErrorCode> { self.0.tree_read(app, menus, since) }
    fn act(&mut self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.0.act(app, a) }
    fn plan(&mut self, app: &str, a: &Action) -> Result<deskhand_core::Plan, ErrorCode> { self.0.plan(app, a) }
    fn act_settled(&mut self, app: &str, a: &Action, cfg: &SettleConfig) -> Result<(Outcome, SettleReport), ErrorCode> { self.0.act_settled(app, a, cfg) }
    fn settle(&mut self, app: &str, cfg: &SettleConfig) -> Result<SettleReport, ErrorCode> { self.0.settle(app, cfg) }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { Ok(self.0.diagnostics_now()) }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { Ok(self.0.metrics_now()) }
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { self.0.apps() }
    fn app_infos(&mut self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> { self.0.app_infos() }
    fn capability(&mut self, r: &Capability) -> Result<CapResult, ErrorCode> { self.0.capability(r) }
    fn resume(&mut self) -> Result<(), ErrorCode> { self.0.resume(); Ok(()) }
    fn error_detail(&mut self) -> Option<String> { self.0.take_detail() }
    fn set_approval_id(&mut self, id: Option<String>) { self.0.set_approval_id(id) }
    fn approval_notice(&mut self) -> Option<deskhand_core::ApprovalNotice> { self.0.take_approval_notice() }
    fn risky_mode(&mut self) -> Option<deskhand_core::RiskyMode> { Some(self.0.effective_risky()) }
}

impl<P: Platform> Backend for Local<P> {
    fn refs(&mut self) -> &mut RefTable { &mut self.0.refs }
    fn now_ms(&self) -> u64 { self.0.wall_now_ms() }
    fn enable_elicitation_approver(&mut self) -> Result<(), ErrorCode> {
        self.0.set_approver_present(true);
        Ok(())
    }
    fn decide_elicitation(&mut self, id: &str, approve: bool) -> Result<deskhand_core::ApprovalView, ErrorCode> {
        self.0.decide_approval(id, approve, crate::elicitation::ELICITATION_CLIENT)
    }
    fn watch(&mut self, app: &str, kinds: Option<Vec<EventKind>>, max: usize, window: Duration)
        -> Result<Vec<Event>, ErrorCode> {
        self.0.check_read(app)?; // the app policy and the `read` capability (R4.1)
        let (tx, rx) = channel();
        let sink: EventSink = Arc::new(move |e: Event| {
            if kinds.as_ref().is_none_or(|k| k.contains(&e.kind)) {
                let _ = tx.send(e);
            }
        });
        let _guard = match self.0.platform.subscribe(app, sink) {
            Ok(g) => g,
            Err(e) => {
                if e == ErrorCode::Unavailable && self.0.peek_detail().is_none() {
                    if let Some(d) = self.0.platform.unavailable_detail(app) { self.0.set_detail(d); }
                }
                return Err(e);
            }
        };
        self.0.note_events_read(app); // events carry values: a watch is a read (taint guard)
        let deadline = Instant::now() + window;
        let mut out = vec![];
        while out.len() < max {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() { break; }
            match rx.recv_timeout(left) {
                Ok(e) => out.push(e),
                Err(_) => break,
            }
        }
        Ok(out)
    }
}

impl Backend for Client {
    fn refs(&mut self) -> &mut RefTable { self.refs_mut() }
    fn window_lease(&mut self, app: &str, window: &str, take: bool) -> Option<Result<Option<deskhand_core::LeasedWindow>, ErrorCode>> {
        Some(if take { self.lease_window(app, window, None).map(|g| g.window) } else { self.release_window(app, window).map(|()| None) })
    }
    fn refused_by_person(&mut self) -> bool { Client::refused_by_person(self) }
    fn lease_views(&mut self, app: &str) -> Option<(Option<String>, Vec<deskhand_core::LeaseView>)> {
        let own = self.session_id().map(String::from);
        self.leases(Some(app)).ok().map(|v| (own, v))
    }
    fn watch(&mut self, app: &str, kinds: Option<Vec<EventKind>>, max: usize, window: Duration)
        -> Result<Vec<Event>, ErrorCode> {
        let sub = self.subscribe(app, kinds.as_deref())?;
        let deadline = Instant::now() + window;
        let mut out = vec![];
        while out.len() < max {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() { break; }
            match self.next_event(left) {
                Some(e) => out.push(e.event),
                None => break,
            }
        }
        let _ = self.unsubscribe(&sub);
        Ok(out)
    }
}
