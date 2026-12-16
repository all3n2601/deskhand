//! Watchers: "tell me when X changes", and optionally "then do Y".
//!
//! A rule names an app, the kinds of change to care about, and an optional text the change must
//! contain. When it matches, the rule logs it to `triggers.jsonl` (for other systems to read) and/or
//! runs a workflow. Two guards keep a rule from running away with the machine:
//!   - a **cooldown**: events that happened during a run, or shortly after it, are ignored, so a workflow
//!     cannot trigger itself by changing the very thing it watches;
//!   - a **rate limit**: at most 20 fires per rule per minute, after which the rule is suppressed
//!     (and says so in the log) instead of firing.
use deskhand_core::{Event, EventKind};
use deskhand_plugin_workflows::Workflow;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};

pub const DEFAULT_COOLDOWN_MS: u64 = 5_000;
pub const MAX_FIRES_PER_MINUTE: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Then {
    /// Only write the match to the trigger log.
    Log,
    /// Run this workflow (the full definition is stored in the rule, so the rule is self-contained).
    Workflow { workflow: Workflow, #[serde(default)] params: BTreeMap<String, String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub name: String,
    pub app: String,
    #[serde(default)]
    pub kinds: Option<Vec<EventKind>>,
    /// Case-insensitive text the event's value or title must contain.
    #[serde(default)]
    pub contains: Option<String>,
    #[serde(default = "default_cooldown")]
    pub cooldown_ms: u64,
    pub then: Then,
}

fn default_cooldown() -> u64 { DEFAULT_COOLDOWN_MS }

impl Rule {
    pub fn validate(&self) -> Result<(), String> {
        if !deskhand_plugin_workflows::valid_name(&self.name) {
            return Err(format!("invalid rule name {:?} (lower-case letters, digits, - and _)", self.name));
        }
        if self.app.trim().is_empty() {
            return Err("a rule needs an app".into());
        }
        if self.kinds.as_ref().is_some_and(Vec::is_empty) {
            return Err("kinds must not be empty (leave it out to watch every kind)".into());
        }
        if self.kinds.as_ref().is_some_and(|k| k.contains(&EventKind::Overflow)) {
            return Err("overflow is reported automatically and cannot be filtered on".into());
        }
        if self.cooldown_ms > 3_600_000 {
            return Err("cooldown_ms is capped at one hour".into());
        }
        Ok(())
    }

    pub fn matches(&self, e: &Event) -> bool {
        if e.app != self.app || e.kind == EventKind::Overflow {
            return false;
        }
        if self.kinds.as_ref().is_some_and(|k| !k.contains(&e.kind)) {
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Fire,
    NoMatch,
    /// Matched, but happened during or just after a run of this rule.
    Cooldown,
    /// Matched, but the rule has already fired the maximum number of times this minute.
    RateLimited,
}

#[derive(Debug, Default)]
struct RuleState {
    last_fire_end_ms: u64,
    recent: VecDeque<u64>,
    pub fired: u64,
    pub skipped: u64,
}

/// The decision logic, with time passed in so it is testable.
#[derive(Debug, Default)]
pub struct Watchers {
    rules: Vec<Rule>,
    state: HashMap<String, RuleState>,
}

impl Watchers {
    pub fn add(&mut self, rule: Rule) -> Result<(), String> {
        rule.validate()?;
        if self.rules.iter().any(|r| r.name == rule.name) {
            return Err(format!("a rule named {:?} already exists", rule.name));
        }
        self.state.insert(rule.name.clone(), RuleState::default());
        self.rules.push(rule);
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> bool {
        self.state.remove(name);
        let before = self.rules.len();
        self.rules.retain(|r| r.name != name);
        self.rules.len() != before
    }

    pub fn rules(&self) -> &[Rule] { &self.rules }
    pub fn get(&self, name: &str) -> Option<&Rule> { self.rules.iter().find(|r| r.name == name) }

    /// `event_ts_ms` is when the daemon saw the event; `now_ms` is the current time.
    pub fn decide(&mut self, name: &str, e: &Event, event_ts_ms: u64, now_ms: u64) -> Decision {
        let Some(rule) = self.rules.iter().find(|r| r.name == name) else { return Decision::NoMatch };
        if !rule.matches(e) {
            return Decision::NoMatch;
        }
        let cooldown = rule.cooldown_ms;
        let st = self.state.entry(name.to_string()).or_default();
        if event_ts_ms <= st.last_fire_end_ms.saturating_add(cooldown) && st.last_fire_end_ms > 0 {
            st.skipped += 1;
            return Decision::Cooldown;
        }
        while st.recent.front().is_some_and(|t| now_ms.saturating_sub(*t) > 60_000) {
            st.recent.pop_front();
        }
        if st.recent.len() >= MAX_FIRES_PER_MINUTE {
            st.skipped += 1;
            return Decision::RateLimited;
        }
        st.recent.push_back(now_ms);
        st.fired += 1;
        Decision::Fire
    }

    /// Call when a fire has finished (a workflow can take a while).
    pub fn finished(&mut self, name: &str, now_ms: u64) {
        if let Some(st) = self.state.get_mut(name) {
            st.last_fire_end_ms = now_ms;
        }
    }

    pub fn counts(&self, name: &str) -> (u64, u64) {
        self.state.get(name).map(|s| (s.fired, s.skipped)).unwrap_or((0, 0))
    }
}

/// Rules and the trigger log live in plain files under one directory.
pub mod store {
    use super::*;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    fn rule_path(dir: &Path, name: &str) -> Result<PathBuf, String> {
        if !deskhand_plugin_workflows::valid_name(name) { return Err(format!("invalid rule name {name:?}")); }
        Ok(dir.join("rules").join(format!("{name}.json")))
    }

    pub fn save(dir: &Path, r: &Rule) -> Result<(), String> {
        std::fs::create_dir_all(dir.join("rules")).map_err(|e| e.to_string())?;
        std::fs::write(rule_path(dir, &r.name)?, serde_json::to_string_pretty(r).unwrap_or_default()).map_err(|e| e.to_string())
    }

    pub fn delete(dir: &Path, name: &str) -> Result<(), String> {
        match std::fs::remove_file(rule_path(dir, name)?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Every stored rule that still parses and validates; the rest are reported, not silently dropped.
    pub fn load_all(dir: &Path) -> (Vec<Rule>, Vec<String>) {
        let (mut ok, mut bad) = (vec![], vec![]);
        let Ok(entries) = std::fs::read_dir(dir.join("rules")) else { return (ok, bad) };
        let mut files: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
        files.sort();
        for f in files {
            let r = std::fs::read_to_string(&f).map_err(|e| e.to_string())
                .and_then(|t| serde_json::from_str::<Rule>(&t).map_err(|e| e.to_string()))
                .and_then(|r| r.validate().map(|()| r));
            match r { Ok(r) => ok.push(r), Err(e) => bad.push(format!("{}: {e}", f.display())) }
        }
        (ok, bad)
    }

    /// Append one JSON line to the trigger log.
    pub fn log(dir: &Path, line: &serde_json::Value) {
        let _ = std::fs::create_dir_all(dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("triggers.jsonl")) {
            let _ = writeln!(f, "{line}");
        }
    }

    pub fn tail(dir: &Path, n: usize) -> Vec<serde_json::Value> {
        let text = std::fs::read_to_string(dir.join("triggers.jsonl")).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(n)..].iter().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str) -> Rule {
        Rule { name: name.into(), app: "Pages".into(), kinds: Some(vec![EventKind::ValueChanged]), contains: Some("Urgent".into()), cooldown_ms: 1000, then: Then::Log }
    }

    fn ev(kind: EventKind, value: &str) -> Event { Event::new("Pages", kind).with_value(value) }

    #[test]
    fn matching_checks_app_kind_and_text_case_insensitively() {
        let r = rule("r");
        assert!(r.matches(&ev(EventKind::ValueChanged, "this is URGENT stuff")));
        assert!(!r.matches(&ev(EventKind::ValueChanged, "nothing here")));
        assert!(!r.matches(&ev(EventKind::TitleChanged, "urgent")), "wrong kind");
        assert!(!r.matches(&Event::new("Other", EventKind::ValueChanged).with_value("urgent")), "wrong app");
        assert!(r.matches(&Event::new("Pages", EventKind::ValueChanged).with_title("Urgent!")), "the title counts too");
        let any = Rule { kinds: None, contains: None, ..rule("any") };
        assert!(any.matches(&ev(EventKind::WindowCreated, "")));
        assert!(!any.matches(&Event::new("Pages", EventKind::Overflow)), "overflow markers never trigger a rule");
    }

    #[test]
    fn a_rule_must_be_well_formed() {
        for bad in [
            Rule { name: "Bad Name".into(), ..rule("x") },
            Rule { app: " ".into(), ..rule("x") },
            Rule { kinds: Some(vec![]), ..rule("x") },
            Rule { kinds: Some(vec![EventKind::Overflow]), ..rule("x") },
            Rule { cooldown_ms: 99_999_999, ..rule("x") },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        let mut w = Watchers::default();
        w.add(rule("a")).unwrap();
        assert!(w.add(rule("a")).unwrap_err().contains("already exists"));
    }

    #[test]
    fn the_cooldown_ignores_events_caused_during_and_just_after_a_run() {
        let mut w = Watchers::default();
        w.add(rule("r")).unwrap();
        let e = ev(EventKind::ValueChanged, "urgent");
        assert_eq!(w.decide("r", &e, 10_000, 10_001), Decision::Fire);
        // the run takes a while; events it causes carry earlier timestamps than the end of the run
        w.finished("r", 10_500);
        assert_eq!(w.decide("r", &e, 10_300, 10_600), Decision::Cooldown, "caused during the run");
        assert_eq!(w.decide("r", &e, 11_400, 11_400), Decision::Cooldown, "within the cooldown after it");
        assert_eq!(w.decide("r", &e, 11_501, 11_501), Decision::Fire, "a later, independent event fires again");
        assert_eq!(w.counts("r").0, 2);
    }

    #[test]
    fn the_rate_limit_stops_a_runaway_rule_and_recovers_after_a_minute() {
        let mut w = Watchers::default();
        w.add(Rule { cooldown_ms: 0, ..rule("r") }).unwrap();
        let e = ev(EventKind::ValueChanged, "urgent");
        for i in 0..MAX_FIRES_PER_MINUTE as u64 {
            assert_eq!(w.decide("r", &e, 1_000 + i, 1_000 + i), Decision::Fire, "{i}");
            w.finished("r", 1_000 + i);
        }
        assert_eq!(w.decide("r", &e, 2_000, 2_000), Decision::RateLimited);
        assert_eq!(w.decide("r", &e, 70_000, 70_000), Decision::Fire, "the window rolled over");
    }

    #[test]
    fn non_matching_events_never_count_against_the_limits() {
        let mut w = Watchers::default();
        w.add(rule("r")).unwrap();
        for i in 0..100 { assert_eq!(w.decide("r", &ev(EventKind::ValueChanged, "boring"), i, i), Decision::NoMatch); }
        assert_eq!(w.counts("r"), (0, 0));
        assert_eq!(w.decide("ghost", &ev(EventKind::ValueChanged, "urgent"), 1, 1), Decision::NoMatch);
        assert!(w.remove("r") && !w.remove("r"));
    }

    #[test]
    fn rules_round_trip_through_json_and_the_store() {
        let dir = std::env::temp_dir().join(format!("dh-watch-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let r = Rule { then: Then::Workflow { workflow: Workflow { name: "w".into(), params: vec![], steps: vec![] }, params: BTreeMap::new() }, ..rule("r") };
        store::save(&dir, &r).unwrap();
        std::fs::write(dir.join("rules/broken.json"), "{").unwrap();
        std::fs::write(dir.join("rules/invalid.json"), serde_json::to_string(&Rule { cooldown_ms: 99_999_999, ..rule("invalid") }).unwrap()).unwrap();
        let (ok, bad) = store::load_all(&dir);
        assert_eq!(ok, vec![r]);
        assert_eq!(bad.len(), 2, "damaged and invalid rules are reported: {bad:?}");
        store::delete(&dir, "r").unwrap();
        store::delete(&dir, "r").unwrap();
        assert!(store::save(&dir, &Rule { name: "../x".into(), ..rule("x") }).is_err());
        store::log(&dir, &serde_json::json!({"n": 1}));
        store::log(&dir, &serde_json::json!({"n": 2}));
        assert_eq!(store::tail(&dir, 1), vec![serde_json::json!({"n": 2})]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
