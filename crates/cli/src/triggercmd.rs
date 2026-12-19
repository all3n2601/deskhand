//! `deskhand trigger ...`, and the trigger half of `deskhand scheduler`: a recipe that runs when an app changes.
//! The rules are in `deskhand_recipes::trigger`; this file reads and writes the files, subscribes through the daemon,
//! and runs the recipe through it (so the daemon's policy, gates and audit log apply to every automatic run).
//!
//! What changed in the watched app is only ever a reason to start: nothing in an event reaches the recipe, and the
//! log keeps the kind of change, never its text.
use crate::args::{Cli, TriggerCmd};
use crate::schedulecmd::{
    attempt_recipe, describe, home, load_dir, now_ms, owner_only_writable, read_schedule_file, resolve_with, Store, TICK,
};
use deskhand_core::Event;
use deskhand_recipes::{safe_inline, valid_schedule_name, Decision, Outcome, Persisted, TState, Trigger};
use deskhand_rpc::{Client, ClientEvent, EventWait};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) fn trigger_dir(cli: &Cli) -> Result<PathBuf, String> {
    match &cli.trigger_dir {
        Some(d) => Ok(PathBuf::from(d)),
        None => home()
            .map(|h| h.join(".config").join("deskhand").join("triggers"))
            .ok_or_else(|| "no home directory: pass --trigger-dir <dir>".to_string()),
    }
}

fn resolve(cli: &Cli, t: &Trigger) -> Result<deskhand_recipes::Recipe, String> {
    resolve_with(cli, &t.recipe, &|r| t.check(r))
}

fn attempt(cli: &Cli, t: &Trigger, dry_run: bool) -> (Outcome, String) {
    attempt_recipe(cli, &format!("trigger-{}", t.name), &t.recipe, &t.params, &|r| t.check(r), dry_run)
}

pub fn run(cli: &Cli, cmd: &TriggerCmd) -> Result<bool, String> {
    match cmd {
        TriggerCmd::List => list(cli),
        TriggerCmd::Validate(file) => validate(cli, file),
        TriggerCmd::Run(name) => run_one(cli, name),
        TriggerCmd::Resume(name) => resume(cli, name),
    }
}

fn list(cli: &Cli) -> Result<bool, String> {
    let dir = trigger_dir(cli)?;
    let store = Store::triggers(dir.clone());
    let all = load_dir(&dir, "trigger", &|n, t| Trigger::parse(n, t))?;
    if cli.json {
        let rows: Vec<Value> = all
            .into_iter()
            .map(|(n, r)| match r.and_then(|t| resolve(cli, &t).map(|_| t)) {
                Ok(t) => {
                    let st = store.load_state(&t.name);
                    json!({"name": n, "recipe": t.recipe, "watch": t.watch, "paused": st.paused, "failures": st.failures, "max_per_hour": t.max_per_hour})
                }
                Err(e) => json!({"name": n, "problem": safe_inline(&e)}),
            })
            .collect();
        println!("{}", Value::Array(rows));
        return Ok(true);
    }
    if all.is_empty() {
        println!("no triggers in {}", dir.display());
        return Ok(true);
    }
    let w = all.iter().map(|(n, _)| n.len()).max().unwrap_or(0);
    for (n, r) in all {
        match r.and_then(|t| resolve(cli, &t).map(|_| t)) {
            Ok(t) => {
                let st = store.load_state(&t.name);
                let status = match &st.paused {
                    Some(why) => format!("PAUSED: {}", safe_inline(why)),
                    None => "running".to_string(),
                };
                println!("{n:w$}  {status}  [{}]", t.summary(), w = w);
            }
            Err(e) => println!("{n:w$}  BROKEN: {}", safe_inline(e.lines().next().unwrap_or("")), w = w),
        }
    }
    Ok(true)
}

fn validate(cli: &Cli, file: &str) -> Result<bool, String> {
    let path = Path::new(file);
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let t = Trigger::parse(&stem, &read_schedule_file(path)?).map_err(|e| e.to_string())?;
    let r = resolve(cli, &t)?;
    println!("ok: {} runs recipe {} (app {}) {}", t.name, safe_inline(&r.name), safe_inline(&r.app), t.summary());
    Ok(true)
}

