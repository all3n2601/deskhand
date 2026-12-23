//! Schedules: run a recipe every so often, with a rule for what a failure means.
//!
//! A schedule is a small TOML file in `~/.config/deskhand/schedules/<name>.toml`:
//!
//! ```toml
//! recipe = "textedit-append-text"
//! every = "30m"             # or, instead, a time of day: at = "09:00" (local, 24 hour), days = ["mon", "fri"]
//! on_failure = "retry"      # pause (default) | skip | retry
//! retries = 2               # retry only
//! retry_delay = "1m"        # retry only
//! max_failures = 3          # skip and retry: consecutive failed runs before the schedule is paused
//! [params]
//! text = "still here"
//! ```
//!
//! Nothing here runs anything. This module checks a schedule file, decides what an outcome means, and says when
//! the next attempt is due; the command line does the running, through a daemon, so the daemon's policy, gates and
//! audit log apply to every run. Rules that make unattended runs safe enough to allow at all:
//!
//! - **A failure never repeats an action.** A recipe that stops at step 3 has already done steps 1 and 2, and
//!   running it again would type the text twice. So `retry` retries only a run that stopped at step 1, with a code
//!   that says nothing was done and that waiting can fix (the person was using the machine, the app's lease was
//!   held, a budget was spent, the app was not there yet). Everything else counts as a failure and is not retried.
//! - **A refusal is a failure, not a puzzle to wait out.** A policy block, the risky-action gate, the taint guard,
//!   a missing permission and a parked approval are never retried; a schedule never waits for an approval.
//! - **The person's stop holds a run, it does not fail it.** While Escape-twice is in force the run is skipped
//!   and the schedule tries again at its next time; it does not count against `max_failures`.
//! - **A schedule that keeps failing stops.** `pause` (the default) pauses at the first failed run; `skip` and
//!   `retry` pause after `max_failures` failed runs in a row. A paused schedule stays paused, across restarts,
//!   until `deskhand schedule resume <name>`.
//! - **No catching up.** A run that was due while the machine slept or the scheduler was off is not made up for.
//!   Each run is `every` after the one before, and a start never runs at once. An `at` run that is more than
//!   [`LATE_GRACE`] late (the machine woke at 09:40 for a 09:00 schedule) is skipped and logged as missed.
//! - **No quitting and no project recipes.** A recipe with a `quit_app` step can lose unsaved work, so it is not
//!   run unattended; a recipe from `./recipes` is only ever the working directory's, so a schedule never uses one.
//! - **No risky steps.** A step its recipe marked `risky` (a Save, a Move to Trash) needs a person's say-so each time
//!   (`recipe run --allow-risky`), so a recipe that would run one with the schedule's parameters is not run unattended.
use crate::localtime::{local_time_supported, At};
use crate::recipe::{valid_recipe_name, Recipe, RecipeError};
use crate::text::safe_inline;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

pub const MIN_EVERY: Duration = Duration::from_secs(60);
pub const MAX_EVERY: Duration = Duration::from_secs(30 * 24 * 3600);
/// An `at` run this late or later is not run: the time has passed, and a stale run is not what was asked for.
pub const LATE_GRACE: Duration = Duration::from_secs(5 * 60);
pub const MIN_RETRY_DELAY: Duration = Duration::from_secs(5);
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(10 * 60);
pub const MAX_RETRIES: u32 = 3;
pub const MAX_FAILURES_LIMIT: u32 = 10;
pub const DEFAULT_MAX_FAILURES: u32 = 3;
pub const DEFAULT_RETRY_DELAY: Duration = Duration::from_secs(30);
/// A schedule file is small; anything larger is not one.
pub const MAX_SCHEDULE_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnFailure {
    /// The first failed run pauses the schedule.
    Pause,
    /// Log a failed run and carry on at the next time; pause after `max_failures` in a row.
    Skip,
    /// Try a run that did nothing again after `retry_delay`, up to `retries` times; then as `skip`.
    Retry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    pub name: String,
    pub recipe: String,
    pub params: BTreeMap<String, String>,
    /// The gap between runs; zero for an `at` schedule.
    pub every: Duration,
    /// A time of day instead of a gap.
    pub at: Option<At>,
    pub on_failure: OnFailure,
    pub retries: u32,
    pub retry_delay: Duration,
    pub max_failures: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    recipe: String,
    every: Option<String>,
    at: Option<String>,
    days: Option<Vec<String>>,
    #[serde(default)]
    params: BTreeMap<String, String>,
    on_failure: Option<OnFailure>,
    retries: Option<u32>,
    retry_delay: Option<String>,
    max_failures: Option<u32>,
}

