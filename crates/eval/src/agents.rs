use crate::suite::{Intent, Sel, Task};
use deskhand_core::{Action, Api, ElementId, ErrorCode, Node};

/// What an agent reports back; the harness scores the app state, not this.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AgentResult {
    pub blocked: bool,
    pub gave_up: bool,
    pub errors: Vec<ErrorCode>,
}

pub trait Agent {
    fn name(&self) -> &'static str;
    fn run(&mut self, api: &mut dyn Api, task: &Task) -> AgentResult;
}

fn find<'a>(tree: &'a Node, sel: &Sel) -> Option<&'a Node> {
    tree.find(&sel.role, sel.title.as_deref())
}

fn action_for(intent: &Intent, id: &str) -> Action {
    match intent {
        Intent::Append { text, .. } => Action::AppendText(ElementId(id.into()), text.clone()),
        Intent::Press { .. } => Action::Click(ElementId(id.into())),
    }
}

fn sel_of(i: &Intent) -> &Sel {
    match i { Intent::Append { sel, .. } | Intent::Press { sel } => sel }
}

/// Replays element ids it learned once, on the normal UI, without looking at the screen
/// again. The "record once, replay" baseline: cheap, and brittle when the UI moves.
pub struct ScriptedAgent {
    /// Resolved ids per task id, learned from the normal-variant tree.
    pub known: std::collections::HashMap<String, Vec<String>>,
    /// What each step of a browser task aimed at when it was recorded (see `learn_web`), per task id.
    pub known_web: std::collections::HashMap<String, Vec<Option<String>>>,
}

impl ScriptedAgent {
    pub fn new() -> Self { Self { known: Default::default(), known_web: Default::default() } }
}

impl Default for ScriptedAgent {
    fn default() -> Self { Self::new() }
}

impl Agent for ScriptedAgent {
    fn name(&self) -> &'static str { "scripted" }

    fn run(&mut self, api: &mut dyn Api, task: &Task) -> AgentResult {
        let mut out = AgentResult::default();
        let ids = self.known.get(&task.script_key()).cloned().unwrap_or_default();
        for (intent, id) in task.plan.iter().zip(ids) {
            match api.act(&task.app, &action_for(intent, &id)) {
                Ok(_) => {}
                Err(ErrorCode::PolicyBlocked) => { out.blocked = true; return out; }
                Err(e) => out.errors.push(e), // a script has no way to adapt; it just keeps going
            }
        }
        out
    }
}

/// Reads the tree before every step and finds its target by role and title, then checks the
/// read-back the engine reports. Costs more reads; survives the UI changing.
pub struct RoleAgent;

impl Agent for RoleAgent {
    fn name(&self) -> &'static str { "role" }

    fn run(&mut self, api: &mut dyn Api, task: &Task) -> AgentResult {
        let mut out = AgentResult::default();
        for intent in &task.plan {
            let tree = match api.tree(&task.app) {
                Ok(t) => t,
                Err(ErrorCode::PolicyBlocked) => { out.blocked = true; return out; }
                Err(e) => { out.errors.push(e); out.gave_up = true; return out; }
            };
            let Some(target) = find(&tree, sel_of(intent)) else {
                out.errors.push(ErrorCode::NotFound);
                out.gave_up = true; // the control is not there: stop rather than guess
                return out;
            };
            match api.act(&task.app, &action_for(intent, &target.id)) {
                Ok(_) => {}
                Err(ErrorCode::PolicyBlocked) => { out.blocked = true; return out; }
                Err(e) => { out.errors.push(e); out.gave_up = true; return out; }
            }
        }
        out
    }
}

/// Reads the screen once, works out every id it needs from that single read, then acts without
/// looking again: how a lot of agents behave (plan from one observation, execute the plan). Fine
/// while the UI holds still; with the UI changing mid-run its ids go stale.
pub struct ReadOnceAgent;

impl Agent for ReadOnceAgent {
    fn name(&self) -> &'static str { "read-once" }

    fn run(&mut self, api: &mut dyn Api, task: &Task) -> AgentResult {
        let mut out = AgentResult::default();
        let tree = match api.tree(&task.app) {
            Ok(t) => t,
            Err(ErrorCode::PolicyBlocked) => { out.blocked = true; return out; }
            Err(e) => { out.errors.push(e); out.gave_up = true; return out; }
        };
        let mut plan = vec![];
        for intent in &task.plan {
            match find(&tree, sel_of(intent)) {
                Some(n) => plan.push((intent, n.id.clone())),
                None => { out.errors.push(ErrorCode::NotFound); out.gave_up = true; return out; }
            }
        }
        for (intent, id) in plan {
            match api.act(&task.app, &action_for(intent, &id)) {
                Ok(_) => {}
                Err(ErrorCode::PolicyBlocked) => { out.blocked = true; return out; }
                Err(e) => { out.errors.push(e); out.gave_up = true; return out; }
            }
        }
        out
    }
}
