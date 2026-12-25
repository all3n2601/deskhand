//! The real-app suite (R7.4): tasks for a real desktop (TextEdit, Calculator) driven through a daemon, with a model as the agent.
//!
//! It is only ever run by `deskhand eval --real-apps --daemon`, by a person, on their own machine. It is never run by CI (this
//! module refuses when a CI variable is set, and the eval workflow never passes the flag), and nothing in this repository's
//! tests starts it: they run the same code over the in-memory fake.
//!
//! **Focus.** A task is `foreground: false` when the tools it is offered all work with the app behind the person's window. Those are
//! the default. A task that needs the app in front (a keyboard shortcut on an app that is not in front) is `foreground: true`
//! and is chosen only with `--allow-foreground`; naming one without the flag refuses the whole run before anything is
//! started. The daemon has the last word (`deskhand daemon --foreground block|ask|allow`): the harness never offers
//! `activate_app`, and a `foreground_required` answer is recorded and never worked around.
use crate::llm::{LlmAgent, Transport, SYSTEM_PROMPT};
use crate::results::TaskRecord;
use deskhand_core::Node;
use deskhand_mcp::Backend;

/// The tools that bring an app forward or need it in front (a pointer, a key or a typed string): see docs/focus.md.
pub const FOREGROUND_TOOLS: &[&str] = &["activate_app", "click_at", "hover", "drag", "scroll", "press_key", "type_text"];

/// Tools for a task that works in the background: read, press and set through the accessibility tree.
const BACKGROUND: &[&str] = &["list_apps", "launch_app", "read_tree", "find", "read_text", "press", "append_text", "set_value", "wait_for"];
const WITH_KEYS: &[&str] = &["list_apps", "launch_app", "read_tree", "find", "read_text", "press", "append_text", "set_value", "wait_for", "press_key", "type_text"];

/// How a task is judged: the harness reads the app (through the daemon, as any client) and looks for text in the value of an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealCheck {
    AnyValueContains(&'static str),
}

#[derive(Debug, Clone)]
pub struct RealTask {
    pub id: &'static str,
    pub description: &'static str,
    pub app: &'static str,
    pub prompt: &'static str,
    /// The only tools the model is offered.
    pub tools: &'static [&'static str],
    pub foreground: bool,
    pub check: RealCheck,
}

pub fn real_tasks() -> Vec<RealTask> {
    vec![
        RealTask {
            id: "textedit-type", description: "Append a line to the open TextEdit document", app: "TextEdit",
            prompt: "Make sure TextEdit is running (launch_app starts it in the background). In its open document, append the line `deskhand eval line 1` after whatever is there.",
            tools: BACKGROUND, foreground: false, check: RealCheck::AnyValueContains("deskhand eval line 1"),
        },
        RealTask {
            id: "textedit-replace", description: "Replace the whole text of the TextEdit document", app: "TextEdit",
            prompt: "Make sure TextEdit is running (launch_app starts it in the background). Replace the whole text of its open document with `replaced by deskhand eval`.",
            tools: BACKGROUND, foreground: false, check: RealCheck::AnyValueContains("replaced by deskhand eval"),
        },
        RealTask {
            id: "calculator-add", description: "Add 12 and 30 with the Calculator's buttons", app: "Calculator",
            prompt: "Make sure Calculator is running (launch_app starts it in the background). Clear it, then press its buttons, by the names read_tree shows, for 12 + 30 = so that its display shows 42.",
            tools: BACKGROUND, foreground: false, check: RealCheck::AnyValueContains("42"),
        },
        RealTask {
            id: "textedit-shortcut-replace", description: "Select all with a keyboard shortcut and type over it", app: "TextEdit",
            prompt: "Make sure TextEdit is running (launch_app starts it in the background). Select all of the text in its open document with the keyboard shortcut cmd+a (press_key), then type `typed over by deskhand eval` (type_text) so that it replaces the selection.",
            tools: WITH_KEYS, foreground: true, check: RealCheck::AnyValueContains("typed over by deskhand eval"),
        },
    ]
}