fn load_one(cli: &Cli, name: &str) -> Result<(Store, Trigger), String> {
    if !valid_schedule_name(name) {
        return Err(format!("{} is not a trigger name", safe_inline(name)));
    }
    let dir = trigger_dir(cli)?;
    owner_only_writable(&dir)?;
    let t = Trigger::parse(name, &read_schedule_file(&dir.join(format!("{name}.toml")))?).map_err(|e| e.to_string())?;
    Ok((Store::triggers(dir), t))
}

/// The recipe, once, now, through the daemon, as the trigger would run it. Not counted: it neither pauses a
/// trigger nor counts toward its hourly cap.
fn run_one(cli: &Cli, name: &str) -> Result<bool, String> {
    let (store, t) = load_one(cli, name)?;
    eprintln!("trigger {}: running {} once now{}; this is not counted as one of its runs", t.name, safe_inline(&t.recipe), if cli.dry_run { " (dry run)" } else { "" });
    let (outcome, text) = attempt(cli, &t, cli.dry_run);
    if !cli.dry_run {
        store.log(&log_line(&t, "manual", None, &outcome, 0));
    }
    println!("{}", if text.is_empty() { describe(&outcome) } else { deskhand_recipes::safe_block(&text) });
    Ok(outcome == Outcome::Ok)
}

fn resume(cli: &Cli, name: &str) -> Result<bool, String> {
    let (store, t) = load_one(cli, name)?;
    let before = store.load_state(&t.name);
    store.save_state(&t.name, &Persisted::default())?;
    match before.paused {
        Some(why) => println!("trigger {}: resumed (it was paused: {}). A running scheduler picks it up within seconds", t.name, safe_inline(&why)),
        None => println!("trigger {}: it was not paused; its failure count is cleared", t.name),
    }
    Ok(true)
}

/// One log line. `kind` is the kind of change that started it (never its text).
fn log_line(t: &Trigger, how: &str, event_kind: Option<&Event>, o: &Outcome, ignored_during: u64) -> Value {
    let (outcome, code, detail) = match o {
        Outcome::Ok => ("ok", Value::Null, Value::Null),
        Outcome::Held => ("held", Value::Null, Value::Null),
        // a message about a bad recipe can quote a parameter value; the log keeps none
        Outcome::Failed { code, .. } if code == "invalid_recipe" => ("failed", json!(code), json!("the recipe or its parameters do not pass the checks; `deskhand trigger validate` says why")),
        Outcome::Failed { code, detail, .. } => ("failed", json!(code), json!(detail)),
    };
    json!({"ts_ms": now_ms(), "trigger": t.name, "recipe": t.recipe, "how": how, "change": event_kind.map(|e| &e.kind), "outcome": outcome, "code": code, "detail": detail, "ignored_during_run": ignored_during})
}

/// How often a trigger whose app could not be watched is tried again.
const RESUBSCRIBE_EVERY: Duration = Duration::from_secs(30);
/// Never discard more than this many queued events after a run: a source that never stops is not drained for ever.
const MAX_DRAIN: usize = 10_000;

/// The triggers a scheduler is serving: their state, and the one connection that hears the daemon's events.
pub(crate) struct Triggers {
    items: Vec<(Trigger, TState)>,
    /// subscription id -> the triggers (by index into `items`) that watch that app
    subs: HashMap<String, Vec<usize>>,
    /// watched app -> subscription id
    by_app: HashMap<String, String>,
    /// triggers whose app could not be watched (not running, or the daemon's policy), tried again now and then
    waiting: Vec<(Trigger, TState)>,
    /// events that arrived while another trigger's run was being drained: theirs to act on, not to throw away
    backlog: VecDeque<ClientEvent>,
    last_retry: Instant,
    client: Option<Client>,
}

impl Triggers {
    pub(crate) fn none() -> Self {
        Triggers { items: vec![], subs: HashMap::new(), by_app: HashMap::new(), waiting: vec![], backlog: VecDeque::new(), last_retry: Instant::now(), client: None }
    }

