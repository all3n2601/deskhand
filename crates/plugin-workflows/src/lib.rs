//! Workflows: record once, replay with new inputs.
//!
//! A recorded trace says "clicked element 1.1.0.9". That id means nothing next week. A workflow
//! keeps what the step *meant*: "the second text field titled Email", found again on screen at run
//! time. So it keeps working when the UI around it moves, and it stops (rather than guessing) when the
//! thing it needs is gone.
use deskhand_core::{Action, Api, ElementId, ErrorCode, Node};
use deskhand_trace::{Op, Res, Trace, TraceAction};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Which element: the `nth` (0-based, tree order) one with this role and title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selector {
    pub role: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub nth: usize,
    /// How many look-alikes there were when this was recorded. If the count differs when it runs, "the
    /// nth" may be a different element, so the step is refused. Absent in workflows saved before this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Step {
    Click { app: String, target: Selector },
    /// `text` may contain `{{name}}` placeholders, filled in when the workflow runs.
    AppendText { app: String, target: Selector, text: String },
    /// Replace the element's whole value; `text` may contain `{{name}}` placeholders too.
    SetValue { app: String, target: Selector, text: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    pub name: String,
    pub params: Vec<String>,
    pub steps: Vec<Step>,
}

pub fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 48 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') && !s.starts_with(['-', '_'])
}

fn matches<'a>(tree: &'a Node, sel: &Selector, out: &mut Vec<&'a Node>) {
    if tree.role == sel.role && tree.title == sel.title {
        out.push(tree);
    }
    for c in &tree.children {
        matches(c, sel, out);
    }
}

fn selector_for(tree: &Node, id: &str) -> Option<Selector> {
    let node = tree.find_by_id(id)?;
    let probe = Selector { role: node.role.clone(), title: node.title.clone(), nth: 0, count: None };
    let mut all = vec![];
    matches(tree, &probe, &mut all);
    let nth = all.iter().position(|n| n.id == node.id)?;
    Some(Selector { nth, count: Some(all.len()), ..probe })
}

fn placeholders(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(i) = rest.find("{{") {
        let Some(j) = rest[i + 2..].find("}}") else { break };
        out.push(rest[i + 2..i + 2 + j].to_string());
        rest = &rest[i + 2 + j + 2..];
    }
    out
}

/// Turn a recorded trace into a workflow. `params` maps a literal that appears in the typed text to
/// the parameter that should replace it ("Ada" -> "name" makes `Ada` become `{{name}}`).
/// Only actions that succeeded are kept: a failed attempt in the recording is not part of the intent.
pub fn from_trace(name: &str, trace: &Trace, params: &BTreeMap<String, String>) -> Result<Workflow, String> {
    if !valid_name(name) {
        return Err(format!("invalid workflow name {name:?} (lower-case letters, digits, - and _)"));
    }
    for p in params.values() {
        if !valid_name(p) {
            return Err(format!("invalid parameter name {p:?}"));
        }
    }
    let mut screens: BTreeMap<String, Node> = BTreeMap::new();
    let (mut steps, mut declared) = (vec![], BTreeSet::new());
    let flat = trace.flattened(); // a `run_steps` batch segment is read as the calls it holds
    for s in &flat.steps {
        match (&s.op, &s.result) {
            (Op::Tree { app }, Res::Ok(v)) => {
                if let Ok(n) = serde_json::from_value::<Node>(v.clone()) {
                    screens.insert(app.clone(), n);
                }
            }
            (Op::Act { app, action }, Res::Ok(_)) => {
                let tree = screens.get(app).ok_or_else(|| format!("step {}: acts on {app} before the trace ever read it", s.i))?;
                let id = match action {
                    TraceAction::Click { id } | TraceAction::AppendText { id, .. } | TraceAction::SetValue { id, .. } => id,
                    // scrolling, focusing and the like are not steps a workflow replays: it reads the screen fresh each time
                    TraceAction::Perform { .. } | TraceAction::TypeText { .. } | TraceAction::TypeSecret { .. } | TraceAction::Key { .. } | TraceAction::Launch { .. } | TraceAction::Activate | TraceAction::Quit | TraceAction::Menu { .. } | TraceAction::Undo | TraceAction::Pointer(_) | TraceAction::Window { .. } => continue,
                };
                let target = selector_for(tree, id).ok_or_else(|| format!("step {}: element {id} is not in the last tree read", s.i))?;
                steps.push(match action {
                    TraceAction::Click { .. } => Step::Click { app: app.clone(), target },
                    TraceAction::Perform { .. } | TraceAction::TypeText { .. } | TraceAction::TypeSecret { .. } | TraceAction::Key { .. } | TraceAction::Launch { .. } | TraceAction::Activate | TraceAction::Quit | TraceAction::Menu { .. } | TraceAction::Undo | TraceAction::Pointer(_) | TraceAction::Window { .. } => continue, // skipped above
                    TraceAction::AppendText { text, .. } | TraceAction::SetValue { text, .. } => {
                        let mut t = text.clone();
                        for (literal, p) in params {
                            if !literal.is_empty() && t.contains(literal.as_str()) {
                                t = t.replace(literal.as_str(), &format!("{{{{{p}}}}}"));
                                declared.insert(p.clone());
                            }
                        }
                        if matches!(action, TraceAction::SetValue { .. }) {
                            Step::SetValue { app: app.clone(), target, text: t }
                        } else {
                            Step::AppendText { app: app.clone(), target, text: t }
                        }
                    }
                });
            }
            // a tab opened or a page navigated is not a step a workflow holds: leaving it out would aim the steps after it at another page
            (Op::Browser { request, .. }, Res::Ok(_)) => return Err(format!("step {}: a browser request ({}); workflows do not hold browser steps", s.i, request.describe())),
            _ => {}
        }
    }
    if steps.is_empty() {
        return Err("the trace contains no successful actions".into());
    }
    let missing: Vec<_> = params.values().filter(|p| !declared.contains(*p)).collect();
    if !missing.is_empty() {
        return Err(format!("parameter(s) {missing:?} never matched any typed text in the trace"));
    }
    Ok(Workflow { name: name.into(), params: declared.into_iter().collect(), steps })
}

