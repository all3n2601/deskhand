use serde::{Deserialize, Serialize};

/// Counters the plan's benchmarks read from. Plain integers; the engine owns them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metrics {
    pub reads: u64,
    pub read_bytes: u64,
    pub read_ms: u64,
    pub actions: u64,
    pub action_ms: u64,
    pub unverified_actions: u64,
    pub verify_failures: u64,
    pub focus_steals: u64,
    pub policy_blocks: u64,
    /// Audit entries that could not be written after the fact (the action had already run).
    pub audit_failures: u64,
}