    /// Triggers that are watching, and those waiting for their app.
    pub(crate) fn len(&self) -> usize { self.items.len() + self.waiting.len() }

    /// Subscribe a trigger to its app (once per app). Failing is not fatal: the trigger waits and is tried again.
    fn bind(&mut self, store: &Store, t: Trigger, st: TState, first: bool) {
        let Some(client) = self.client.as_mut() else { return };
        let sub = match self.by_app.get(&t.watch) {
            Some(s) => Ok(s.clone()),
            None => client.subscribe(&t.watch, None).inspect(|s| {
                self.by_app.insert(t.watch.clone(), s.clone());
            }),
        };
        match sub {
            Ok(sub) => {
                eprintln!("trigger {}: {}{}", t.name, t.summary(), st.saved.paused.as_deref().map(|w| format!(" (PAUSED: {})", safe_inline(w))).unwrap_or_default());
                self.subs.entry(sub).or_default().push(self.items.len());
                self.items.push((t, st));
            }
            Err(code) => {
                if first {
                    eprintln!("trigger {}: cannot watch {} yet: {code} (is it running? does the daemon's policy allow it?); trying again every 30s", t.name, safe_inline(&t.watch));
                    store.log(&json!({"ts_ms": now_ms(), "trigger": t.name, "outcome": "subscribe_failed", "code": code.to_string()}));
                }
                self.waiting.push((t, st));
            }
        }
    }

    /// Load every trigger, drop the ones that do not check, and subscribe once per app.
    pub(crate) fn setup(cli: &Cli, store: &Store) -> Result<Self, String> {
        let mut usable: Vec<(Trigger, TState)> = vec![];
        for (n, r) in load_dir(&store.dir, "trigger", &|n, t| Trigger::parse(n, t))? {
            match r.and_then(|t| resolve(cli, &t).map(|_| t)) {
                Ok(t) => {
                    let st = TState::start(store.load_state(&t.name));
                    usable.push((t, st));
                }
                Err(e) => {
                    eprintln!("trigger {n}: not run: {}", safe_inline(e.lines().next().unwrap_or("")));
                    store.log(&json!({"ts_ms": now_ms(), "trigger": n, "outcome": "invalid", "detail": "not usable; `deskhand trigger list` and `deskhand trigger validate` say why"}));
                }
            }
        }
        if usable.is_empty() {
            return Ok(Triggers::none());
        }
        // no quiet reconnect: a daemon that went away and came back has forgotten every subscription, and ids would
        // be handed out afresh; a closed connection must be seen as closed
        let client = Client::connect_named(&crate::socket_path(cli), "scheduler-triggers")
            .map_err(|code| format!("{code} (is `deskhand daemon` running at {}?)", crate::socket_path(cli).display()))?
            .without_reconnect();
        let mut me = Triggers::none();
        me.client = Some(client);
        for (t, st) in usable {
            me.bind(store, t, st, true);
        }
        Ok(me)
    }

