//! Triggers: run a recipe when something changes in an app.
//!
//! A trigger is a small TOML file in `~/.config/deskhand/triggers/<name>.toml`:
//!
//! ```toml
//! recipe = "textedit-append-text"
//! watch = "Notes"                  # the app whose changes are watched
//! on = ["value_changed"]           # optional: kinds of change (default: every kind)
//! contains = "urgent"              # optional: text the change's value or title must contain (any case)
//! cooldown = "30s"                 # 5s to 1h, default 30s
//! max_per_hour = 20                # 1 to 120, default 20
//! on_failure = "pause"             # pause (default) | skip
//! max_failures = 3                 # skip only
//! [params]
//! text = "something urgent changed"
//! ```
//!
//! Nothing here runs anything: this module checks a trigger file, matches events, and decides whether a matching
//! event may run the recipe. The command line does the running, through a daemon (policy, gates and audit log
//! apply). The rules that keep an automatic run from running away with the machine:
//!
//! - **What changed never reaches the recipe.** The event's text comes from the watched app, so from whoever wrote
//!   it. Parameters are fixed in the file. An event can start a run; it cannot put one word into it.
//! - **A trigger cannot trigger itself for long.** Events during a run, and for `cooldown` after it, are ignored;
//!   events that queued up during a run are thrown away when it ends. If it still fires `max_per_hour` times in an
//!   hour it is **paused** (it is almost surely feeding itself), not slowed.
//! - **Typing into the app it watches needs a filter.** A trigger whose recipe acts in the app it watches must say
//!   `on` or `contains`: with neither, its own typing is the event.
//! - **A trigger that keeps failing stops**, like a schedule: `pause` at the first failed run, `skip` after
//!   `max_failures` in a row; paused until `deskhand trigger resume`. There is no retry: the moment has passed.
//! - **The person's stop holds a run** without failing it; a refusal is a failure; nothing is made up for events
//!   that happened while the scheduler was off.
//! - **No quitting and no project recipes**, as for a schedule.
use crate::recipe::{valid_recipe_name, Recipe, RecipeError};
use crate::schedule::{check_unattended, parse_duration, valid_schedule_name, OnFailure, Outcome, Persisted};
use crate::text::safe_inline;
use deskhand_core::{Event, EventKind};
use serde::Deserialize;
use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

pub const MIN_COOLDOWN: Duration = Duration::from_secs(5);
pub const MAX_COOLDOWN: Duration = Duration::from_secs(3600);
pub const DEFAULT_COOLDOWN: Duration = Duration::from_secs(30);
pub const MAX_PER_HOUR_LIMIT: u32 = 120;
pub const DEFAULT_MAX_PER_HOUR: u32 = 20;
/// An event's `value` is the tail of the text (about 80 characters), so a longer needle could only match a title.
pub const MAX_NEEDLE_CHARS: usize = 80;
const HOUR_MS: u64 = 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub name: String,
    pub recipe: String,
    pub watch: String,
    pub on: Option<Vec<EventKind>>,
    pub contains: Option<String>,
    pub cooldown: Duration,
    pub max_per_hour: u32,
    pub on_failure: OnFailure,
    pub max_failures: u32,
    pub params: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    recipe: String,
    watch: String,
    on: Option<Vec<EventKind>>,
    contains: Option<String>,
    cooldown: Option<String>,
    max_per_hour: Option<u32>,
    on_failure: Option<OnFailure>,
    max_failures: Option<u32>,
    #[serde(default)]
    params: BTreeMap<String, String>,
}

fn fail<T>(m: impl Into<String>) -> Result<T, RecipeError> {
    Err(RecipeError::new(m))
}

