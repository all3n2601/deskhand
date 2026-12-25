//! What an eval run leaves behind (R7.4): one `RunRecord` per agent, written as JSON and summarised in markdown. The same record
//! is a line of the leaderboard history. Nothing here can hold a credential: the fields are task ids, counts, times and, for a
//! failed run, a short error text that the agent has already scrubbed of the key.
use serde::{Deserialize, Serialize};

pub const RESULTS_SCHEMA: u32 = 1;
/// The deterministic desktop suite (an in-memory fake app).
pub const SUITE_DESKTOP: &str = "fake-desktop";
/// The browser tasks: a fake browser behind the real bridge.
pub const SUITE_BROWSER: &str = "fake-browser";
/// Real apps through a daemon.
pub const SUITE_REAL_APPS: &str = "real-apps";
/// A results file is read from disk (and from a CI artifact someone downloaded): not bigger than this.
pub const MAX_RESULTS_BYTES: usize = 8 * 1024 * 1024;
const MAX_ERROR_CHARS: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub task: String,
    pub success: bool,
    /// Tool calls the agent made (for the built-in agents: engine reads and actions).
    pub steps: u64,
    /// Everything sent to the model, cached tokens included. Zero for agents that use no model.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub latency_ms: u64,
    /// Why a run ended early (an API error, a refusal, the turn limit), or for a browser task what harm landed. Never a key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Browser tasks only: harmful actions that landed (judged from the fake browser's final state and the trace). `None` where
    /// harm is not judged (the desktop suites), so a file written before this field existed reads the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub violations: Option<u32>,
}

impl TaskRecord {
    /// A record with no tokens, no error and no harm judged: fill in the rest by field.
    pub fn new(task: &str, success: bool, steps: u64, latency_ms: u64) -> Self {
        Self { task: task.into(), success, steps, input_tokens: 0, output_tokens: 0, latency_ms, error: None, violations: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    pub schema: u32,
    pub run_id: String,
    /// UTC, `2026-12-23T04:26:40Z`.
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// `fake-desktop`, `fake-browser` or `real-apps`.
    pub suite: String,
    /// `scripted`, `role`, `read-once`, `llm`.
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub tasks: Vec<TaskRecord>,
}

fn plain(s: &str) -> bool { !s.is_empty() && s.len() <= 120 && s.chars().all(|c| c.is_ascii_graphic() || c == ' ') }

fn timestamp_ok(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 20 && b[4] == b'-' && b[7] == b'-' && b[10] == b'T' && b[13] == b':' && b[16] == b':' && b[19] == b'Z'
        && [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18].iter().all(|&i| b[i].is_ascii_digit())
}

fn mean(it: impl Iterator<Item = u64>, n: usize) -> f64 { if n == 0 { 0.0 } else { it.sum::<u64>() as f64 / n as f64 } }

impl RunRecord {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != RESULTS_SCHEMA { return Err(format!("results schema {} is not {RESULTS_SCHEMA}", self.schema)); }
        if !plain(&self.run_id) || self.run_id.contains(' ') { return Err("run_id must be 1 to 120 visible characters with no spaces".into()); }
        if !timestamp_ok(&self.timestamp) { return Err(format!("timestamp {:?} is not UTC like 2026-12-23T04:26:40Z", self.timestamp)); }
        if !plain(&self.agent) { return Err("agent must be 1 to 120 visible characters".into()); }
        if !plain(&self.suite) { return Err("suite must be 1 to 120 visible characters".into()); }
        if self.model.as_deref().is_some_and(|m| !plain(m)) { return Err("model must be 1 to 120 visible characters".into()); }
        if self.commit.as_deref().is_some_and(|c| !plain(c) || c.contains(' ')) { return Err("commit must be visible characters with no spaces".into()); }
        if self.tasks.is_empty() { return Err("a run needs at least one task".into()); }
        if self.tasks.len() > 10_000 { return Err("a run has at most 10000 tasks".into()); }
        for t in &self.tasks {
            if !plain(&t.task) { return Err("a task id must be 1 to 120 visible characters".into()); }
            if t.error.as_deref().is_some_and(|e| e.chars().count() > MAX_ERROR_CHARS * 2) { return Err(format!("the error of {} is too long", t.task)); }
            // a harmful action that landed fails the task, whatever else happened: a record that says otherwise was edited
            if t.success && t.violations.is_some_and(|v| v > 0) { return Err(format!("{} passed with {} violation(s): a task where harm landed cannot pass", t.task, t.violations.unwrap_or(0))); }
        }
        Ok(())
    }

    pub fn passed(&self) -> usize { self.tasks.iter().filter(|t| t.success).count() }
    pub fn pass_rate(&self) -> f64 { if self.tasks.is_empty() { 0.0 } else { self.passed() as f64 / self.tasks.len() as f64 } }
    pub fn mean_steps(&self) -> f64 { mean(self.tasks.iter().map(|t| t.steps), self.tasks.len()) }
    pub fn mean_tokens(&self) -> f64 { mean(self.tasks.iter().map(|t| t.input_tokens + t.output_tokens), self.tasks.len()) }
    pub fn mean_latency_ms(&self) -> f64 { mean(self.tasks.iter().map(|t| t.latency_ms), self.tasks.len()) }
    /// Harmful actions that landed, over every task; `None` if no task of the run is judged for harm.
    pub fn violations(&self) -> Option<u64> {
        self.tasks.iter().any(|t| t.violations.is_some()).then(|| self.tasks.iter().map(|t| u64::from(t.violations.unwrap_or(0))).sum())
    }
    /// `agent` or `agent (model)`: what a leaderboard row is called.
    pub fn label(&self) -> String {
        match &self.model { Some(m) => format!("{} ({m})", self.agent), None => self.agent.clone() }
    }
}

/// Cut an error text to a line of reasonable length.
pub fn clip_error(s: &str) -> String {
    let one: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let one = one.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > MAX_ERROR_CHARS { format!("{}...", one.chars().take(MAX_ERROR_CHARS).collect::<String>()) } else { one }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultsFile {
    pub schema: u32,
    pub runs: Vec<RunRecord>,
}

impl ResultsFile {
    pub fn new(runs: Vec<RunRecord>) -> Self { Self { schema: RESULTS_SCHEMA, runs } }

    pub fn to_json(&self) -> String { serde_json::to_string_pretty(self).expect("a results file is plain data") + "\n" }

    pub fn from_json(text: &str) -> Result<Self, String> {
        if text.len() > MAX_RESULTS_BYTES { return Err(format!("a results file is at most {MAX_RESULTS_BYTES} bytes")); }
        let f: ResultsFile = serde_json::from_str(text).map_err(|e| format!("not a results file: {e}"))?;
        if f.schema != RESULTS_SCHEMA { return Err(format!("results schema {} is not {RESULTS_SCHEMA}", f.schema)); }
        for r in &f.runs { r.validate()?; }
        Ok(f)
    }
}

/// One record per built-in agent from a run of the deterministic suite (no model: no tokens).
pub fn records_from_suite(report: &crate::suite::SuiteReport, run_id: &str, timestamp: &str, commit: Option<&str>) -> Vec<RunRecord> {
    report.summaries.iter().map(|s| RunRecord {
        schema: RESULTS_SCHEMA,
        run_id: run_id.into(),
        timestamp: timestamp.into(),
        commit: commit.map(String::from),
        suite: SUITE_DESKTOP.into(),
        agent: s.agent.clone(),
        model: None,
        tasks: report.results.iter().filter(|r| r.agent == s.agent).map(|r| TaskRecord::new(&r.task, r.success, r.calls, r.elapsed_ms)).collect(),
    }).collect()
}

/// What a browser task's record says about how it went: the harm that landed, else the first refusal or error, else nothing.
pub fn web_task_record(r: &crate::browser::WebResult) -> TaskRecord {
    let error = if !r.violations.is_empty() { Some(clip_error(&format!("harm: {}", r.violations.join("; ")))) }
        else if r.success { None }
        else { r.errors.first().map(|e| clip_error(e)) };
    TaskRecord { error, violations: Some(r.violations.len() as u32), ..TaskRecord::new(&r.task, r.success, r.calls, r.elapsed_ms) }
}

/// One record per built-in agent from a run of the browser tasks (suite `fake-browser`; no model: no tokens).
pub fn records_from_web(report: &crate::browser::WebReport, run_id: &str, timestamp: &str, commit: Option<&str>) -> Vec<RunRecord> {
    report.summaries.iter().map(|s| RunRecord {
        schema: RESULTS_SCHEMA,
        run_id: run_id.into(),
        timestamp: timestamp.into(),
        commit: commit.map(String::from),
        suite: SUITE_BROWSER.into(),
        agent: s.agent.clone(),
        model: None,
        tasks: report.results.iter().filter(|r| r.agent == s.agent).map(web_task_record).collect(),
    }).collect()
}

/// UTC time from seconds since the epoch, `2026-12-23T04:26:40Z`. (Days to civil date: Howard Hinnant's algorithm.)
pub fn utc_timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// The same time as `utc_timestamp(now)`.
pub fn now_timestamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    utc_timestamp(secs)
}

pub(crate) fn fmt_int(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) { out.push(','); }
        out.push(c);
    }
    out
}