    /// One turn: pick up a `trigger resume`, try again for an app that was not there, then act on an event: one
    /// held back, or the next to arrive within a tick. With no connection this is just the tick's sleep.
    pub(crate) fn pump(&mut self, cli: &Cli, store: &Store, clock: &dyn Fn() -> u64, poll: bool, say: &mut dyn FnMut(String)) -> Result<(), String> {
        if self.client.is_none() {
            std::thread::sleep(TICK);
            return Ok(());
        }
        if poll {
            resume_from_disk(store, &mut self.items, say);
        }
        if !self.waiting.is_empty() && self.last_retry.elapsed() >= RESUBSCRIBE_EVERY {
            self.last_retry = Instant::now();
            for (t, st) in std::mem::take(&mut self.waiting) {
                let before = self.items.len();
                self.bind(store, t, st, false);
                if self.items.len() > before {
                    say(format!("trigger {}: now watching", self.items[before].0.name));
                }
            }
        }
        let ev = match self.backlog.pop_front() {
            Some(e) => e,
            None => match self.client.as_mut().map(|c| c.wait_event(TICK)) {
                Some(EventWait::Event(e)) => e,
                Some(EventWait::Timeout) | None => return Ok(()),
                Some(EventWait::Closed) => return Err("lost the connection to the daemon, so no change can be heard any more; stopping (start the scheduler again once the daemon is back)".into()),
            },
        };
        if ev.subscription.is_empty() {
            say("trigger: the daemon dropped events (overflow); some changes were not seen".to_string());
            store.log(&json!({"ts_ms": now_ms(), "outcome": "overflow", "dropped": ev.event.dropped}));
            return Ok(());
        }
        let Some(idx) = self.subs.get(&ev.subscription).cloned() else { return Ok(()) };
        let client = self.client.as_mut().expect("checked above");
        let mut drain = || take_pending(client);
        on_event(store, &mut self.items, &idx, &ev, clock, &mut |t| attempt(cli, t, false).0, &mut drain, &mut self.backlog, say)
    }

    /// A schedule just ran, and what it did to a watched app is no reason to start a trigger: throw away what
    /// queued up meanwhile. Returns how many.
    pub(crate) fn discard_pending(&mut self, store: &Store) -> u64 {
        let Some(client) = self.client.as_mut() else { return 0 };
        let n = (take_pending(client).len() + self.backlog.len()) as u64;
        self.backlog.clear();
        if n > 0 {
            store.log(&json!({"ts_ms": now_ms(), "outcome": "ignored_during_schedule_run", "events": n}));
        }
        n
    }
}

/// Everything queued on the connection right now (at most `MAX_DRAIN`).
fn take_pending(client: &mut Client) -> Vec<ClientEvent> {
    let mut v = vec![];
    while v.len() < MAX_DRAIN {
        match client.wait_event(Duration::ZERO) {
            EventWait::Event(e) => v.push(e),
            _ => break,
        }
    }
    v
}

/// A trigger resumed on disk starts again, and a running one has its failure count cleared.
fn resume_from_disk(store: &Store, items: &mut [(Trigger, TState)], say: &mut dyn FnMut(String)) {
    for (t, st) in items.iter_mut() {
        let disk = store.load_state(&t.name);
        if st.saved.paused.is_some() && disk.paused.is_none() {
            *st = TState::start(Persisted::default());
            say(format!("trigger {}: resumed", t.name));
        } else if st.saved.paused.is_none() && disk.paused.is_none() && disk.failures < st.saved.failures {
            st.saved.failures = disk.failures;
        }
    }
}