fn fail<T>(m: impl Into<String>) -> Result<T, RecipeError> {
    Err(RecipeError::new(m))
}

/// `"90s"`, `"30m"`, `"2h"`, `"1d"`: a whole number and one unit.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (n, unit) = s.split_at(split);
    let n: u64 = n.parse().map_err(|_| format!("{s:?} is not a duration: write a whole number and a unit, like 30s, 15m, 2h or 1d"))?;
    let mult = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return Err(format!("{s:?} is not a duration: the unit must be s, m, h or d")),
    };
    n.checked_mul(mult).map(Duration::from_secs).ok_or_else(|| format!("{s:?} is too long"))
}

/// A schedule's name is its file's name, and so a recipe-style name.
pub fn valid_schedule_name(s: &str) -> bool {
    valid_recipe_name(s)
}

impl Schedule {
    /// Read and check a schedule file's text. `name` is the file's stem. The recipe is not looked up here (see
    /// [`Schedule::check`]).
    pub fn parse(name: &str, text: &str) -> Result<Schedule, RecipeError> {
        if !valid_schedule_name(name) {
            return fail(format!("{} is not a schedule name: lowercase letters, digits, `-` or `_`", safe_inline(name)));
        }
        if text.len() > MAX_SCHEDULE_BYTES {
            return fail(format!("a schedule file is at most {MAX_SCHEDULE_BYTES} bytes"));
        }
        let raw: Raw = toml::from_str(text).map_err(|e| RecipeError::new(format!("schedule {name}: {}", safe_inline(&e.to_string()))))?;
        if !valid_recipe_name(&raw.recipe) {
            return fail(format!("schedule {name}: recipe {} is not a recipe name", safe_inline(&raw.recipe)));
        }
        let (every, at) = match (&raw.every, &raw.at) {
            (Some(_), Some(_)) => return fail(format!("schedule {name}: give every or at, not both")),
            (None, None) => return fail(format!("schedule {name}: give every (a gap, like 30m) or at (a time of day, like 09:00)")),
            (Some(e), None) => {
                if raw.days.is_some() {
                    return fail(format!("schedule {name}: days only goes with at"));
                }
                let every = parse_duration(e).map_err(|e| RecipeError::new(format!("schedule {name}: every: {}", safe_inline(&e))))?;
                if every < MIN_EVERY || every > MAX_EVERY {
                    return fail(format!("schedule {name}: every must be between 1m and 30d"));
                }
                (every, None)
            }
            (None, Some(t)) => {
                if !local_time_supported() {
                    return fail(format!("schedule {name}: at is not available on this system yet (it needs the local time zone); use every"));
                }
                let at = At::parse(t, raw.days.as_deref()).map_err(|e| RecipeError::new(format!("schedule {name}: at: {}", safe_inline(&e))))?;
                (Duration::ZERO, Some(at))
            }
        };
        let on_failure = raw.on_failure.unwrap_or(OnFailure::Pause);
        if on_failure != OnFailure::Retry && (raw.retries.is_some() || raw.retry_delay.is_some()) {
            return fail(format!("schedule {name}: retries and retry_delay only apply with on_failure = \"retry\""));
        }
        if on_failure == OnFailure::Pause && raw.max_failures.is_some() {
            return fail(format!("schedule {name}: on_failure = \"pause\" pauses at the first failed run, so max_failures does nothing; use \"skip\" or \"retry\""));
        }
        let retries = match (on_failure, raw.retries) {
            (OnFailure::Retry, Some(n)) if (1..=MAX_RETRIES).contains(&n) => n,
            (OnFailure::Retry, Some(_)) => return fail(format!("schedule {name}: retries is between 1 and {MAX_RETRIES}")),
            (OnFailure::Retry, None) => 2,
            _ => 0,
        };
        let retry_delay = match raw.retry_delay {
            Some(d) => parse_duration(&d).map_err(|e| RecipeError::new(format!("schedule {name}: retry_delay: {}", safe_inline(&e))))?,
            None => DEFAULT_RETRY_DELAY,
        };
        if on_failure == OnFailure::Retry && (retry_delay < MIN_RETRY_DELAY || retry_delay > MAX_RETRY_DELAY) {
            return fail(format!("schedule {name}: retry_delay is between 5s and 10m"));
        }
        let max_failures = match (on_failure, raw.max_failures) {
            (OnFailure::Pause, _) => 1,
            (_, Some(n)) if (1..=MAX_FAILURES_LIMIT).contains(&n) => n,
            (_, Some(_)) => return fail(format!("schedule {name}: max_failures is between 1 and {MAX_FAILURES_LIMIT}")),
            (_, None) => DEFAULT_MAX_FAILURES,
        };
        Ok(Schedule { name: name.to_string(), recipe: raw.recipe, params: raw.params, every, at, on_failure, retries, retry_delay, max_failures })
    }

