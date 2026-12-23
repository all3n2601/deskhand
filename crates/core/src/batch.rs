//! A `run_steps` batch, as the tool layer tells the engine about it (R3.4): where it begins, and how it ended. The steps
//! themselves are ordinary actions and are audited one by one as ever; this is only the bracket around them, so a
//! recording can keep the whole batch as one segment and the audit log shows where it began and ended.
use serde::{Deserialize, Serialize};

/// How one batch ended. Step numbers are 1-based, as the answer to the model counts them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BatchSummary {
    /// Steps in the batch (all of them were checked before the first ran).
    pub planned: usize,
    /// Whether the caller asked for the value edits of earlier steps to be put back on a failure.
    #[serde(default)]
    pub rollback: bool,
    /// Steps that ran, the one that failed included.
    pub ran: usize,
    /// The step that failed, if one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<usize>,
    /// Steps whose value edit was put back (by the rollback, or by an `undo` step of the batch itself).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rolled_back: Vec<usize>,
    /// Steps a rollback was asked to put back and could not, or that cannot be put back (a press, a key, a menu choice).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_rolled_back: Vec<usize>,
    /// Set by the daemon, never by a client: the batch has no end of its own (another began first, or the session closed).
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut_short: bool,
}

fn is_false(b: &bool) -> bool { !*b }

impl BatchSummary {
    /// The audit line's detail: counts and step numbers only, never a value or a text.
    pub fn detail(&self) -> String {
        let list = |v: &[usize]| v.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        let mut s = format!("ran={} of {} rollback={}", self.ran, self.planned, self.rollback);
        if let Some(f) = self.failed_at { s.push_str(&format!(" failed_at={f}")); }
        if !self.rolled_back.is_empty() { s.push_str(&format!(" rolled_back={}", list(&self.rolled_back))); }
        if !self.not_rolled_back.is_empty() { s.push_str(&format!(" not_rolled_back={}", list(&self.not_rolled_back))); }
        if self.cut_short { s.push_str(" cut_short=true"); }
        s
    }
}