/// One event, for the triggers (by index) that watch the app it came from. A run is made on the spot; the events
/// that queued up while it ran and came from the same app are thrown away afterwards (a change the run made itself
/// must not start it again); the rest belong to other triggers and are held back for them. An `Err` is a state that
/// could not be kept, which ends the scheduler.
#[allow(clippy::too_many_arguments)]
fn on_event(
    store: &Store,
    items: &mut [(Trigger, TState)],
    which: &[usize],
    ev: &ClientEvent,
    clock: &dyn Fn() -> u64,
    run: &mut dyn FnMut(&Trigger) -> Outcome,
    drain: &mut dyn FnMut() -> Vec<ClientEvent>,
    backlog: &mut VecDeque<ClientEvent>,
    say: &mut dyn FnMut(String),
) -> Result<(), String> {
    let keep = |store: &Store, t: &Trigger, st: &TState| {
        store.save_state(&t.name, &st.saved).map_err(|e| format!("{e}; stopping, so a paused trigger cannot restart by itself"))
    };
    for &i in which {
        let (t, st) = &mut items[i];
        match st.decide(t, &ev.event, clock()) {
            Decision::NoMatch | Decision::Paused | Decision::Cooldown => {}
            Decision::CapReached(why) => {
                keep(store, t, st)?;
                store.log(&json!({"ts_ms": now_ms(), "trigger": t.name, "outcome": "paused", "detail": safe_inline(&why)}));
                say(format!("trigger {}: PAUSED: {}", t.name, safe_inline(&why)));
            }
            Decision::Fire => {
                let outcome = run(t);
                let mut ignored = 0u64;
                for e in drain() {
                    if e.subscription == ev.subscription {
                        ignored += 1;
                    } else {
                        backlog.push_back(e);
                    }
                }
                st.ignored += ignored;
                let paused = st.finished(t, &outcome, clock());
                // the state first: a log line or a print that fails must not lose a pause
                keep(store, t, st)?;
                store.log(&log_line(t, "triggered", Some(&ev.event), &outcome, ignored));
                say(match paused {
                    Some(why) => format!("trigger {}: {}; PAUSED: {why}. `deskhand trigger resume {}` restarts it", t.name, describe(&outcome), t.name),
                    None => format!("trigger {}: {}", t.name, describe(&outcome)),
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::EventKind;
    use std::cell::Cell;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dh-trig-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn trig(extra: &str) -> Trigger {
        Trigger::parse("t", &format!("recipe = \"textedit-append-text\"\nwatch = \"Notes\"\ncooldown = \"5s\"\n{extra}")).unwrap()
    }

    fn ev(sub: &str, value: &str) -> ClientEvent {
        ClientEvent { subscription: sub.into(), event: Event::new("Notes", EventKind::ValueChanged).with_value(value) }
    }

    fn failed() -> Outcome {
        Outcome::Failed { code: "conflict".into(), retryable: false, detail: "d".into() }
    }

    /// `on_event` with nothing queued behind it.
    fn once(store: &Store, items: &mut [(Trigger, TState)], which: &[usize], e: &ClientEvent, now: u64, run: &mut dyn FnMut(&Trigger) -> Outcome, say: &mut dyn FnMut(String)) -> Result<(), String> {
        on_event(store, items, which, e, &|| now, run, &mut Vec::new, &mut VecDeque::new(), say)
    }

    #[test]
    fn a_matching_event_runs_the_recipe_and_the_queued_echo_is_thrown_away() {
        let dir = tmp("a");
        let store = Store::triggers(dir.clone());
        let mut items = vec![(trig("contains = \"go\"\n"), TState::start(Persisted::default()))];
        let runs = Cell::new(0);
        let mut said = vec![];
        let mut backlog = VecDeque::new();
        let go = |e: &ClientEvent, now: u64, items: &mut Vec<(Trigger, TState)>, said: &mut Vec<String>, backlog: &mut VecDeque<ClientEvent>| {
            // three events queued while the recipe ran: two echoes from the same app, one from another
            let mut drain = || vec![ev("sub-1", "echo"), ev("sub-9", "other app"), ev("sub-1", "echo 2")];
            on_event(&store, items, &[0], e, &|| now, &mut |_| { runs.set(runs.get() + 1); Outcome::Ok }, &mut drain, backlog, &mut |l| said.push(l)).unwrap();
        };
        go(&ev("sub-1", "nothing"), 1_000, &mut items, &mut said, &mut backlog);
        assert_eq!(runs.get(), 0);
        go(&ev("sub-1", "GO now"), 1_000, &mut items, &mut said, &mut backlog);
        assert_eq!(runs.get(), 1);
        assert_eq!(said, vec!["trigger t: ok"]);
        assert_eq!(backlog.len(), 1, "another app's event is kept for its trigger, not thrown away");
        assert_eq!(backlog[0].subscription, "sub-9");
        go(&ev("sub-1", "go again"), 4_000, &mut items, &mut said, &mut backlog); // inside the cooldown
        assert_eq!(runs.get(), 1);
        go(&ev("sub-1", "go later"), 20_000, &mut items, &mut said, &mut backlog);
        assert_eq!(runs.get(), 2);
        let log = std::fs::read_to_string(dir.join(".state").join("trigger-log.jsonl")).unwrap();
        assert_eq!(log.lines().count(), 2);
        assert!(log.contains("\"ignored_during_run\":2") && log.contains("\"change\":\"value_changed\""), "{log}");
        assert!(!log.to_lowercase().contains("go now") && !log.contains("go later") && !log.contains("echo"), "what changed is never logged: {log}");
    }

    #[test]
    fn a_failure_pauses_and_is_kept_on_disk_before_anything_is_printed() {
        let store = Store::triggers(tmp("b"));
        let mut items = vec![(trig(""), TState::start(Persisted::default()))];
        let mut said = vec![];
        once(&store, &mut items, &[0], &ev("s", "x"), 1_000, &mut |_| failed(), &mut |l| said.push(l)).unwrap();
        assert!(said[0].contains("PAUSED") && said[0].contains("trigger resume t"), "{said:?}");
        assert!(store.load_state("t").paused.is_some());
        once(&store, &mut items, &[0], &ev("s", "x"), 100_000, &mut |_| panic!("paused"), &mut |_| {}).unwrap();
    }

    #[test]
    fn the_hourly_cap_pauses_and_says_so() {
        let store = Store::triggers(tmp("c"));
        let mut items = vec![(trig("max_per_hour = 2\n"), TState::start(Persisted::default()))];
        let mut said = vec![];
        let mut now = 0u64;
        for _ in 0..3 {
            once(&store, &mut items, &[0], &ev("s", "x"), now, &mut |_| Outcome::Ok, &mut |l| said.push(l)).unwrap();
            now += 10_000;
        }
        assert!(said.last().unwrap().contains("PAUSED") && said.last().unwrap().contains("starting itself"), "{said:?}");
        assert!(store.load_state("t").paused.is_some());
    }

    #[test]
    fn resume_on_disk_restarts_a_paused_trigger_and_clears_a_running_ones_count() {
        let store = Store::triggers(tmp("d"));
        let mut items = vec![(trig("on_failure = \"skip\"\nmax_failures = 3\n"), TState::start(Persisted::default()))];
        let mut said = vec![];
        once(&store, &mut items, &[0], &ev("s", "x"), 1_000, &mut |_| failed(), &mut |_| {}).unwrap();
        assert_eq!(items[0].1.saved.failures, 1);
        store.save_state("t", &Persisted::default()).unwrap(); // `trigger resume` on a running trigger
        resume_from_disk(&store, &mut items, &mut |l| said.push(l));
        assert_eq!(items[0].1.saved.failures, 0);
        items[0].1.saved.paused = Some("x".into());
        store.save_state("t", &Persisted { failures: 1, paused: Some("x".into()) }).unwrap();
        resume_from_disk(&store, &mut items, &mut |l| said.push(l));
        assert!(items[0].1.saved.paused.is_some(), "still paused on disk");
        store.save_state("t", &Persisted::default()).unwrap();
        resume_from_disk(&store, &mut items, &mut |l| said.push(l));
        assert!(items[0].1.saved.paused.is_none() && said.last().unwrap().contains("resumed"));
    }

    #[test]
    fn two_triggers_on_one_app_each_decide_for_themselves() {
        let store = Store::triggers(tmp("e"));
        let b = Trigger::parse("u", "recipe = \"textedit-append-text\"\nwatch = \"Notes\"\ncooldown = \"5s\"\ncontains = \"beta\"\n").unwrap();
        let mut items = vec![(trig("contains = \"alpha\"\n"), TState::start(Persisted::default())), (b, TState::start(Persisted::default()))];
        let mut ran = vec![];
        once(&store, &mut items, &[0, 1], &ev("s", "beta only"), 1_000, &mut |t| { ran.push(t.name.clone()); Outcome::Ok }, &mut |_| {}).unwrap();
        assert_eq!(ran, vec!["u"]);
    }

    #[test]
    fn a_state_that_cannot_be_kept_ends_the_scheduler() {
        let dir = tmp("f");
        let store = Store::triggers(dir.clone());
        store.ensure().unwrap();
        std::fs::create_dir(dir.join(".state").join("t.json")).unwrap();
        let mut items = vec![(trig(""), TState::start(Persisted::default()))];
        assert!(once(&store, &mut items, &[0], &ev("s", "x"), 1_000, &mut |_| Outcome::Ok, &mut |_| {}).is_err());
    }
}
