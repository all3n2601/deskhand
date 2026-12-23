//! Rollback for `run_steps` (roadmap R3.4): when a batch stops at a failure, put back the value edits the earlier steps made,
//! and say which steps were put back and which could not be.
//!
//! The only way a value comes back is the engine's undo history (`undo`: the newest kept change of this session in the app,
//! written back only while the element still holds exactly what the change left). That history is a stack, shared with
//! whatever the agent did before the batch, so two things must hold or a rollback would undo the wrong change:
//!
//! - a step counts as put-back-able only when the engine said it KEPT its change (`undoable`), never because it "looks like
//!   an edit": a `set_value` that changed nothing leaves no record, and one undo more would reach an older edit;
//! - the records are walked back newest first, and an `undo` step inside the batch is counted (it spends the newest record).
//!
//! A press, a key, a menu choice, a window or app action is never claimed rolled back: nothing records how to reverse it.
use crate::backend::Backend;
use crate::tools::{call, ToolResult};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// What a step that ran was, for the rollback.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Kind {
    /// `set_value`, `append_text` or `type_text`; `kept` says whether the engine kept the change for undo.
    Edit { kept: bool },
    /// `type_secret`: never kept for undo.
    Secret,
    /// An `undo` step of the batch itself.
    Undo,
    /// Anything else: not a value edit.
    Other,
}

struct Note { tool: String, kind: Kind }

/// What the steps of one batch did to the undo history, as far as the answers said.
#[derive(Default)]
pub(crate) struct Journal {
    notes: BTreeMap<usize, Note>,
    /// The batch's own records still on top of each app's history, oldest first: (app, step index).
    live: Vec<(String, usize)>,
    /// Steps whose record an `undo` step of the batch spent: step index to the step that did.
    spent: BTreeMap<usize, usize>,
    /// Steps whose record was dropped by an `undo` step that failed (the history entry is gone, the value was not restored).
    dropped: BTreeMap<usize, usize>,
}

/// How a rollback went. Steps are indexes from 0 here and 1-based in the text.
#[derive(Default)]
pub(crate) struct Report {
    /// Steps whose edit is back, with the step that put it back when it was not the rollback.
    pub rolled: Vec<(usize, Option<usize>)>,
    /// Steps that were not put back, and why.
    pub not: Vec<(usize, String)>,
}

fn is_edit(tool: &str) -> bool { matches!(tool, "set_value" | "append_text" | "type_text") }

impl Journal {
    /// Note a step that ran: `r` is what its tool answered (a failed step is noted too: its write may have been kept).
    pub fn note(&mut self, i: usize, tool: &str, step: &Value, r: &ToolResult) {
        let app = step.get("app").and_then(Value::as_str).unwrap_or_default().to_string();
        let kind = if is_edit(tool) {
            if r.undoable { self.live.push((app, i)); }
            Kind::Edit { kept: r.undoable }
        } else if tool == "type_secret" {
            Kind::Secret
        } else if tool == "undo" {
            // the engine spends the newest record of this app, a failed undo included when it says the record no longer fits
            // (`conflict`, or `not_found` for an element that is gone); any other failure leaves it where it was
            let spent = !r.is_error || r.text.starts_with("error: conflict") || r.text.starts_with("error: not_found");
            if spent {
                if let Some(at) = self.live.iter().rposition(|(a, _)| *a == app) {
                    let (_, edit) = self.live.remove(at);
                    if r.is_error { self.dropped.insert(edit, i); } else { self.spent.insert(edit, i); }
                }
            }
            Kind::Undo
        } else {
            Kind::Other
        };
        self.notes.insert(i, Note { tool: tool.to_string(), kind });
    }

