//! What a check is, what it needs, what it answers, and the one rule that decides whether it runs.
use serde_json::{json, Map, Value};

/// The schema of one check's evidence file (`<results>/<id>.json`). Bump on a change a reader would notice.
pub const RESULT_SCHEMA: &str = "deskhand.selftest.result/1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pass,
    Fail,
    Skip,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::Fail => "fail",
            Status::Skip => "skip",
        }
    }
    pub fn parse(s: &str) -> Option<Status> {
        match s {
            "pass" => Some(Status::Pass),
            "fail" => Some(Status::Fail),
            "skip" => Some(Status::Skip),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Status::Pass => "PASS",
            Status::Fail => "FAIL",
            Status::Skip => "SKIP",
        }
    }
}

/// What a check found: a status, one line saying why, and whatever it wants kept as evidence.
#[derive(Debug, Clone)]
pub struct Verdict {
    pub status: Status,
    pub reason: String,
    pub evidence: Map<String, Value>,
}

impl Verdict {
    pub fn pass(reason: impl Into<String>) -> Self { Self { status: Status::Pass, reason: reason.into(), evidence: Map::new() } }
    pub fn fail(reason: impl Into<String>) -> Self { Self { status: Status::Fail, reason: reason.into(), evidence: Map::new() } }
    pub fn skip(reason: impl Into<String>) -> Self { Self { status: Status::Skip, reason: reason.into(), evidence: Map::new() } }
    /// Pass when `ok`, else fail with `why_not`.
    pub fn check(ok: bool, pass: impl Into<String>, why_not: impl Into<String>) -> Self {
        if ok { Self::pass(pass) } else { Self::fail(why_not) }
    }
    pub fn with(mut self, key: &str, v: impl Into<Value>) -> Self {
        self.evidence.insert(key.to_string(), v.into());
        self
    }
}

/// What a check needs from the sitting. The skip rule reads only this, so a check cannot forget to declare it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Needs {
    /// Brings an app to the front and moves the pointer: asked for, step by step, and never without a person at the keyboard.
    pub foreground: bool,
    /// The person has to do something (type, press Escape): needs an interactive terminal.
    pub person: bool,
    /// An MCP tool that must be in the daemon's tool list, else the check is skipped (not failed).
    pub tool: Option<&'static str>,
    /// Runs a script under `extension/test` in a throwaway Chrome for Testing: needs the repo and `--no-browser` not given.
    pub browser: bool,
    /// Needs the scratch TextEdit document and the private daemon (every native check).
    pub desktop: bool,
    /// Runs again on every sitting even when an earlier one passed (the run-wide focus-steal count).
    pub always: bool,
}

/// One live check: a small module's entry point plus what the registry and the summary need to know about it.
pub struct Check {
    /// Stable id, also the evidence file's name: `r3.8-undo`.
    pub id: &'static str,
    /// The roadmap rows it gives evidence for, as `docs/roadmap.md` names them.
    pub rows: &'static [&'static str],
    pub title: &'static str,
    pub needs: Needs,
    pub run: fn(&mut super::Ctx) -> Verdict,
}

/// The facts the skip rule decides on, gathered once per sitting.
#[derive(Debug, Clone, Default)]
pub struct Gate {
    pub only: Vec<String>,
    pub skip: Vec<String>,
    pub rerun: bool,
    /// Ids that passed on an earlier sitting with this results directory, by this same build.
    pub passed_before: Vec<String>,
    pub interactive: bool,
    pub no_foreground: bool,
    pub no_browser: bool,
    pub no_desktop: bool,
    pub have_repo: bool,
    /// The daemon's tool names, `None` when the list could not be read (then no check is skipped for a tool).
    pub tools: Option<Vec<String>>,
}

fn named(list: &[String], c: &Check) -> bool {
    list.iter().any(|x| x == c.id || c.rows.iter().any(|r| r.eq_ignore_ascii_case(x)))
}