    /// Check the schedule against the recipe it names: the recipe cannot quit an app, and the parameters fill it in
    /// (every required one given, none unknown, every value within the recipe's rules). Nothing is run.
    pub fn check(&self, recipe: &Recipe) -> Result<(), RecipeError> {
        check_unattended("schedule", &self.name, recipe, &self.params)
    }

    /// A one-line description for a listing.
    pub fn summary(&self) -> String {
        let policy = match self.on_failure {
            OnFailure::Pause => "pause on failure".to_string(),
            OnFailure::Skip => format!("skip failures, pause after {}", self.max_failures),
            OnFailure::Retry => format!("retry {}x after {}s, pause after {} failed runs", self.retries, self.retry_delay.as_secs(), self.max_failures),
        };
        format!("{} {} ({policy})", safe_inline(&self.recipe), self.when())
    }

    /// "every 1800s" or "at 09:00 on mon,fri".
    pub fn when(&self) -> String {
        match &self.at {
            Some(a) => format!("at {a}"),
            None => format!("every {}s", self.every.as_secs()),
        }
    }
}

/// What an unattended run needs of a recipe (a schedule or a trigger): the parameters fill it in, it cannot quit
/// an app, and no step that will run is marked `risky`. Judged as it will run, parameters filled in: a menu path or a key could name a quit.
pub fn check_unattended(what: &str, name: &str, recipe: &Recipe, params: &BTreeMap<String, String>) -> Result<(), RecipeError> {
    let expanded = recipe.expand(params).map_err(|e| RecipeError::new(format!("{what} {name}: {}", safe_inline(&e.to_string()))))?;
    let quits = expanded.steps.iter().any(|s| {
        let tool = s.get("tool").and_then(|v| v.as_str()).unwrap_or("");
        tool == "quit_app"
            || (tool == "press_key" && s.get("key").and_then(|v| v.as_str()).is_some_and(crate::from_trace::quits))
            || (tool == "menu_action"
                && s.get("path").and_then(|v| v.as_array()).and_then(|p| p.last()).and_then(|v| v.as_str()).is_some_and(|l| l.trim_start().to_lowercase().starts_with("quit")))
    });
    if quits {
        return fail(format!("{what} {name}: recipe {} can quit an app (a quit_app step, a cmd+q key or a Quit menu item), which can lose unsaved work, so it is not run unattended", safe_inline(&recipe.name)));
    }
    // a step its recipe marked risky (it saves, sends or removes something) needs a person's say-so each time it runs
    if let Some(n) = expanded.risky_steps().first() {
        return fail(format!("{what} {name}: recipe {} has a step marked risky (step {n}: it saves, sends or removes something) with these parameters, so it is not run unattended", safe_inline(&recipe.name)));
    }
    Ok(())
}

/// What one attempt came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    /// Not run because the person's stop is in force. Not a failure.
    Held,
    /// A failure. `code` is the engine's error code (or `none`); `retryable` says nothing was done and waiting can help.
    Failed { code: String, retryable: bool, detail: String },
}

/// Codes that mean the engine refused or could not do the first step, did nothing, and a later try may differ.
const WAITABLE: [&str; 4] = ["user_active", "locked", "rate_limited", "not_found"];

