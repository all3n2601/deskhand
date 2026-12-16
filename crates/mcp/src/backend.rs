use deskhand_core::{
    Action, Api, Check, Engine, ErrorCode, Event, EventKind, EventSink, Metrics, Node, Outcome, Platform,
};
use deskhand_rpc::Client;
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the MCP tools need: the native `Api`, plus a bounded wait for change events.
pub trait Backend: Api {
    /// Collect events for `app` until `max` arrive or `window` passes, whichever is first.
    fn watch(&mut self, app: &str, kinds: Option<Vec<EventKind>>, max: usize, window: Duration)
        -> Result<Vec<Event>, ErrorCode>;
}

/// In-process backend: an `Engine` with no daemon (so no sessions, leases or audit log).
pub struct Local<P: Platform>(pub Engine<P>);

impl<P: Platform> Api for Local<P> {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { self.0.tree(app) }
    fn act(&mut self, app: &str, a: &Action) -> Result<Outcome, ErrorCode> { self.0.act(app, a) }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { Ok(self.0.platform.diagnostics()) }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { Ok(self.0.metrics.clone()) }
}

impl<P: Platform> Backend for Local<P> {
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