/// Why `c` does not run this sitting, or `None` to run it. Order matters: the first reason is the one reported.
pub fn skip_reason(c: &Check, g: &Gate) -> Option<String> {
    if !g.only.is_empty() && !named(&g.only, c) {
        return Some("not in --only".into());
    }
    if named(&g.skip, c) {
        return Some("named in --skip".into());
    }
    if !g.rerun && !c.needs.always && g.passed_before.iter().any(|p| p == c.id) {
        return Some("passed on an earlier sitting (resume); --rerun runs it again".into());
    }
    if c.needs.desktop && g.no_desktop {
        return Some("--no-desktop: the native checks are off for this sitting".into());
    }
    if c.needs.browser && g.no_browser {
        return Some("--no-browser".into());
    }
    if c.needs.browser && !g.have_repo {
        return Some("needs the repository (extension/test): run from the repo root or pass --repo".into());
    }
    if c.needs.foreground && g.no_foreground {
        return Some("--no-foreground: this check brings an app forward".into());
    }
    if (c.needs.foreground || c.needs.person) && !g.interactive {
        return Some("needs a person at an interactive terminal (stdin is not a terminal)".into());
    }
    if let (Some(t), Some(tools)) = (c.needs.tool, &g.tools) {
        if !tools.iter().any(|x| x == t) {
            return Some(format!("the daemon has no `{t}` tool on this build"));
        }
    }
    None
}

/// One check's evidence file, as written to `<results>/<id>.json`.
#[derive(Debug, Clone)]
pub struct CheckResult {
    pub id: String,
    pub rows: Vec<String>,
    pub title: String,
    pub status: Status,
    pub reason: String,
    pub started_unix_ms: u64,
    pub duration_ms: u64,
    pub front_before: Option<String>,
    pub front_after: Option<String>,
    /// Foreground steps the person said yes to during this check.
    pub foreground_steps: u32,
    pub evidence: Map<String, Value>,
    /// The tool calls the check made, in order: name, arguments, whether the answer was an error, and the answer (cut).
    pub calls: Vec<Value>,
    /// The build that ran it (`selftest::build_id`): a pass by another build does not count as passed on resume.
    pub build: String,
}

impl CheckResult {
    pub fn to_json(&self) -> Value {
        json!({
            "schema": RESULT_SCHEMA,
            "id": self.id,
            "rows": self.rows,
            "title": self.title,
            "status": self.status.as_str(),
            "reason": self.reason,
            "started_unix_ms": self.started_unix_ms,
            "duration_ms": self.duration_ms,
            "front_before": self.front_before,
            "front_after": self.front_after,
            "foreground_steps": self.foreground_steps,
            "evidence": Value::Object(self.evidence.clone()),
            "calls": self.calls,
            "deskhand_version": env!("CARGO_PKG_VERSION"),
            "build": self.build,
        })
    }

    /// Read back what `to_json` wrote: `None` for anything that is not one of ours (another schema, a broken file).
    pub fn from_json(v: &Value) -> Option<CheckResult> {
        if v.get("schema")?.as_str()? != RESULT_SCHEMA {
            return None;
        }
        let strs = |k: &str| v.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        Some(CheckResult {
            id: v.get("id")?.as_str()?.to_string(),
            rows: strs("rows"),
            title: v.get("title").and_then(Value::as_str).unwrap_or_default().to_string(),
            status: Status::parse(v.get("status")?.as_str()?)?,
            reason: v.get("reason").and_then(Value::as_str).unwrap_or_default().to_string(),
            started_unix_ms: v.get("started_unix_ms").and_then(Value::as_u64).unwrap_or(0),
            duration_ms: v.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
            front_before: v.get("front_before").and_then(Value::as_str).map(String::from),
            front_after: v.get("front_after").and_then(Value::as_str).map(String::from),
            foreground_steps: v.get("foreground_steps").and_then(Value::as_u64).unwrap_or(0) as u32,
            evidence: v.get("evidence").and_then(Value::as_object).cloned().unwrap_or_default(),
            calls: v.get("calls").and_then(Value::as_array).cloned().unwrap_or_default(),
            build: v.get("build").and_then(Value::as_str).unwrap_or("unknown").to_string(),
        })
    }
}