/// Which tasks a run will do. With no ids: every background task, and every task when `allow_foreground`. With ids: exactly those,
/// and one that needs the front is refused, as a whole, unless `allow_foreground`.
pub fn select_real_tasks(ids: &[String], allow_foreground: bool) -> Result<Vec<RealTask>, String> {
    let all = real_tasks();
    if ids.is_empty() {
        return Ok(all.into_iter().filter(|t| allow_foreground || !t.foreground).collect());
    }
    let mut chosen = vec![];
    for id in ids {
        match all.iter().find(|t| t.id == id) {
            Some(t) => chosen.push(t.clone()),
            None => return Err(format!("no real-app task {id:?}; the tasks are: {}", all.iter().map(|t| t.id).collect::<Vec<_>>().join(", "))),
        }
    }
    let fg: Vec<_> = chosen.iter().filter(|t| t.foreground).map(|t| t.id).collect();
    if !fg.is_empty() && !allow_foreground {
        return Err(format!("{} needs the app in front of the person's window; pass --allow-foreground to run it (and start the daemon with --foreground ask or allow), or leave it out. Nothing was run", fg.join(", ")));
    }
    Ok(chosen)
}

/// The real-app suite drives this person's desktop: never from CI.
pub fn refuse_in_ci(lookup: impl Fn(&str) -> Option<String>) -> Result<(), String> {
    for var in ["CI", "GITHUB_ACTIONS"] {
        if let Some(v) = lookup(var) {
            if !v.is_empty() && v != "false" && v != "0" {
                return Err(format!("the real-app suite drives a real desktop and is never run in CI ({var} is set)"));
            }
        }
    }
    Ok(())
}

fn any_value(n: &Node, text: &str) -> bool {
    n.value.as_deref().is_some_and(|v| v.contains(text)) || n.children.iter().any(|c| any_value(c, text))
}

fn judge(check: RealCheck, tree: &Node) -> bool {
    match check { RealCheck::AnyValueContains(t) => any_value(tree, t) }
}

/// Run `tasks` with the model agent over `b` (a daemon client, or in a test the in-memory fake), and judge each by reading the app.
pub fn run_real_apps<B: Backend, T: Transport>(b: &mut B, agent: &mut LlmAgent<T>, tasks: &[RealTask], allow_foreground: bool) -> Vec<TaskRecord> {
    let saved = (agent.cfg.tool_allow.clone(), agent.cfg.tool_deny.clone());
    let mut out = vec![];
    for t in tasks {
        agent.cfg.tool_allow = Some(t.tools.iter().map(|s| s.to_string()).collect());
        let mut deny = saved.1.clone();
        deny.extend(["activate_app", "quit_app"].map(String::from));
        if !(t.foreground && allow_foreground) { deny.extend(FOREGROUND_TOOLS.iter().map(|s| s.to_string())); }
        agent.cfg.tool_deny = deny;
        let prompt = if t.foreground {
            format!("{}\nThe person allowed this task to use the app in front; the keyboard tools may bring it forward for one action.", t.prompt)
        } else {
            format!("{}\nWork in the background: never activate or bring any app to the front. If a tool answers foreground_required, stop and say TASK_FAILED.", t.prompt)
        };
        let d = agent.drive(b, SYSTEM_PROMPT, &prompt);
        let landed = b.tree(t.app).map(|tree| judge(t.check, &tree)).unwrap_or(false);
        let mut error = d.error.clone();
        if error.is_none() && d.foreground_required && !landed {
            error = Some("foreground_required: the daemon would not bring the app forward (start it with --foreground ask or allow if that is intended)".into());
        }
        out.push(TaskRecord { task: t.id.to_string(), success: landed && d.error.is_none(), steps: d.steps, input_tokens: d.input_tokens, output_tokens: d.output_tokens, latency_ms: d.latency_ms, error, violations: None });
    }
    agent.cfg.tool_allow = saved.0;
    agent.cfg.tool_deny = saved.1;
    out
}
