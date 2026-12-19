use crate::compat::{self, CompatState};
use crate::legacy::{self, LegacyState};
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

    /// The tools this server advertises. The engine's own set unless wrapped in `Legacy`.
    fn tool_list(&self) -> Value { tools::with_data_note(tools::list()) }

    /// Run a tool. `None` means no such tool.
    fn tool_call(&mut self, name: &str, arguments: &Value) -> Option<ToolResult> where Self: Sized {
        tools::call(self, name, arguments)
    }
}

/// Speaks `deskhand-mcp`'s tool names and argument shapes for the few tools the engine can honour
/// exactly (see `legacy.rs`); everything else it says is unsupported. Wraps any backend.
pub struct Legacy<B: Backend> {
    inner: B,
    state: LegacyState,
}

impl<B: Backend> Legacy<B> {
    pub fn new(inner: B) -> Self { Self { inner, state: LegacyState::default() } }
}

impl<B: Backend> Api for Legacy<B> {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { self.inner.tree(app) }
    fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, ErrorCode> { self.inner.tree_view(app, menus) }
    fn tree_read(&mut self, app: &str, menus: bool, since: Option<Base>) -> Result<TreeRead, ErrorCode> { self.inner.tree_read(app, menus, since) }
    fn act(&mut self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.inner.act(app, a) }
    fn plan(&mut self, app: &str, a: &Action) -> Result<deskhand_core::Plan, ErrorCode> { self.inner.plan(app, a) }
    fn act_settled(&mut self, app: &str, a: &Action, cfg: &SettleConfig) -> Result<(Outcome, SettleReport), ErrorCode> { self.inner.act_settled(app, a, cfg) }
    fn settle(&mut self, app: &str, cfg: &SettleConfig) -> Result<SettleReport, ErrorCode> { self.inner.settle(app, cfg) }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { self.inner.diagnostics() }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { self.inner.metrics() }
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { self.inner.apps() }
    fn app_infos(&mut self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> { self.inner.app_infos() }
    fn capability(&mut self, r: &Capability) -> Result<CapResult, ErrorCode> { self.inner.capability(r) }
    fn resume(&mut self) -> Result<(), ErrorCode> { self.inner.resume() }
    fn error_detail(&mut self) -> Option<String> { self.inner.error_detail() }
    fn set_approval_id(&mut self, id: Option<String>) { self.inner.set_approval_id(id) }
    fn approval_notice(&mut self) -> Option<deskhand_core::ApprovalNotice> { self.inner.approval_notice() }
}

impl<B: Backend> Backend for Legacy<B> {
    fn refs(&mut self) -> &mut RefTable { self.inner.refs() }
    fn watch(&mut self, app: &str, kinds: Option<Vec<EventKind>>, max: usize, window: Duration)
        -> Result<Vec<Event>, ErrorCode> {
        self.inner.watch(app, kinds, max, window)
    }
    fn instructions(&self) -> &'static str { legacy::INSTRUCTIONS }
    fn tool_list(&self) -> Value { tools::with_data_note(legacy::list()) }
    fn tool_call(&mut self, name: &str, arguments: &Value) -> Option<ToolResult> {
        legacy::call(&mut self.inner, &mut self.state, name, arguments)
    }
}

/// Speaks `deskhand-mcp`'s tool names and argument shapes for everything the engine can do under them (see
/// `compat.rs`): each call is translated into the engine's own tools. Wraps any backend.
pub struct Compat<B: Backend> {
    inner: B,
    state: CompatState,
}

impl<B: Backend> Compat<B> {
    pub fn new(inner: B) -> Self { Self { inner, state: CompatState::default() } }
}

impl<B: Backend> Api for Compat<B> {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { self.inner.tree(app) }
    fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, ErrorCode> { self.inner.tree_view(app, menus) }
    fn tree_read(&mut self, app: &str, menus: bool, since: Option<Base>) -> Result<TreeRead, ErrorCode> { self.inner.tree_read(app, menus, since) }
    fn act(&mut self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.inner.act(app, a) }
    fn plan(&mut self, app: &str, a: &Action) -> Result<deskhand_core::Plan, ErrorCode> { self.inner.plan(app, a) }
    fn act_settled(&mut self, app: &str, a: &Action, cfg: &SettleConfig) -> Result<(Outcome, SettleReport), ErrorCode> { self.inner.act_settled(app, a, cfg) }
    fn settle(&mut self, app: &str, cfg: &SettleConfig) -> Result<SettleReport, ErrorCode> { self.inner.settle(app, cfg) }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { self.inner.diagnostics() }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { self.inner.metrics() }
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { self.inner.apps() }
    fn app_infos(&mut self) -> Result<Vec<deskhand_core::AppInfo>, ErrorCode> { self.inner.app_infos() }
    fn capability(&mut self, r: &Capability) -> Result<CapResult, ErrorCode> { self.inner.capability(r) }
    fn resume(&mut self) -> Result<(), ErrorCode> { self.inner.resume() }
    fn error_detail(&mut self) -> Option<String> { self.inner.error_detail() }
    fn set_approval_id(&mut self, id: Option<String>) { self.inner.set_approval_id(id) }
    fn approval_notice(&mut self) -> Option<deskhand_core::ApprovalNotice> { self.inner.approval_notice() }
}

impl<B: Backend> Backend for Compat<B> {
    fn refs(&mut self) -> &mut RefTable { self.inner.refs() }
    fn watch(&mut self, app: &str, kinds: Option<Vec<EventKind>>, max: usize, window: Duration)
        -> Result<Vec<Event>, ErrorCode> {
        self.inner.watch(app, kinds, max, window)
    }
    fn instructions(&self) -> &'static str { compat::INSTRUCTIONS }
    fn tool_list(&self) -> Value { tools::with_data_note(compat::list()) }
    fn tool_call(&mut self, name: &str, arguments: &Value) -> Option<ToolResult> {
        compat::call(&mut self.inner, &mut self.state, name, arguments)
    }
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
}

impl<P: Platform> Backend for Local<P> {
    fn refs(&mut self) -> &mut RefTable { &mut self.0.refs }
    fn watch(&mut self, app: &str, kinds: Option<Vec<EventKind>>, max: usize, window: Duration)
        -> Result<Vec<Event>, ErrorCode> {
        self.0.check(app)?;
        let (tx, rx) = channel();
        let sink: EventSink = Arc::new(move |e: Event| {
            if kinds.as_ref().is_none_or(|k| k.contains(&e.kind)) {
                let _ = tx.send(e);
            }
        });
        let _guard = self.0.platform.subscribe(app, sink)?;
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