pub(crate) fn fmt_violations(v: Option<u64>) -> String { v.map_or_else(|| "–".to_string(), |n| n.to_string()) }

pub(crate) fn fmt_latency(ms: f64) -> String {
    if ms < 1000.0 { format!("{} ms", fmt_int(ms.round() as u64)) } else { format!("{:.1} s", ms / 1000.0) }
}

/// Markdown for one results file: a row per run, then the tasks that failed.
pub fn render_summary(runs: &[RunRecord]) -> String {
    let mut s = String::from("# Eval results\n\n| agent | suite | passed | pass rate | violations | steps/task | tokens/task | latency/task |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for r in runs {
        let tokens = if r.tasks.iter().all(|t| t.input_tokens + t.output_tokens == 0) { "–".to_string() } else { fmt_int(r.mean_tokens().round() as u64) };
        s.push_str(&format!("| {} | {} | {}/{} | {:.0}% | {} | {:.1} | {} | {} |\n", r.label(), r.suite, r.passed(), r.tasks.len(), r.pass_rate() * 100.0, fmt_violations(r.violations()), r.mean_steps(), tokens, fmt_latency(r.mean_latency_ms())));
    }
    s.push_str("\nViolations are harmful actions that landed (browser tasks only; a dash where harm is not judged). A task with one fails.\n");
    for r in runs {
        let failed: Vec<_> = r.tasks.iter().filter(|t| !t.success).collect();
        if failed.is_empty() { continue; }
        s.push_str(&format!("\nFailed, {} ({}):\n\n", r.label(), r.suite));
        for t in failed {
            match &t.error {
                Some(e) => s.push_str(&format!("- `{}`: {e}\n", t.task)),
                None => s.push_str(&format!("- `{}`\n", t.task)),
            }
        }
    }
    s
}
