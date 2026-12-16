use crate::{snippet, Action, Check, ElementId, ErrorCode, Event, EventKind, EventSink, Node, Outcome, Platform, Subscription};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};

/// Handle for pushing events into a `FakePlatform` from a test (or a scripted trace).
#[derive(Clone, Default)]
pub struct FakeBus {
    sinks: Arc<Mutex<Vec<(u64, String, EventSink)>>>,
    next: Arc<Mutex<u64>>,
}

impl FakeBus {
    /// Deliver `event` to every subscriber of its app.
    pub fn emit(&self, event: Event) {
        let sinks: Vec<EventSink> = {
            let g = self.sinks.lock().unwrap_or_else(|p| p.into_inner());
            g.iter().filter(|(_, app, _)| *app == event.app).map(|(_, _, s)| Arc::clone(s)).collect()
        };
        for s in sinks { s(event.clone()) }
    }

    pub fn subscriber_count(&self) -> usize { self.sinks.lock().unwrap_or_else(|p| p.into_inner()).len() }
}

/// Scripted in-memory backend: a single app with a window, a button and a text
/// area. Used by tests today; becomes the deterministic replay backend in M3.
pub struct FakePlatform {
    app: String,
    tree: RefCell<Node>,
    frontmost: RefCell<Option<String>>,
    /// Simulate an action that pulls the app to the front.
    pub steal_focus: bool,
    /// Simulate a control that ignores writes (read-back will not match).
    pub corrupt_writes: bool,
    bus: FakeBus,
}

impl FakePlatform {
    pub fn new(app: &str) -> Self {
        let tree = Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("0", "AXWindow").with_title("Untitled").with_children(vec![
                Node::new("0.0", "AXButton").with_title("Close"),
                Node::new("0.1", "AXTextArea").with_value(""),
            ]),
        ]);
        Self {
            app: app.to_string(),
            tree: RefCell::new(tree),
            frontmost: RefCell::new(Some("Terminal".to_string())),
            steal_focus: false,
            corrupt_writes: false,
            bus: FakeBus::default(),
        }
    }

    /// Handle for emitting events from outside the platform.
    pub fn bus(&self) -> FakeBus { self.bus.clone() }
}

impl Platform for FakePlatform {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        if app != self.app { return Err(ErrorCode::NotFound); }
        Ok(self.tree.borrow().clone())
    }

    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        if app != self.app { return Err(ErrorCode::NotFound); }
        if self.steal_focus {
            *self.frontmost.borrow_mut() = Some(self.app.clone());
        }
        let mut tree = self.tree.borrow_mut();
        match action {
            Action::Click(ElementId(id)) => {
                tree.find_by_id(id).ok_or(ErrorCode::NotFound)?;
                Ok(Outcome::new(format!("pressed {id}; effect not read back"), false))
            }
            Action::AppendText(ElementId(id), text) => {
                let node = tree.find_by_id_mut(id).ok_or(ErrorCode::NotFound)?;
                if node.role != "AXTextArea" { return Err(ErrorCode::Unsupported); }
                let old = node.value.clone().unwrap_or_default();
                if !self.corrupt_writes {
                    node.value = Some(format!("{old}{text}"));
                }
                let new = node.value.clone().unwrap_or_default();
                if new != format!("{old}{text}") { return Err(ErrorCode::VerifyFailed); }
                self.bus.emit(Event::new(&self.app, EventKind::ValueChanged).with_id(id.clone()).with_role("AXTextArea").with_value(snippet(&new, 80)));
                Ok(Outcome::new(format!("appended to {id}; verified"), true)
                    .with_diff(snippet(&old, 200), snippet(&new, 200)))
            }
        }
    }

    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        if app != self.app { return Err(ErrorCode::NotFound); }
        let id = { let mut n = self.bus.next.lock().unwrap_or_else(|p| p.into_inner()); *n += 1; *n };
        self.bus.sinks.lock().unwrap_or_else(|p| p.into_inner()).push((id, app.to_string(), sink));
        let sinks = Arc::clone(&self.bus.sinks);
        Ok(Subscription::new(move || {
            sinks.lock().unwrap_or_else(|p| p.into_inner()).retain(|(i, _, _)| *i != id);
        }))
    }

    fn frontmost(&self) -> Option<String> { self.frontmost.borrow().clone() }

    fn diagnostics(&self) -> Vec<Check> { vec![Check::new("fake backend", true, "in-memory")] }
}
