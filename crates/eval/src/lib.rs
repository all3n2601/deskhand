//! deskhand-eval: a deterministic task suite and harness for scoring agents.
//!
//! Every task runs against an in-memory fake app (no real apps, no randomness, no
//! network), so a score means the same thing on every machine and every run. Each run is
//! recorded as a trace and replayed to prove it reproduces exactly.
//!
//! The browser tasks (`web_tasks`) run the same way against a fake browser (`web`) connected to the real browser bridge.
mod agents;
mod apply;
pub mod leaderboard;
pub mod llm;
pub mod realapps;
pub mod results;
#[doc(hidden)]
pub mod testkit;
mod browser;
mod scenarios;
mod suite;
pub mod web;

pub use apply::{render_apply, run_apply, run_apply_all, run_vanished, ApplyReport, ApplyRun, Reader, VanishedRun};
pub use llm::{run_llm_suite, run_llm_web};
pub use agents::{Agent, AgentResult, ReadOnceAgent, RoleAgent, ScriptedAgent};
pub use browser::{render_web, replay_web, run_web, run_web_task, stable_jsonl, violations, web_tasks, WebAgent, WebReport, WebResult, WebStep, WebSummary, WebTask};
pub use scenarios::{build_platform, Variant};
pub use suite::{
    drift_tasks, render, run_drift, run_suite, run_task, run_task_with, tasks, DriftRow, AgentSummary, Goal, Intent, Sel, SuiteReport, Task, TaskResult,
};