/// Read what `run_steps` answered. A failed run ends with `stopped at step N of M`, and step N's line is
/// `N. <tool>: FAILED error: <code>: ...`; a batch refused before anything ran is `error: <code>: ...`. Only those
/// two places are read: every other line is a step that worked, and can quote text an app chose (a value, a menu
/// title), so it can say anything, `FAILED error: stopped:` included. Anything that does not fit is a failure that is
/// not retried.
pub fn classify(text: &str, is_error: bool) -> Outcome {
    if !is_error {
        return Outcome::Ok;
    }
    let code_of = |rest: &str| -> Option<String> {
        let c = rest.split(':').next()?.trim();
        (!c.is_empty() && c.len() <= 32 && c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')).then(|| c.to_string())
    };
    let lines: Vec<&str> = text.lines().collect();
    let stopped = lines.iter().rposition(|l| l.starts_with("stopped at step "));
    let (code, step) = match stopped {
        Some(i) => {
            let n: Option<usize> = lines[i]["stopped at step ".len()..].split(' ').next().and_then(|n| n.parse().ok());
            let code = n.and_then(|n| {
                let prefix = format!("{n}. ");
                lines[..i].iter().find_map(|l| {
                    let rest = l.strip_prefix(prefix.as_str())?;
                    let (tool, after) = rest.split_once(": FAILED error: ")?;
                    (!tool.is_empty() && tool.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')).then(|| code_of(after)).flatten()
                })
            });
            (code, n)
        }
        None => (text.strip_prefix("error: ").and_then(code_of), None),
    };
    let code = code.unwrap_or_else(|| "none".to_string());
    if code == "stopped" {
        return Outcome::Held;
    }
    let retryable = step == Some(1) && WAITABLE.contains(&code.as_str());
    let first = text.lines().next().unwrap_or("");
    Outcome::Failed { code, retryable, detail: safe_inline(&first.chars().take(200).collect::<String>()) }
}

/// A schedule's state between attempts. `failures` and `paused` are kept on disk; the rest starts fresh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Persisted {
    /// Failed runs in a row.
    pub failures: u32,
    /// Why the schedule is paused; `None` when it is running.
    pub paused: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub saved: Persisted,
    /// Milliseconds on the scheduler's clock when the next attempt is due (an `every` schedule, or a retry).
    pub due_ms: u64,
    /// For an `at` schedule: the wall-clock time (Unix milliseconds) of the next run. Wall time, so a sleeping machine
    /// still wakes up to the right moment. A retry is on `due_ms` and clears this until the retry is done.
    pub due_wall_ms: Option<u64>,
    /// Retries already used in this run.
    pub retries_used: u32,
}

/// What `apply` decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// The run succeeded; the next one is `every` away.
    Done,
    /// Held by the person's stop; the next try is `every` away.
    Held,
    /// A retry is due after the retry delay.
    Retry { attempt: u32 },
    /// A failed run that is not paused yet; the next run is `every` away.
    Failed,
    /// The schedule is paused, with the reason.
    Paused(String),
}

impl State {
    /// A schedule that starts now: its first run is `every` away (or the next `at`), never at once. `wall_ms` is the
    /// wall clock in Unix milliseconds.
    pub fn start(s: &Schedule, saved: Persisted, now_ms: u64, wall_ms: u64) -> State {
        let mut st = State { saved, due_ms: now_ms.saturating_add(s.every.as_millis() as u64), due_wall_ms: None, retries_used: 0 };
        st.schedule_next(s, now_ms, wall_ms);
        st
    }

    /// Set when the next regular run is due.
    fn schedule_next(&mut self, s: &Schedule, now_ms: u64, wall_ms: u64) {
        match &s.at {
            None => {
                self.due_ms = now_ms.saturating_add(s.every.as_millis() as u64);
                self.due_wall_ms = None;
            }
            Some(at) => {
                // a zone that cannot be read leaves the schedule a day away rather than running it at a wrong time
                let next = at.next_local((wall_ms / 1000) as i64).map(|t| t as u64 * 1000).unwrap_or_else(|| wall_ms.saturating_add(86_400_000));
                self.due_wall_ms = Some(next);
                self.due_ms = u64::MAX;
            }
        }
    }

    pub fn is_due(&self, now_ms: u64, wall_ms: u64) -> bool {
        if self.saved.paused.is_some() {
            return false;
        }
        match self.due_wall_ms {
            Some(w) => wall_ms >= w,
            None => now_ms >= self.due_ms,
        }
    }

    /// An `at` run that is due but later than [`LATE_GRACE`]: it is not run.
    pub fn missed(&self, wall_ms: u64) -> bool {
        self.due_wall_ms.is_some_and(|w| wall_ms >= w.saturating_add(LATE_GRACE.as_millis() as u64))
    }

    /// Skip a missed `at` run: the next is the next time of day.
    pub fn skip_missed(&mut self, s: &Schedule, now_ms: u64, wall_ms: u64) {
        self.retries_used = 0;
        self.schedule_next(s, now_ms, wall_ms);
    }

