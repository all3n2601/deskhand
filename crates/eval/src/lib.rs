//! deskhand-eval: a deterministic task suite and harness for scoring agents.
//!
//! Every task runs against an in-memory fake app (no real apps, no randomness, no
//! network), so a score means the same thing on every machine and every run. Each run is
//! recorded as a trace and replayed to prove it reproduces exactly.
mod agents;
mod scenarios;
mod suite;

pub use agents::{Agent, AgentResult, ReadOnceAgent, RoleAgent, ScriptedAgent};
pub use scenarios::{build_platform, Variant};
pub use suite::{
    drift_tasks, render, run_drift, run_suite, run_task, run_task_with, tasks, DriftRow, AgentSummary, Goal, Intent, Sel, SuiteReport, Task, TaskResult,
};