impl Trigger {
    /// Read and check a trigger file's text. `name` is the file's stem. The recipe is not looked up here.
    pub fn parse(name: &str, text: &str) -> Result<Trigger, RecipeError> {
        if !valid_schedule_name(name) {
            return fail(format!("{} is not a trigger name: lowercase letters, digits, `-` or `_`", safe_inline(name)));
        }
        if text.len() > crate::schedule::MAX_SCHEDULE_BYTES {
            return fail(format!("a trigger file is at most {} bytes", crate::schedule::MAX_SCHEDULE_BYTES));
        }
        let raw: Raw = toml::from_str(text).map_err(|e| RecipeError::new(format!("trigger {name}: {}", safe_inline(&e.to_string()))))?;
        if !valid_recipe_name(&raw.recipe) {
            return fail(format!("trigger {name}: recipe {} is not a recipe name", safe_inline(&raw.recipe)));
        }
        let watch = raw.watch.trim().to_string();
        if watch.is_empty() || watch.chars().count() > 100 || !crate::text::is_plain(&watch) {
            return fail(format!("trigger {name}: watch must name an app (1 to 100 plain characters)"));
        }
        if let Some(on) = &raw.on {
            if on.is_empty() {
                return fail(format!("trigger {name}: on must not be empty (leave it out to watch every kind)"));
            }
            if on.contains(&EventKind::Overflow) {
                return fail(format!("trigger {name}: overflow is a warning about lost events, not a change; it cannot start a run"));
            }
        }
        if let Some(c) = &raw.contains {
            if c.is_empty() || c.chars().count() > MAX_NEEDLE_CHARS || !crate::text::is_plain(c) {
                return fail(format!("trigger {name}: contains is 1 to {MAX_NEEDLE_CHARS} plain characters"));
            }
        }
        let cooldown = match raw.cooldown {
            Some(c) => parse_duration(&c).map_err(|e| RecipeError::new(format!("trigger {name}: cooldown: {}", safe_inline(&e))))?,
            None => DEFAULT_COOLDOWN,
        };
        if !(MIN_COOLDOWN..=MAX_COOLDOWN).contains(&cooldown) {
            return fail(format!("trigger {name}: cooldown is between 5s and 1h"));
        }
        let max_per_hour = raw.max_per_hour.unwrap_or(DEFAULT_MAX_PER_HOUR);
        if !(1..=MAX_PER_HOUR_LIMIT).contains(&max_per_hour) {
            return fail(format!("trigger {name}: max_per_hour is between 1 and {MAX_PER_HOUR_LIMIT}"));
        }
        let on_failure = raw.on_failure.unwrap_or(OnFailure::Pause);
        if on_failure == OnFailure::Retry {
            return fail(format!("trigger {name}: a trigger has no retry (the moment that started it has passed); use \"pause\" or \"skip\""));
        }
        if on_failure == OnFailure::Pause && raw.max_failures.is_some() {
            return fail(format!("trigger {name}: on_failure = \"pause\" pauses at the first failed run, so max_failures does nothing; use \"skip\""));
        }
        let max_failures = match (on_failure, raw.max_failures) {
            (OnFailure::Pause, _) => 1,
            (_, Some(n)) if (1..=10).contains(&n) => n,
            (_, Some(_)) => return fail(format!("trigger {name}: max_failures is between 1 and 10")),
            (_, None) => 3,
        };
        Ok(Trigger { name: name.to_string(), recipe: raw.recipe, watch, on: raw.on, contains: raw.contains, cooldown, max_per_hour, on_failure, max_failures, params: raw.params })
    }