    /// Put back what can be put back, newest first, after step `failed` stopped the batch (steps after it never ran).
    pub fn roll_back<B: Backend>(&mut self, b: &mut B, failed: usize) -> Report {
        let mut rep = Report::default();
        // an app whose undo was refused: its history cannot be walked any further, or the next undo would put a later
        // change's value onto the wrong element
        let mut stuck: BTreeMap<String, String> = BTreeMap::new();
        for (app, i) in std::mem::take(&mut self.live).iter().rev() {
            if let Some(why) = stuck.get(app) {
                rep.not.push((*i, format!("an undo in {app} was refused, so the history could not be walked back to this step ({why})")));
                continue;
            }
            let r = call(b, "undo", &json!({"app": app})).unwrap_or_else(|| ToolResult::err("error: unsupported".into()));
            if !r.is_error {
                rep.rolled.push((*i, None));
            } else if r.text.starts_with("error: conflict") {
                // the engine dropped that record, so the next undo reaches the one before it
                rep.not.push((*i, "the element no longer holds what the step left, so something else changed it since; nothing was restored over it".into()));
            } else if r.text.starts_with("error: not_found") {
                rep.not.push((*i, "the element is gone, or the change is no longer in the undo history".into()));
            } else {
                let why = r.text.lines().next().unwrap_or("").trim_start_matches("error: ").to_string();
                rep.not.push((*i, format!("the undo was refused: {why}")));
                stuck.insert(app.clone(), why);
            }
        }
        for (i, by) in std::mem::take(&mut self.spent) { rep.rolled.push((i, Some(by))); }
        for (i, n) in &self.notes {
            if rep.rolled.iter().any(|(r, _)| r == i) || rep.not.iter().any(|(r, _)| r == i) { continue; }
            let why = match &n.kind {
                Kind::Edit { kept: false } if *i == failed => "it failed: a write that fails its read-back may still have changed the value, and nothing of it is in the undo history".to_string(),
                Kind::Edit { kept: false } => "no undo record was kept for it (it changed nothing, or the value is too large or in a secret field)".to_string(),
                Kind::Edit { kept: true } => match self.dropped.get(i) {
                    Some(by) => format!("step {} (undo) failed and dropped its record from the history, and the value was not restored", by + 1),
                    None => "its undo record is no longer in the history".to_string(),
                },
                Kind::Secret => "a typed secret is never kept for undo".to_string(),
                Kind::Undo => "an undo cannot be undone".to_string(),
                // the step that failed and is not a value edit is already in the answer as FAILED
                Kind::Other if *i == failed => continue,
                Kind::Other => "not a value edit, so it cannot be undone".to_string(),
            };
            rep.not.push((*i, why));
        }
        rep.rolled.sort_by_key(|(i, _)| *i);
        rep.not.sort_by_key(|(i, _)| *i);
        rep
    }

    /// The steps of a report as the batch summary numbers them (1-based): (rolled back, not rolled back).
    pub fn numbers(rep: &Report) -> (Vec<usize>, Vec<usize>) {
        (rep.rolled.iter().map(|(i, _)| i + 1).collect(), rep.not.iter().map(|(i, _)| i + 1).collect())
    }

    /// The lines of the answer: `rolled back: ...` and `NOT rolled back: ...`.
    pub fn lines(&self, rep: &Report) -> Vec<String> {
        let name = |i: usize| self.notes.get(&i).map_or(String::new(), |n| n.tool.clone());
        let mut out = vec![];
        if !rep.rolled.is_empty() {
            let parts: Vec<String> = rep.rolled.iter().map(|(i, by)| match by {
                Some(by) => format!("step {} {} (already put back by step {})", i + 1, name(*i), by + 1),
                None => format!("step {} {}", i + 1, name(*i)),
            }).collect();
            out.push(format!("rolled back: {}", parts.join(", ")));
        }
        if !rep.not.is_empty() {
            let parts: Vec<String> = rep.not.iter().map(|(i, why)| format!("step {} {} ({why})", i + 1, name(*i))).collect();
            out.push(format!("NOT rolled back: {}", parts.join("; ")));
        }
        out
    }
}