/// Errors that mean the kernel will not let this happen (as opposed to the screen not being as expected).
fn refusal(e: ErrorCode) -> bool {
    matches!(e, ErrorCode::PermissionDenied | ErrorCode::PolicyBlocked | ErrorCode::Locked | ErrorCode::NoSession | ErrorCode::Unavailable)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepResult {
    pub step: usize,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunReport {
    pub completed: bool,
    pub results: Vec<StepResult>,
}

/// Replace each `{{name}}` in the template with its value, in one pass. A value is inserted
/// verbatim and never re-scanned, so typed text that happens to contain `{{other}}` stays text.
fn fill(template: &str, args: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find("}}") {
            Some(j) => {
                let key = &rest[i + 2..i + 2 + j];
                match args.get(key) {
                    Some(v) => out.push_str(v),
                    None => out.push_str(&rest[i..i + 2 + j + 2]), // not ours: leave as written
                }
                rest = &rest[i + 2 + j + 2..];
            }
            None => { out.push_str(&rest[i..]); rest = ""; }
        }
    }
    out.push_str(rest);
    out
}

/// Run a workflow. All parameters are checked before the first action, so a missing input never
/// leaves a half-done run. Each step re-reads the screen and finds its target afresh; the run stops at
/// the first step that cannot find its target or whose action fails.
pub fn run(w: &Workflow, args: &BTreeMap<String, String>, api: &mut dyn Api) -> Result<RunReport, (ErrorCode, String)> {
    let bad = |m: String| (ErrorCode::InvalidInput, m);
    for p in &w.params {
        if !args.contains_key(p) {
            return Err(bad(format!("missing parameter {p:?} (this workflow needs: {})", w.params.join(", "))));
        }
    }
    // judge the template, not the filled text: values are data
    for step in &w.steps {
        if let Step::AppendText { text, .. } | Step::SetValue { text, .. } = step {
            if let Some(unknown) = placeholders(text).into_iter().find(|p| !w.params.contains(p)) {
                return Err(bad(format!("the workflow refers to {{{{{unknown}}}}} but declares no such parameter")));
            }
        }
    }
    let mut results = vec![];
    for (i, step) in w.steps.iter().enumerate() {
        let (app, target) = match step { Step::Click { app, target } | Step::AppendText { app, target, .. } | Step::SetValue { app, target, .. } => (app, target) };
        let fail = |results: &mut Vec<StepResult>, detail: String| {
            results.push(StepResult { step: i, ok: false, detail });
        };
        let tree = match api.tree(app) {
            Ok(t) => t,
            // the kernel refusing us is not a failed step, it is "you may not do this": say so plainly
            Err(e) if refusal(e) => return Err((e, format!("cannot read {app}: {e}"))),
            Err(e) => { fail(&mut results, format!("cannot read {app}: {e}")); return Ok(RunReport { completed: false, results }); }
        };
        let mut found = vec![];
        matches(&tree, target, &mut found);
        let Some(node) = found.get(target.nth) else {
            fail(&mut results, format!("no {} {:?} #{} on screen in {app} ({} with that role and title)", target.role, target.title, target.nth, found.len()));
            return Ok(RunReport { completed: false, results });
        };
        if target.count.is_some_and(|c| c != found.len()) {
            fail(&mut results, format!(
                "{} {:?} in {app}: {} look-alikes now, {} when recorded, so #{} may be a different element; not acting",
                target.role, target.title, found.len(), target.count.unwrap_or(0), target.nth));
            return Ok(RunReport { completed: false, results });
        }
        let action = match step {
            Step::Click { .. } => Action::Click(ElementId(node.id.clone())),
            Step::AppendText { text, .. } => Action::AppendText(ElementId(node.id.clone()), fill(text, args)),
            Step::SetValue { text, .. } => Action::SetValue(ElementId(node.id.clone()), fill(text, args)),
        };
        match api.act(app, &action) {
            Ok(o) => results.push(StepResult { step: i, ok: true, detail: o.summary }),
            Err(e) if refusal(e) => return Err((e, format!("step {i}: {e}"))),
            Err(e) => {
                fail(&mut results, format!("{}: {e}", match step { Step::Click { .. } => "click", Step::AppendText { .. } => "append", Step::SetValue { .. } => "set value" }));
                return Ok(RunReport { completed: false, results });
            }
        }
    }
    Ok(RunReport { completed: true, results })
}

/// `Api` over the plugin SDK's kernel handle, so `run` works the same inside a plugin and in tests.
pub struct KernelApi<'a, 'b>(pub &'a mut deskhand_plugin_sdk::Kernel<'b>);

impl Api for KernelApi<'_, '_> {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> {
        self.0.tree(app).map_err(|e| ErrorCode::from_code(&e.code).unwrap_or(ErrorCode::Unsupported))
    }
    fn act(&mut self, app: &str, a: &Action) -> Result<deskhand_core::Outcome, ErrorCode> {
        self.0.act(app, a).map_err(|e| ErrorCode::from_code(&e.code).unwrap_or(ErrorCode::Unsupported))
    }
    fn diagnostics(&mut self) -> Result<Vec<deskhand_core::Check>, ErrorCode> { Err(ErrorCode::Unsupported) }
    fn metrics(&mut self) -> Result<deskhand_core::Metrics, ErrorCode> { Err(ErrorCode::Unsupported) }
    /// A plugin reaches the daemon as a session of its own and names no approval; an ask it meets is refused or held there.
    fn set_approval_id(&mut self, _id: Option<String>) {}
    fn approval_notice(&mut self) -> Option<deskhand_core::ApprovalNotice> { None }
}

/// Save/load workflows as `<dir>/<name>.json`.
pub mod store {
    use super::*;
    use std::path::{Path, PathBuf};

    fn path(dir: &Path, name: &str) -> Result<PathBuf, String> {
        if !valid_name(name) { return Err(format!("invalid workflow name {name:?}")); }
        Ok(dir.join(format!("{name}.json")))
    }

    pub fn save(dir: &Path, w: &Workflow) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        std::fs::write(path(dir, &w.name)?, serde_json::to_string_pretty(w).unwrap_or_default()).map_err(|e| e.to_string())
    }

    pub fn load(dir: &Path, name: &str) -> Result<Workflow, String> {
        let text = std::fs::read_to_string(path(dir, name)?).map_err(|_| format!("no workflow named {name:?}"))?;
        serde_json::from_str(&text).map_err(|e| format!("workflow {name:?} is damaged: {e}"))
    }

    pub fn delete(dir: &Path, name: &str) -> Result<bool, String> {
        match std::fs::remove_file(path(dir, name)?) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn list(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten()
            .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".json").map(String::from)))
            .filter(|n| valid_name(n)).collect();
        v.sort();
        v
    }
}
