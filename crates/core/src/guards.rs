//! The engine's state for the taint guard and the shadow policy, kept in one field so the engine's own
//! struct changes by one line. Decisions live in `taint` and `shadow`; this holds what they need between
//! calls.
use crate::{ShadowConfig, ShadowHit, TaintConfig, TaintMode, TaintState};

/// Shadow hits kept for the audit log to collect. A `Local` engine has no log to drain them, so the list is
/// bounded (the counters in `metrics` keep the full count).
const MAX_PENDING: usize = 256;

#[derive(Default)]
pub(crate) struct Guards {
    pub taint: TaintConfig,
    /// What the enforced guard knows, per session.
    pub state: TaintState,
    pub shadow: ShadowConfig,
    /// What the shadow guard knows. Separate from `state`: it must never change what `state` says.
    pub shadow_state: TaintState,
    /// Hits not yet collected.
    pub pending: Vec<ShadowHit>,
}

impl Guards {
    pub fn tracks(&self) -> bool { self.taint.mode != TaintMode::Off }

    /// The session is tainted and the guard enforces: the risky gate behaves as `deny`, cross-app is refused.
    pub fn escalated(&self, actor: &str) -> bool { self.taint.mode == TaintMode::Enforce && self.state.is_tainted(actor) }

    /// The session is tainted and the guard only warns.
    pub fn warns(&self, actor: &str) -> bool { self.taint.mode == TaintMode::Warn && self.state.is_tainted(actor) }

    /// Whether the shadow guard has a stricter taint rule to preview (one that enforces what the real one does not).
    pub fn shadow_taint(&self) -> bool { self.shadow.taint && self.taint.mode != TaintMode::Enforce }

    pub fn push(&mut self, hit: ShadowHit) {
        if self.pending.len() >= MAX_PENDING { self.pending.remove(0); }
        self.pending.push(hit);
    }
}