    /// Check the trigger against its recipe: the parameters fill it in, it cannot quit, and a recipe that acts in
    /// the app the trigger watches is only allowed with a filter (`on` or `contains`).
    pub fn check(&self, recipe: &Recipe) -> Result<(), RecipeError> {
        check_unattended("trigger", &self.name, recipe, &self.params)?;
        if recipe.app.trim().eq_ignore_ascii_case(self.watch.trim()) {
            let own = |m: String| fail(format!("trigger {}: recipe {} acts in {}, the app it watches, so {m}. Say which changes count", self.name, safe_inline(&recipe.name), safe_inline(&self.watch)));
            let changes_text = |k: &EventKind| matches!(k, EventKind::ValueChanged | EventKind::TitleChanged);
            match (&self.on, &self.contains) {
                (None, None) => return own("with no `on` and no `contains` its own typing would start it again".into()),
                // typing is a value change: only a text filter tells it apart from its own typing
                (Some(on), None) if on.iter().any(changes_text) => return own("with `on` naming value or title changes and no `contains` its own typing would start it again".into()),
                (_, Some(needle)) => {
                    let needle = needle.to_lowercase();
                    if let Some((k, _)) = self.params.iter().find(|(_, v)| v.to_lowercase().contains(&needle)) {
                        return own(format!("its parameter {k} contains the text the trigger looks for, so it would start itself"));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Whether an event is one this trigger is for. (Which app it came from is the subscription's business.)
    pub fn matches(&self, e: &Event) -> bool {
        if e.kind == EventKind::Overflow {
            return false;
        }
        if self.on.as_ref().is_some_and(|k| !k.contains(&e.kind)) {
            return false;
        }
        match &self.contains {
            None => true,
            Some(needle) => {
                let needle = needle.to_lowercase();
                [&e.value, &e.title].iter().any(|f| f.as_deref().is_some_and(|t| t.to_lowercase().contains(&needle)))
            }
        }
    }

    pub fn summary(&self) -> String {
        let kinds = match &self.on {
            Some(k) => k.iter().map(|k| serde_json::to_string(k).unwrap_or_default().trim_matches('"').to_string()).collect::<Vec<_>>().join("/"),
            None => "any change".to_string(),
        };
        let filter = self.contains.as_deref().map(|c| format!(" containing {:?}", safe_inline(c))).unwrap_or_default();
        let policy = match self.on_failure {
            OnFailure::Skip => format!("skip failures, pause after {}", self.max_failures),
            _ => "pause on failure".to_string(),
        };
        format!("{} when {kinds} in {}{filter} (cooldown {}s, at most {}/h, {policy})", safe_inline(&self.recipe), safe_inline(&self.watch), self.cooldown.as_secs(), self.max_per_hour)
    }
}

/// What a matching event comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Run the recipe now.
    Fire,
    NoMatch,
    /// During a run, or within the cooldown after one.
    Cooldown,
    /// The hourly cap was reached: the trigger is now paused.
    CapReached(String),
    Paused,
}

/// A trigger's state. `saved` is kept on disk; the rest starts fresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TState {
    pub saved: Persisted,
    last_end_ms: Option<u64>,
    recent: VecDeque<u64>,
    pub fired: u64,
    pub ignored: u64,
}

impl TState {
    pub fn start(saved: Persisted) -> Self {
        TState { saved, last_end_ms: None, recent: VecDeque::new(), fired: 0, ignored: 0 }
    }

    /// A matching event at `now_ms` (the scheduler's monotonic clock). Counts the run it allows.
    pub fn decide(&mut self, t: &Trigger, e: &Event, now_ms: u64) -> Decision {
        if self.saved.paused.is_some() {
            return Decision::Paused;
        }
        if !t.matches(e) {
            return Decision::NoMatch;
        }
        if self.last_end_ms.is_some_and(|end| now_ms <= end.saturating_add(t.cooldown.as_millis() as u64)) {
            self.ignored += 1;
            return Decision::Cooldown;
        }
        while self.recent.front().is_some_and(|f| now_ms.saturating_sub(*f) >= HOUR_MS) {
            self.recent.pop_front();
        }
        if self.recent.len() >= t.max_per_hour as usize {
            let why = format!("it would have run a {}th time in an hour (max_per_hour is {}): it is most likely starting itself. Look at what it changes, then `deskhand trigger resume {}`", t.max_per_hour + 1, t.max_per_hour, t.name);
            self.saved.paused = Some(why.clone());
            return Decision::CapReached(why);
        }
        self.recent.push_back(now_ms);
        self.fired += 1;
        Decision::Fire
    }

    /// The run is over: its cooldown starts now, and its outcome counts. Returns the reason if the trigger is now paused.
    pub fn finished(&mut self, t: &Trigger, o: &Outcome, now_ms: u64) -> Option<String> {
        self.last_end_ms = Some(now_ms);
        match o {
            Outcome::Ok => {
                self.saved.failures = 0;
                None
            }
            Outcome::Held => None,
            Outcome::Failed { code, .. } => {
                self.saved.failures += 1;
                if self.saved.failures >= t.max_failures {
                    let why = format!("{} failed run(s) in a row; the last was {code}", self.saved.failures);
                    self.saved.paused = Some(why.clone());
                    return Some(why);
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trig(extra: &str) -> Trigger {
        Trigger::parse("t", &format!("recipe = \"textedit-append-text\"\nwatch = \"Notes\"\n{extra}")).unwrap()
    }

    fn ev(kind: EventKind, value: Option<&str>) -> Event {
        let mut e = Event::new("Notes", kind);
        e.value = value.map(String::from);
        e
    }

    fn failed() -> Outcome {
        Outcome::Failed { code: "conflict".into(), retryable: false, detail: String::new() }
    }

    #[test]
    fn defaults_and_limits() {
        let t = trig("");
        assert_eq!((t.cooldown, t.max_per_hour, t.on_failure, t.max_failures), (DEFAULT_COOLDOWN, 20, OnFailure::Pause, 1));
        for bad in ["cooldown = \"4s\"", "cooldown = \"2h\"", "max_per_hour = 0", "max_per_hour = 121", "on = []", "on = [\"overflow\"]", "contains = \"\"", "contains = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"", "on_failure = \"retry\"", "on_failure = \"pause\"\nmax_failures = 2", "on_failure = \"skip\"\nmax_failures = 11", "at = \"09:00\"", "watch = \"\""] {
            let r = Trigger::parse("t", &format!("recipe = \"x\"\nwatch = \"Notes\"\n{bad}\n"));
            assert!(r.is_err(), "{bad}");
        }
        assert!(Trigger::parse("t", "recipe = \"x\"\nwatch = \"\"\n").is_err());
        assert!(Trigger::parse("t", "recipe = \"x\"\nwatch = \"No\\u001btes\"\n").is_err());
        assert!(Trigger::parse("../x", "recipe = \"x\"\nwatch = \"N\"\n").is_err());
        assert!(Trigger::parse("t", &"#".repeat(20_000)).is_err());
        let s = trig("on_failure = \"skip\"\n");
        assert_eq!(s.max_failures, 3);
    }

    #[test]
    fn matching_by_kind_and_text_in_any_case() {
        let t = trig("on = [\"value_changed\"]\ncontains = \"URGENT\"\n");
        assert!(t.matches(&ev(EventKind::ValueChanged, Some("this is Urgent now"))));
        assert!(!t.matches(&ev(EventKind::ValueChanged, Some("calm"))));
        assert!(!t.matches(&ev(EventKind::ValueChanged, None)));
        assert!(!t.matches(&ev(EventKind::FocusChanged, Some("urgent"))));
        let mut e = ev(EventKind::ValueChanged, None);
        e.title = Some("urgent title".into());
        assert!(t.matches(&e), "the title counts too");
        let any = trig("");
        assert!(any.matches(&ev(EventKind::TitleChanged, None)));
        assert!(!any.matches(&ev(EventKind::Overflow, None)), "an overflow never starts a run");
    }

    #[test]
    fn a_recipe_that_acts_where_it_watches_needs_a_filter_that_its_own_typing_does_not_pass() {
        let r = Recipe::parse(crate::builtin_recipes().iter().find(|(n, _)| *n == "textedit-append-text").unwrap().1).unwrap();
        let same = |extra: &str, text: &str| Trigger::parse("t", &format!("recipe = \"textedit-append-text\"\nwatch = \"textedit\"\n{extra}[params]\ntext = \"{text}\"\n")).unwrap();
        assert!(same("", "x").check(&r).unwrap_err().to_string().contains("its own typing"));
        // typing is a value change: naming value changes alone does not tell it from itself
        assert!(same("on = [\"value_changed\"]\n", "x").check(&r).is_err());
        assert!(same("on = [\"title_changed\", \"focus_changed\"]\n", "x").check(&r).is_err());
        same("on = [\"window_created\"]\n", "x").check(&r).unwrap();
        same("contains = \"go\"\n", "x").check(&r).unwrap();
        // a text filter that the recipe's own text passes is a loop
        let e = same("contains = \"URGENT\"\n", "this is urgent").check(&r).unwrap_err().to_string();
        assert!(e.contains("parameter text") && e.contains("start itself"), "{e}");
        // another app: no filter needed
        let p = "[params]\ntext = \"x\"\n";
        Trigger::parse("t", &format!("recipe = \"textedit-append-text\"\nwatch = \"Notes\"\n{p}")).unwrap().check(&r).unwrap();
        // the parameters must fit, as for a schedule
        assert!(Trigger::parse("t", "recipe = \"textedit-append-text\"\nwatch = \"Notes\"\n").unwrap().check(&r).is_err());
    }

    #[test]
    fn cooldown_covers_the_run_and_the_time_after_it() {
        let t = trig("cooldown = \"10s\"\n");
        let mut s = TState::start(Persisted::default());
        let e = ev(EventKind::ValueChanged, Some("x"));
        assert_eq!(s.decide(&t, &e, 1_000), Decision::Fire);
        assert_eq!(s.finished(&t, &Outcome::Ok, 4_000), None);
        assert_eq!(s.decide(&t, &e, 13_999), Decision::Cooldown);
        assert_eq!(s.decide(&t, &e, 14_000), Decision::Cooldown, "the end of the window is still inside it");
        assert_eq!(s.decide(&t, &e, 14_001), Decision::Fire);
        assert_eq!((s.fired, s.ignored), (2, 2));
        assert_eq!(s.decide(&t, &ev(EventKind::FocusChanged, None), 14_002), Decision::Fire, "no filter: any kind");
    }

    #[test]
    fn the_hourly_cap_pauses_a_trigger_that_feeds_itself() {
        let t = trig("cooldown = \"5s\"\nmax_per_hour = 3\n");
        let mut s = TState::start(Persisted::default());
        let e = ev(EventKind::ValueChanged, Some("x"));
        let mut now = 0;
        for _ in 0..3 {
            assert_eq!(s.decide(&t, &e, now), Decision::Fire);
            s.finished(&t, &Outcome::Ok, now + 100);
            now += 10_000;
        }
        let d = s.decide(&t, &e, now);
        assert!(matches!(d, Decision::CapReached(ref w) if w.contains("starting itself") && w.contains("trigger resume t")), "{d:?}");
        assert!(s.saved.paused.is_some());
        assert_eq!(s.decide(&t, &e, now + 10_000_000), Decision::Paused, "paused stays paused");
    }

    #[test]
    fn runs_older_than_an_hour_do_not_count_against_the_cap() {
        let t = trig("cooldown = \"5s\"\nmax_per_hour = 2\n");
        let mut s = TState::start(Persisted::default());
        let e = ev(EventKind::ValueChanged, Some("x"));
        assert_eq!(s.decide(&t, &e, 0), Decision::Fire);
        s.finished(&t, &Outcome::Ok, 1);
        assert_eq!(s.decide(&t, &e, 10_000), Decision::Fire);
        s.finished(&t, &Outcome::Ok, 10_001);
        assert_eq!(s.decide(&t, &e, HOUR_MS + 1), Decision::Fire, "the first run left the window");
    }

    #[test]
    fn failures_pause_a_trigger_and_a_hold_does_not_count() {
        let t = trig("");
        let mut s = TState::start(Persisted::default());
        assert_eq!(s.finished(&t, &Outcome::Held, 1), None);
        assert_eq!(s.saved, Persisted::default());
        assert!(s.finished(&t, &failed(), 2).is_some());
        assert_eq!(s.decide(&t, &ev(EventKind::ValueChanged, None), 1_000_000), Decision::Paused);
        let sk = trig("on_failure = \"skip\"\nmax_failures = 2\n");
        let mut s = TState::start(Persisted::default());
        assert_eq!(s.finished(&sk, &failed(), 1), None);
        assert_eq!(s.finished(&sk, &Outcome::Ok, 2), None);
        assert_eq!(s.finished(&sk, &failed(), 3), None, "a success reset the count");
        assert!(s.finished(&sk, &failed(), 4).is_some());
    }

    #[test]
    fn a_paused_trigger_loaded_from_disk_stays_paused() {
        let t = trig("");
        let mut s = TState::start(Persisted { failures: 1, paused: Some("x".into()) });
        assert_eq!(s.decide(&t, &ev(EventKind::ValueChanged, None), 5), Decision::Paused);
    }

    #[test]
    fn no_match_is_not_counted_and_arithmetic_does_not_overflow() {
        let t = trig("contains = \"x\"\n");
        let mut s = TState::start(Persisted::default());
        assert_eq!(s.decide(&t, &ev(EventKind::ValueChanged, Some("y")), u64::MAX), Decision::NoMatch);
        assert_eq!(s.decide(&t, &ev(EventKind::ValueChanged, Some("x")), u64::MAX), Decision::Fire);
        s.finished(&t, &Outcome::Ok, u64::MAX);
        assert_eq!(s.decide(&t, &ev(EventKind::ValueChanged, Some("x")), u64::MAX), Decision::Cooldown);
    }
}
