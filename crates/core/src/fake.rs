use crate::{snippet, Action, Check, ElementId, ErrorCode, Node, Outcome, Platform};
use std::cell::RefCell;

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
        }
    }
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
                Ok(Outcome::new(format!("appended to {id}; verified"), true)
                    .with_diff(snippet(&old, 200), snippet(&new, 200)))
            }
        }
    }

    fn frontmost(&self) -> Option<String> { self.frontmost.borrow().clone() }

    fn diagnostics(&self) -> Vec<Check> { vec![Check::new("fake backend", true, "in-memory")] }
}