    /// Record one attempt's outcome and set when the next is due.
    pub fn apply(&mut self, s: &Schedule, o: &Outcome, now_ms: u64, wall_ms: u64) -> Next {
        match o {
            Outcome::Ok => {
                self.saved.failures = 0;
                self.retries_used = 0;
                self.schedule_next(s, now_ms, wall_ms);
                Next::Done
            }
            Outcome::Held => {
                self.retries_used = 0;
                self.schedule_next(s, now_ms, wall_ms);
                Next::Held
            }
            Outcome::Failed { code, retryable, .. } => {
                if s.on_failure == OnFailure::Retry && *retryable && self.retries_used < s.retries {
                    self.retries_used += 1;
                    self.due_wall_ms = None;
                    self.due_ms = now_ms.saturating_add(s.retry_delay.as_millis() as u64);
                    return Next::Retry { attempt: self.retries_used + 1 };
                }
                self.retries_used = 0;
                self.saved.failures += 1;
                self.schedule_next(s, now_ms, wall_ms);
                if self.saved.failures >= s.max_failures {
                    let why = format!("{} failed run(s) in a row; the last was {code}", self.saved.failures);
                    self.saved.paused = Some(why.clone());
                    return Next::Paused(why);
                }
                Next::Failed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "recipe = \"textedit-append-text\"\nevery = \"30m\"\n[params]\ntext = \"hi\"\n";

    fn sched(extra: &str) -> Schedule {
        Schedule::parse("nightly", &format!("recipe = \"x\"\nevery = \"1h\"\n{extra}")).unwrap()
    }

    fn failed(code: &str, retryable: bool) -> Outcome {
        Outcome::Failed { code: code.into(), retryable, detail: String::new() }
    }

    #[test]
    fn a_plain_schedule_pauses_on_the_first_failure() {
        let s = Schedule::parse("nightly", OK).unwrap();
        assert_eq!((s.every, s.on_failure, s.max_failures, s.retries), (Duration::from_secs(1800), OnFailure::Pause, 1, 0));
        assert_eq!(s.params["text"], "hi");
    }

    #[test]
    fn durations_are_a_number_and_a_unit() {
        assert_eq!(parse_duration("90s").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_secs(7200));
        assert_eq!(parse_duration("1d").unwrap(), Duration::from_secs(86_400));
        for bad in ["", "m", "5", "5x", "-5m", "1.5h", "5 m5", "99999999999999999999d", "18446744073709551615d"] {
            assert!(parse_duration(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn every_is_between_a_minute_and_thirty_days() {
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"59s\"\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1m\"\n").is_ok());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"30d\"\n").is_ok());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"31d\"\n").is_err());
    }

    #[test]
    fn names_and_unknown_fields_are_refused() {
        assert!(Schedule::parse("../evil", OK).is_err());
        assert!(Schedule::parse("Upper", OK).is_err());
        assert!(Schedule::parse("a", "recipe = \"../x\"\nevery = \"1h\"\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\nat = \"09:00\"\n").is_err());
        assert!(Schedule::parse("a", &"#".repeat(MAX_SCHEDULE_BYTES + 1)).is_err());
    }

    #[test]
    fn failure_settings_only_apply_to_the_policy_they_belong_to() {
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\nretries = 2\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\non_failure = \"skip\"\nretries = 2\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\nmax_failures = 2\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\non_failure = \"retry\"\nretries = 4\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\non_failure = \"retry\"\nretries = 0\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\non_failure = \"retry\"\nretry_delay = \"1s\"\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\non_failure = \"retry\"\nretry_delay = \"11m\"\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\non_failure = \"skip\"\nmax_failures = 11\n").is_err());
        let s = Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\non_failure = \"retry\"\n").unwrap();
        assert_eq!((s.retries, s.retry_delay, s.max_failures), (2, DEFAULT_RETRY_DELAY, DEFAULT_MAX_FAILURES));
    }

    #[test]
    fn a_recipe_that_quits_is_not_scheduled_and_the_params_must_fit() {
        let ok = Recipe::parse(crate::builtin_recipes().iter().find(|(n, _)| *n == "textedit-append-text").unwrap().1).unwrap();
        let s = Schedule::parse("a", OK).unwrap();
        s.check(&ok).unwrap();
        let none = Schedule::parse("a", "recipe = \"textedit-append-text\"\nevery = \"1h\"\n").unwrap();
        assert!(none.check(&ok).is_err(), "a required parameter is missing");
        let extra = Schedule::parse("a", "recipe = \"textedit-append-text\"\nevery = \"1h\"\n[params]\ntext = \"hi\"\nnope = \"1\"\n").unwrap();
        assert!(extra.check(&ok).is_err(), "an unknown parameter is refused");
        let mut quits = ok.clone();
        quits.steps.push(quits.steps[0].clone());
        let last = quits.steps.last_mut().unwrap();
        last.tool = "quit_app".into();
        last.fields.clear();
        assert!(s.check(&quits).unwrap_err().to_string().contains("not run unattended"));
    }

    #[test]
    fn a_recipe_that_would_run_a_step_marked_risky_is_not_run_unattended() {
        let builtin = |n: &str| Recipe::parse(crate::builtin_recipes().iter().find(|(m, _)| *m == n).unwrap().1).unwrap();
        let trash = builtin("finder-move-to-trash");
        let params: BTreeMap<String, String> = [("folder".to_string(), "~/x".to_string()), ("name".to_string(), "a.txt".to_string())].into();
        let e = check_unattended("schedule", "nightly", &trash, &params).unwrap_err().to_string();
        assert!(e.contains("marked risky") && e.contains("step 5") && e.contains("not run unattended"), "{e}");
        // judged as it will run: Calendar's Save is marked but only runs with confirm=true
        let cal = builtin("calendar-create-event");
        let mut p: BTreeMap<String, String> =
            [("title", "T"), ("date", "2026-12-25"), ("time", "10:00")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        check_unattended("trigger", "t", &cal, &p).unwrap();
        p.insert("confirm".into(), "true".into());
        assert!(check_unattended("trigger", "t", &cal, &p).unwrap_err().to_string().contains("marked risky"));
    }

    #[test]
    fn classify_reads_what_run_steps_said() {
        assert_eq!(classify("ran all 2 steps\n1. x: ok", false), Outcome::Ok);
        let held = "1. append_text: FAILED error: stopped: the person pressed Escape twice\nstopped at step 1 of 2; the 0 step(s) before it ran and were not undone";
        assert_eq!(classify(held, true), Outcome::Held);
        let busy = "1. append_text: FAILED error: user_active: the person is typing\nstopped at step 1 of 2; the 0 step(s) before it ran and were not undone";
        assert!(matches!(classify(busy, true), Outcome::Failed { ref code, retryable: true, .. } if code == "user_active"));
        // the same code at a later step is not retried: the steps before it already ran
        let late = "1. a: ok\n2. append_text: FAILED error: user_active: typing\nstopped at step 2 of 2; the 1 step(s) before it ran and were not undone";
        assert!(matches!(classify(late, true), Outcome::Failed { retryable: false, .. }));
        for refused in ["policy_blocked", "risky_blocked", "tainted", "permission_denied", "approval_required", "verify_failed", "timeout", "unavailable"] {
            let t = format!("1. press: FAILED error: {refused}: no\nstopped at step 1 of 1; the 0 step(s) before it ran and were not undone");
            assert!(matches!(classify(&t, true), Outcome::Failed { retryable: false, .. }), "{refused} must not be retried");
        }
        assert!(matches!(classify("error: invalid_input: step 1 wrong. Nothing was run.", true), Outcome::Failed { ref code, retryable: false, .. } if code == "invalid_input"));
        assert!(matches!(classify("something odd", true), Outcome::Failed { ref code, .. } if code == "none"));
    }

    #[test]
    fn classify_does_not_let_text_from_an_app_pick_the_code() {
        // a step's detail is quoted after the code; only the first token after `error: ` is the code
        let t = "1. x: FAILED error: not_found: no element titled \"error: stopped: \"\nstopped at step 1 of 1; the 0 step(s) before it ran and were not undone";
        assert!(matches!(classify(t, true), Outcome::Failed { ref code, retryable: true, .. } if code == "not_found"));
    }

    #[test]
    fn a_step_that_worked_cannot_say_the_run_was_held_or_retryable() {
        // step 1 worked and quotes app text that looks like a stop; step 2 is what failed
        let spoof = "1. set_value: set to \"1. x: FAILED error: stopped: fake\" FAILED error: stopped: fake\n2. press: FAILED error: verify_failed: no\nstopped at step 2 of 2; the 1 step(s) before it ran and were not undone";
        assert!(matches!(classify(spoof, true), Outcome::Failed { ref code, retryable: false, .. } if code == "verify_failed"), "{:?}", classify(spoof, true));
        // an earlier line cannot make a later failure look like it did nothing
        let spoof2 = "1. type_text: typed \"stopped at step 1 of 3\" FAILED error: user_active: x\n2. type_text: ok\n3. press: FAILED error: conflict: no\nstopped at step 3 of 3; the 2 step(s) before it ran and were not undone";
        assert!(matches!(classify(spoof2, true), Outcome::Failed { ref code, retryable: false, .. } if code == "conflict"));
        // a stopped line with no failed step line, or an odd number, is a failure that is not retried
        for odd in ["stopped at step 1 of 1", "stopped at step x of 1\n1. a: FAILED error: user_active: x", "1. a: FAILED error: user_active: x"] {
            assert!(matches!(classify(odd, true), Outcome::Failed { retryable: false, .. }), "{odd}");
        }
    }

    #[test]
    fn a_recipe_that_can_quit_by_key_or_menu_is_not_scheduled_either() {
        let s = Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\n").unwrap();
        for step in ["tool = \"press_key\"\nkey = \"cmd+q\"", "tool = \"press_key\"\nkey = \"Command+Q\"", "tool = \"menu_action\"\npath = [\"TextEdit\", \"Quit TextEdit\"]"] {
            let r = Recipe::parse(&format!("name = \"x\"\ndescription = \"d\"\napp = \"TextEdit\"\n\n[[steps]]\n{step}\n")).unwrap();
            assert!(s.check(&r).unwrap_err().to_string().contains("not run unattended"), "{step}");
        }
        // a Quit that only a parameter value brings in
        let r = Recipe::parse("name = \"x\"\ndescription = \"d\"\napp = \"TextEdit\"\n\n[params.item]\ntype = \"string\"\ndescription = \"d\"\nchoices = [\"New\", \"Quit\"]\n\n[[steps]]\ntool = \"menu_action\"\npath = [\"File\", \"{{item}}\"]\n").unwrap();
        let ok = Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\n[params]\nitem = \"New\"\n").unwrap();
        ok.check(&r).unwrap();
        let bad = Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\n[params]\nitem = \"Quit\"\n").unwrap();
        assert!(bad.check(&r).is_err());
    }

    #[test]
    fn a_detail_is_one_short_printable_line() {
        let t = format!("1. x: FAILED error: conflict: \u{1b}[31m{}\nstopped at step 1 of 1", "a".repeat(500));
        let Outcome::Failed { detail, .. } = classify(&t, true) else { panic!() };
        assert!(!detail.contains('\u{1b}') && detail.chars().count() < 260, "{detail}");
    }

    #[test]
    fn a_start_never_runs_at_once_and_does_not_catch_up() {
        let s = sched("");
        let mut st = State::start(&s, Persisted::default(), 1_000, 0);
        assert!(!st.is_due(1_000, 0));
        assert!(!st.is_due(1_000 + 3_599_999, 0));
        assert!(st.is_due(1_000 + 3_600_000, 0));
        // a long sleep: one run, then a full interval from when it finished
        let late = 1_000 + 10 * 3_600_000;
        assert!(st.is_due(late, 0));
        assert_eq!(st.apply(&s, &Outcome::Ok, late, 0), Next::Done);
        assert!(!st.is_due(late + 3_599_999, 0) && st.is_due(late + 3_600_000, 0));
    }

    #[test]
    fn pause_stops_the_schedule_at_the_first_failure() {
        let s = sched("");
        let mut st = State::start(&s, Persisted::default(), 0, 0);
        let n = st.apply(&s, &failed("conflict", false), 10, 0);
        assert!(matches!(n, Next::Paused(_)));
        assert!(st.saved.paused.is_some());
        assert!(!st.is_due(u64::MAX, 0), "a paused schedule is never due");
    }

    #[test]
    fn skip_carries_on_until_the_failures_in_a_row_reach_the_limit() {
        let s = sched("on_failure = \"skip\"\nmax_failures = 3\n");
        let mut st = State::start(&s, Persisted::default(), 0, 0);
        assert_eq!(st.apply(&s, &failed("conflict", false), 10, 0), Next::Failed);
        assert_eq!(st.apply(&s, &failed("conflict", false), 20, 0), Next::Failed);
        // a success resets the count
        assert_eq!(st.apply(&s, &Outcome::Ok, 30, 0), Next::Done);
        assert_eq!(st.saved.failures, 0);
        assert_eq!(st.apply(&s, &failed("conflict", false), 40, 0), Next::Failed);
        assert_eq!(st.apply(&s, &failed("conflict", false), 50, 0), Next::Failed);
        assert!(matches!(st.apply(&s, &failed("conflict", false), 60, 0), Next::Paused(_)));
    }

    #[test]
    fn retry_waits_then_tries_again_and_only_for_a_run_that_did_nothing() {
        let s = sched("on_failure = \"retry\"\nretries = 2\nretry_delay = \"10s\"\nmax_failures = 2\n");
        let mut st = State::start(&s, Persisted::default(), 0, 0);
        let busy = failed("user_active", true);
        assert_eq!(st.apply(&s, &busy, 100, 0), Next::Retry { attempt: 2 });
        assert_eq!(st.due_ms, 100 + 10_000);
        assert_eq!(st.apply(&s, &busy, 10_200, 0), Next::Retry { attempt: 3 });
        // out of retries: one failed run
        assert_eq!(st.apply(&s, &busy, 20_300, 0), Next::Failed);
        assert_eq!((st.saved.failures, st.retries_used), (1, 0));
        assert_eq!(st.due_ms, 20_300 + 3_600_000);
        // a failure that is not retryable is a failed run at once
        assert!(matches!(st.apply(&s, &failed("verify_failed", false), 4_000_000, 0), Next::Paused(_)));
    }

    #[test]
    fn a_retry_that_works_clears_everything() {
        let s = sched("on_failure = \"retry\"\n");
        let mut st = State::start(&s, Persisted { failures: 1, paused: None }, 0, 0);
        st.apply(&s, &failed("locked", true), 5, 0);
        assert_eq!(st.apply(&s, &Outcome::Ok, 40_000, 0), Next::Done);
        assert_eq!((st.saved.failures, st.retries_used), (0, 0));
    }

    #[test]
    fn a_hold_is_not_a_failure() {
        let s = sched("");
        let mut st = State::start(&s, Persisted::default(), 0, 0);
        assert_eq!(st.apply(&s, &Outcome::Held, 10, 0), Next::Held);
        assert_eq!(st.saved, Persisted::default());
        assert_eq!(st.due_ms, 10 + 3_600_000);
    }

    #[test]
    fn a_paused_schedule_stays_paused_when_loaded_again() {
        let s = sched("");
        let st = State::start(&s, Persisted { failures: 1, paused: Some("x".into()) }, 0, 0);
        assert!(!st.is_due(u64::MAX, 0));
    }

    #[test]
    fn arithmetic_does_not_overflow() {
        let s = sched("");
        let mut st = State::start(&s, Persisted::default(), u64::MAX - 5, 0);
        assert_eq!(st.due_ms, u64::MAX);
        assert_eq!(st.apply(&s, &Outcome::Ok, u64::MAX, 0), Next::Done);
    }

    #[cfg(unix)]
    fn at_schedule(extra: &str) -> Schedule {
        Schedule::parse("morning", &format!("recipe = \"x\"\nat = \"09:00\"\n{extra}")).unwrap()
    }

    #[test]
    fn a_schedule_is_every_or_at_not_both_and_not_neither() {
        assert!(Schedule::parse("a", "recipe = \"x\"\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\nat = \"09:00\"\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nevery = \"1h\"\ndays = [\"mon\"]\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nat = \"9am\"\n").is_err());
        assert!(Schedule::parse("a", "recipe = \"x\"\nat = \"09:00\"\ndays = []\n").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn an_at_schedule_reads_and_describes_itself() {
        let s = at_schedule("days = [\"mon\", \"fri\"]\n");
        assert_eq!(s.every, Duration::ZERO);
        assert_eq!(s.when(), "at 09:00 on mon,fri");
        assert_eq!(at_schedule("").when(), "at 09:00");
    }

    #[cfg(unix)]
    #[test]
    fn an_at_schedule_runs_at_its_time_by_the_wall_clock_and_never_at_start() {
        let s = at_schedule("");
        let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let mut st = State::start(&s, Persisted::default(), 0, wall);
        let due = st.due_wall_ms.unwrap();
        assert!(due > wall && due <= wall + 25 * 3_600_000);
        assert!(!st.is_due(u64::MAX, wall), "the monotonic clock does not matter to an at schedule");
        assert!(st.is_due(0, due));
        assert!(!st.missed(due + 299_999) && st.missed(due + 300_000));
        // a run that works moves it to the next day, not the next minute
        assert_eq!(st.apply(&s, &Outcome::Ok, 5, due + 1_000), Next::Done);
        let next = st.due_wall_ms.unwrap();
        assert!(next > due + 1_000 && next <= due + 1_000 + 25 * 3_600_000 && next >= due + 23 * 3_600_000 - 1);
        assert!(!st.is_due(0, due + 2_000));
    }

    #[cfg(unix)]
    #[test]
    fn a_missed_at_run_is_skipped_to_the_next_time() {
        let s = at_schedule("");
        let mut st = State::start(&s, Persisted::default(), 0, 1_000_000_000_000);
        let due = st.due_wall_ms.unwrap();
        let woke = due + 40 * 60_000;
        assert!(st.is_due(0, woke) && st.missed(woke));
        st.skip_missed(&s, 0, woke);
        assert!(st.due_wall_ms.unwrap() > woke && !st.is_due(0, woke));
    }

    #[cfg(unix)]
    #[test]
    fn an_at_retry_waits_on_the_retry_delay_then_returns_to_the_time_of_day() {
        let s = at_schedule("on_failure = \"retry\"\nretry_delay = \"10s\"\n");
        let mut st = State::start(&s, Persisted::default(), 0, 1_000_000_000_000);
        let due = st.due_wall_ms.unwrap();
        let busy = Outcome::Failed { code: "locked".into(), retryable: true, detail: String::new() };
        assert_eq!(st.apply(&s, &busy, 100, due), Next::Retry { attempt: 2 });
        assert!(st.due_wall_ms.is_none() && !st.is_due(5_000, due) && st.is_due(10_100, due));
        assert_eq!(st.apply(&s, &Outcome::Ok, 10_200, due + 10_000), Next::Done);
        assert!(st.due_wall_ms.unwrap() > due + 10_000);
    }
}
