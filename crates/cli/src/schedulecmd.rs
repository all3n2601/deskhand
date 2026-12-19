//! `deskhand schedule ...` and `deskhand scheduler`: recipes on a timer. The rules are in
//! `deskhand_recipes::schedule`; this file reads and writes the files, talks to the daemon, and loops.
//!
//! Everything runs through a daemon (`--daemon` or `--socket`), so the daemon's policy, gates and audit log apply
//! to every unattended run exactly as they do to a person's agent. State and the log are kept in
//! `<schedule dir>/.state`, owner-only.
use crate::args::{Cli, Command, ScheduleCmd};
use deskhand_recipes::{
    classify, run as run_recipe, safe_inline, valid_schedule_name, Next, Outcome, Persisted, Recipe, RecipeError,
    Schedule, SearchPath, Source, State, MAX_SCHEDULE_BYTES,
};
use deskhand_rpc::Client;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LOG_FILE: &str = "schedule-log.jsonl";
const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;
/// Never more schedules than this: each is a file the person wrote by hand.
const MAX_SCHEDULES: usize = 200;
pub(crate) const TICK: Duration = Duration::from_millis(500);

pub(crate) fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).filter(|h| !h.is_empty()).map(PathBuf::from)
}

fn schedule_dir(cli: &Cli) -> Result<PathBuf, String> {
    match &cli.schedule_dir {
        Some(d) => Ok(PathBuf::from(d)),
        None => home()
            .map(|h| h.join(".config").join("deskhand").join("schedules"))
            .ok_or_else(|| "no home directory: pass --schedule-dir <dir>".to_string()),
    }
}

/// A schedule never runs a project recipe (`./recipes` is whatever directory the scheduler happened to start in).
pub(crate) fn recipe_search(cli: &Cli) -> SearchPath {
    SearchPath::new(
        cli.recipe_dirs.iter().map(PathBuf::from).collect(),
        None,
        home().map(|h| h.join(".config").join("deskhand").join("recipes")),
        true,
    )
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub(crate) fn private_dir(p: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(p)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub(crate) fn private_file(o: &mut std::fs::OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = o;
}

/// The files in a schedule (or trigger) directory: its state and log.
pub(crate) struct Store {
    pub(crate) dir: PathBuf,
    /// `schedule` or `trigger`: what its messages call things.
    kind: &'static str,
    log_file: &'static str,
}

impl Store {
    pub(crate) fn schedules(dir: PathBuf) -> Store { Store { dir, kind: "schedule", log_file: LOG_FILE } }
    pub(crate) fn triggers(dir: PathBuf) -> Store { Store { dir, kind: "trigger", log_file: "trigger-log.jsonl" } }

    pub(crate) fn state_dir(&self) -> PathBuf { self.dir.join(".state") }

    pub(crate) fn ensure(&self) -> Result<(), String> {
        private_dir(&self.state_dir()).map_err(|e| format!("cannot make {}: {e}", self.state_dir().display()))
    }

    /// Missing: a schedule never run. Unreadable or not understood: paused, so a damaged file never means "run".
    pub(crate) fn load_state(&self, name: &str) -> Persisted {
        let path = self.state_dir().join(format!("{name}.json"));
        match std::fs::read_to_string(&path) {
            Ok(t) => serde_json::from_str(&t).unwrap_or_else(|_| Persisted {
                failures: 0,
                paused: Some(format!("its state file {} is damaged; `deskhand {} resume {name}` starts it afresh", safe_inline(&path.display().to_string()), self.kind)),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Persisted::default(),
            Err(e) => Persisted { failures: 0, paused: Some(format!("its state file cannot be read ({e}); `deskhand {} resume {name}` starts it afresh", self.kind)) },
        }
    }

    pub(crate) fn save_state(&self, name: &str, p: &Persisted) -> Result<(), String> {
        self.ensure()?;
        let path = self.state_dir().join(format!("{name}.json"));
        let tmp = self.state_dir().join(format!("{name}.json.tmp{}", std::process::id()));
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        private_file(&mut o);
        let mut f = o.open(&tmp).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        f.write_all(serde_json::to_string(p).map_err(|e| e.to_string())?.as_bytes()).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        drop(f);
        std::fs::rename(&tmp, &path).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    pub(crate) fn log(&self, line: &Value) {
        if self.ensure().is_err() {
            return;
        }
        let path = self.state_dir().join(self.log_file);
        if std::fs::metadata(&path).map(|m| m.len() > MAX_LOG_BYTES).unwrap_or(false) {
            let _ = std::fs::rename(&path, self.state_dir().join(format!("{}.1", self.log_file)));
        }
        let mut o = std::fs::OpenOptions::new();
        o.append(true).create(true);
        private_file(&mut o);
        if let Ok(mut f) = o.open(&path) {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// Read one schedule file: a regular file (not a link), at most 16 KiB.
pub(crate) fn read_schedule_file(path: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let f = std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut text = String::new();
    f.take(MAX_SCHEDULE_BYTES as u64 + 1).read_to_string(&mut text).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(text)
}

/// Every `*.toml` in the directory: its name and what came of reading it. Sorted by name.
/// A schedule is a standing instruction to act on this machine: nobody but the owner may be able to add one.
pub(crate) fn owner_only_writable(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::metadata(dir) {
            if m.permissions().mode() & 0o022 != 0 {
                return Err(format!("{} can be written by others (mode {:o}): `chmod go-w` it, since anything put there would run unattended", dir.display(), m.permissions().mode() & 0o777));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

pub(crate) type Loaded<T> = Vec<(String, Result<T, String>)>;

fn load_schedules(dir: &Path) -> Result<Loaded<Schedule>, String> {
    load_dir(dir, "schedule", &|n, t| Schedule::parse(n, t))
}

/// Every `*.toml` in the directory: its name and what came of reading it. Sorted by name.
pub(crate) fn load_dir<T>(dir: &Path, kind: &str, parse: &dyn Fn(&str, &str) -> Result<T, RecipeError>) -> Result<Loaded<T>, String> {
    owner_only_writable(dir)?;
    let rd = std::fs::read_dir(dir).map_err(|e| format!("cannot read the {kind} directory {}: {e} (make it and put a <name>.toml in it; see docs/recipes.md)", dir.display()))?;
    let mut out = vec![];
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("toml") {
            continue;
        }
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let shown = safe_inline(&stem);
        let r = if !valid_schedule_name(&stem) {
            Err(format!("{shown}.toml: not a {kind} name (lowercase letters, digits, - and _)"))
        } else {
            read_schedule_file(&path).and_then(|t| parse(&stem, &t).map_err(|e| e.to_string()))
        };
        out.push((shown, r));
        if out.len() > MAX_SCHEDULES {
            return Err(format!("more than {MAX_SCHEDULES} {kind} files in {}", dir.display()));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// The recipe a schedule (or trigger) names, read afresh (so an edit counts) and checked against it. Never a project recipe.
pub(crate) fn resolve_with(cli: &Cli, recipe: &str, check: &dyn Fn(&Recipe) -> Result<(), RecipeError>) -> Result<Recipe, String> {
    let found = recipe_search(cli).find(recipe).map_err(|e| e.to_string())?;
    debug_assert!(found.source != Source::Project);
    check(&found.recipe).map_err(|e| e.to_string())?;
    Ok(found.recipe)
}

fn resolve(cli: &Cli, s: &Schedule) -> Result<Recipe, String> {
    resolve_with(cli, &s.recipe, &|r| s.check(r))
}

/// One attempt: connect, run the recipe, read what it said.
pub(crate) fn attempt_recipe(
    cli: &Cli,
    who: &str,
    recipe: &str,
    params: &std::collections::BTreeMap<String, String>,
    check: &dyn Fn(&Recipe) -> Result<(), RecipeError>,
    dry_run: bool,
) -> (Outcome, String) {
    let bad = |code: &str, detail: String| (Outcome::Failed { code: code.into(), retryable: false, detail: safe_inline(&detail.chars().take(200).collect::<String>()) }, String::new());
    let recipe = match resolve_with(cli, recipe, check) {
        Ok(r) => r,
        Err(e) => return bad("invalid_recipe", e),
    };
    let mut c = match Client::connect_named(&crate::socket_path(cli), who) {
        Ok(c) => c,
        Err(code) => return bad("unavailable", format!("{code}: is `deskhand daemon` running at {}?", crate::socket_path(cli).display())),
    };
    match run_recipe(&mut c, &recipe, params, dry_run) {
        Ok(r) => (classify(&r.text, r.is_error), r.text),
        Err(e) => bad("invalid_recipe", e.to_string()),
    }
}

fn attempt(cli: &Cli, s: &Schedule, dry_run: bool) -> (Outcome, String) {
    attempt_recipe(cli, &format!("schedule-{}", s.name), &s.recipe, &s.params, &|r| s.check(r), dry_run)
}

pub fn run(cli: &Cli) -> Result<bool, String> {
    match &cli.command {
        Command::Schedule(ScheduleCmd::List) => list(cli),
        Command::Schedule(ScheduleCmd::Validate(file)) => validate(cli, file),
        Command::Schedule(ScheduleCmd::Run(name)) => run_one(cli, name),
        Command::Schedule(ScheduleCmd::Resume(name)) => resume(cli, name),
        Command::Scheduler => scheduler(cli),
        _ => Err("not a schedule command".into()),
    }
}

fn list(cli: &Cli) -> Result<bool, String> {
    let dir = schedule_dir(cli)?;
    let store = Store::schedules(dir.clone());
    let all = load_schedules(&dir)?;
    if cli.json {
        let rows: Vec<Value> = all.iter().map(|(n, r)| match r.clone().and_then(|s| resolve(cli, &s).map(|_| s)) {
            Ok(s) => {
                let st = store.load_state(&s.name);
                json!({"name": n, "recipe": s.recipe, "every_secs": s.every.as_secs(), "at": s.at.map(|a| a.to_string()), "on_failure": s.on_failure, "paused": st.paused, "failures": st.failures})
            }
            Err(e) => json!({"name": n, "problem": safe_inline(&e)}),
        }).collect();
        println!("{}", Value::Array(rows));
        return Ok(true);
    }
    if all.is_empty() {
        println!("no schedules in {}", dir.display());
        return Ok(true);
    }
    let w = all.iter().map(|(n, _)| n.len()).max().unwrap_or(0);
    for (n, r) in all {
        match r.and_then(|s| resolve(cli, &s).map(|_| s)) {
            Ok(s) => {
                let st = store.load_state(&s.name);
                let status = match &st.paused { Some(why) => format!("PAUSED: {}", safe_inline(why)), None => "running".to_string() };
                println!("{n:w$}  {status}  [{}]", s.summary(), w = w);
            }
            Err(e) => println!("{n:w$}  BROKEN: {}", safe_inline(e.lines().next().unwrap_or("")), w = w),
        }
    }
    Ok(true)
}

fn validate(cli: &Cli, file: &str) -> Result<bool, String> {
    let path = Path::new(file);
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let s = Schedule::parse(&stem, &read_schedule_file(path)?).map_err(|e| e.to_string())?;
    let r = resolve(cli, &s)?;
    println!("ok: {} runs recipe {} (app {}) {}", s.name, safe_inline(&r.name), safe_inline(&r.app), s.summary());
    Ok(true)
}

fn load_one(cli: &Cli, name: &str) -> Result<(Store, Schedule), String> {
    if !valid_schedule_name(name) {
        return Err(format!("{} is not a schedule name", safe_inline(name)));
    }
    let dir = schedule_dir(cli)?;
    owner_only_writable(&dir)?;
    let s = Schedule::parse(name, &read_schedule_file(&dir.join(format!("{name}.toml")))?).map_err(|e| e.to_string())?;
    Ok((Store::schedules(dir), s))
}

/// One run now, through the daemon, as the scheduler would make it. It is not counted: a hand-made run neither
/// pauses a schedule nor clears a failure.
fn run_one(cli: &Cli, name: &str) -> Result<bool, String> {
    let (store, s) = load_one(cli, name)?;
    eprintln!("schedule {}: running {} once now{}; this is not counted as one of its runs", s.name, safe_inline(&s.recipe), if cli.dry_run { " (dry run)" } else { "" });
    let (outcome, text) = attempt(cli, &s, cli.dry_run);
    if !cli.dry_run {
        store.log(&log_line(&s, "manual", 1, &outcome, None));
    }
    println!("{}", if text.is_empty() { describe(&outcome) } else { deskhand_recipes::safe_block(&text) });
    Ok(outcome == Outcome::Ok)
}

fn resume(cli: &Cli, name: &str) -> Result<bool, String> {
    let (store, s) = load_one(cli, name)?;
    let before = store.load_state(&s.name);
    store.save_state(&s.name, &Persisted::default())?;
    match before.paused {
        Some(why) => println!("schedule {}: resumed (it was paused: {}). A running scheduler picks it up within seconds; its next run is {} after that", s.name, safe_inline(&why), if s.at.is_some() { format!("at its next time ({})", s.when()) } else { format!("{}s", s.every.as_secs()) }),
        None => println!("schedule {}: it was not paused; its failure count is cleared", s.name),
    }
    Ok(true)
}

pub(crate) fn describe(o: &Outcome) -> String {
    match o {
        Outcome::Ok => "ok".into(),
        Outcome::Held => "held: the person's stop (Escape twice) is in force; nothing was run".into(),
        Outcome::Failed { code, detail, .. } => format!("failed ({code}): {detail}"),
    }
}

fn log_line(s: &Schedule, kind: &str, attempt: u32, o: &Outcome, next: Option<&Next>) -> Value {
    let (outcome, code, detail) = match o {
        Outcome::Ok => ("ok", Value::Null, Value::Null),
        Outcome::Held => ("held", Value::Null, Value::Null),
        // an invalid_recipe message can quote a parameter value (a bad character, a number); the log keeps none
        Outcome::Failed { code, .. } if code == "invalid_recipe" => ("failed", json!(code), json!("the recipe or its parameters do not pass the checks; `deskhand schedule validate` says why")),
        Outcome::Failed { code, detail, .. } => ("failed", json!(code), json!(detail)),
    };
    // parameter values are never logged: they are what the person typed into the recipe
    json!({"ts_ms": now_ms(), "schedule": s.name, "recipe": s.recipe, "kind": kind, "attempt": attempt, "outcome": outcome, "code": code, "detail": detail,
           "next": next.map(|n| match n { Next::Done => "done".into(), Next::Held => "held".into(), Next::Retry { attempt } => format!("retry {attempt}"), Next::Failed => "failed".into(), Next::Paused(_) => "paused".into() })})
}

/// One scheduler per directory: two would run everything twice. The lock is held as long as the file is kept open.
fn lock_dir(store: &Store) -> Result<std::fs::File, String> {
    store.ensure()?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(false);
    private_file(&mut o);
    let lock = o.open(store.state_dir().join("scheduler.lock")).map_err(|e| format!("cannot open the lock file: {e}"))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!("another `deskhand scheduler` is already running for {}", store.dir.display())),
        Err(std::fs::TryLockError::Error(e)) => Err(format!("cannot lock the scheduler: {e}")),
    }
}

fn scheduler(cli: &Cli) -> Result<bool, String> {
    let sstore = Store::schedules(schedule_dir(cli)?);
    let tstore = Store::triggers(crate::triggercmd::trigger_dir(cli)?);
    // either directory may be missing, not both: someone who only wants triggers has no schedules
    let (have_s, have_t) = (sstore.dir.is_dir(), tstore.dir.is_dir());
    if !have_s && !have_t {
        return Err(format!("neither {} nor {} exists: make one and put a <name>.toml in it (see docs/recipes.md)", sstore.dir.display(), tstore.dir.display()));
    }
    let mut _locks = vec![];
    for (have, store) in [(have_s, &sstore), (have_t, &tstore)] {
        if have {
            _locks.push(lock_dir(store)?);
        }
    }

    let start = Instant::now();
    let ms = |t: Instant| t.duration_since(start).as_millis() as u64;
    let mut active: Vec<(Schedule, State)> = vec![];
    if have_s {
        for (n, r) in load_schedules(&sstore.dir)? {
            match r.and_then(|s| resolve(cli, &s).map(|_| s)) {
                Ok(s) => {
                    let st = State::start(&s, sstore.load_state(&s.name), 0, now_ms());
                    active.push((s, st));
                }
                Err(e) => {
                    eprintln!("schedule {n}: not run: {}", safe_inline(e.lines().next().unwrap_or("")));
                    sstore.log(&json!({"ts_ms": now_ms(), "schedule": n, "outcome": "invalid", "detail": "not usable; `deskhand schedule list` and `deskhand schedule validate` say why"}));
                }
            }
        }
    }
    let mut triggers = if have_t { crate::triggercmd::Triggers::setup(cli, &tstore)? } else { crate::triggercmd::Triggers::none() };
    if active.is_empty() && triggers.len() == 0 {
        return Err(format!("nothing usable in {} or {} (`deskhand schedule list` and `deskhand trigger list` say what is wrong with each)", sstore.dir.display(), tstore.dir.display()));
    }
    for (s, st) in &active {
        eprintln!("schedule {}: {}{}", s.name, s.summary(), st.saved.paused.as_deref().map(|w| format!(" (PAUSED: {})", safe_inline(w))).unwrap_or_default());
    }
    eprintln!("scheduler: {} schedule(s) (the first run of each is its `every` from now, or its next `at` time) and {} trigger(s) (nothing is made up for changes that happened before now); Ctrl-C stops it", active.len(), triggers.len());
    let end = match cli.for_secs {
        Some(s) => Some(start.checked_add(Duration::from_secs(s)).ok_or("--for is too large")?),
        None => None,
    };
    let mut last_poll = Instant::now();
    loop {
        if end.is_some_and(|e| Instant::now() >= e) {
            return Ok(true);
        }
        // a paused schedule or trigger is looked at on disk every couple of seconds: `resume` is how it restarts
        let poll = last_poll.elapsed() >= Duration::from_secs(2);
        if poll {
            last_poll = Instant::now();
        }
        let ran = tick(&sstore, &mut active, &|| ms(Instant::now()), &now_ms, poll, &mut |s| attempt(cli, s, false).0, &mut |l| println!("{l}"))?;
        // what a schedule did to a watched app is no reason to start a trigger
        if ran > 0 && triggers.discard_pending(&tstore) > 0 {
            println!("scheduler: changes made while a schedule ran were not acted on");
        }
        // waits up to a tick for a change in a watched app (or just sleeps one)
        triggers.pump(cli, &tstore, &|| ms(Instant::now()), poll, &mut |l| println!("{l}"))?;
    }
}

/// One pass over the schedules: restart a resumed one, run each that is due, keep what it came to. `clock` is
/// read again after a run, which can take a while. An `Err` means the state could not be kept, which ends the
/// scheduler: a count that is lost could let a paused schedule start again.
fn tick(
    store: &Store,
    active: &mut [(Schedule, State)],
    clock: &dyn Fn() -> u64,
    wall: &dyn Fn() -> u64,
    poll: bool,
    run: &mut dyn FnMut(&Schedule) -> Outcome,
    say: &mut dyn FnMut(String),
) -> Result<u32, String> {
    let mut ran = 0;
    // lateness is judged from when this pass began: another schedule's long run is not this one's fault
    let pass_wall = wall();
    for (s, st) in active.iter_mut() {
        if poll {
            let disk = store.load_state(&s.name);
            if st.saved.paused.is_some() && disk.paused.is_none() {
                *st = State::start(s, Persisted::default(), clock(), wall());
                say(format!("schedule {}: resumed", s.name));
                continue;
            }
            // `schedule resume` on a schedule that is running clears its failure count too
            if st.saved.paused.is_none() && disk.paused.is_none() && disk.failures < st.saved.failures {
                st.saved.failures = disk.failures;
            }
        }
        if !st.is_due(clock(), wall()) {
            continue;
        }
        // a time of day that went by while the machine slept (or the scheduler was busy) is not made up for
        if st.missed(pass_wall) {
            st.skip_missed(s, clock(), wall());
            store.log(&json!({"ts_ms": now_ms(), "schedule": s.name, "recipe": s.recipe, "kind": "scheduled", "outcome": "missed", "detail": "the time had passed by more than 5 minutes; not run"}));
            say(format!("schedule {}: missed its time (the machine was asleep or busy); not run, waiting for the next one", s.name));
            continue;
        }
        let attempt_no = st.retries_used + 1;
        ran += 1;
        let outcome = run(s);
        let next = st.apply(s, &outcome, clock(), wall());
        let what = match (&outcome, &next) {
            (Outcome::Ok, _) => "ok".to_string(),
            (_, Next::Retry { attempt }) => format!("{}; trying again (attempt {attempt}) in {}s", describe(&outcome), s.retry_delay.as_secs()),
            (_, Next::Paused(why)) => format!("{}; PAUSED: {why}. `deskhand schedule resume {}` restarts it", describe(&outcome), s.name),
            _ => describe(&outcome),
        };
        // the state first: a log line or a print that fails (a closed pipe) must not lose a pause
        store.save_state(&s.name, &st.saved).map_err(|e| format!("{e}; stopping, so a paused schedule cannot restart by itself"))?;
        store.log(&log_line(s, "scheduled", attempt_no, &outcome, Some(&next)));
        say(format!("schedule {}: {what}", s.name));
    }
    Ok(ran)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dh-sched-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sched(extra: &str) -> Schedule {
        Schedule::parse("nightly", &format!("recipe = \"textedit-append-text\"\nevery = \"1h\"\n{extra}")).unwrap()
    }

    fn failed(code: &str, retryable: bool) -> Outcome {
        Outcome::Failed { code: code.into(), retryable, detail: "d".into() }
    }

    const HOUR: u64 = 3_600_000;

    #[test]
    fn a_due_schedule_runs_and_a_failure_is_kept_on_disk() {
        let dir = tmp("a");
        let store = Store::schedules(dir.clone());
        let s = sched("on_failure = \"skip\"\nmax_failures = 2\n");
        let mut active = vec![(s.clone(), State::start(&s, Persisted::default(), 0, 0))];
        let now = Cell::new(0u64);
        let runs = Cell::new(0);
        let mut said = vec![];
        let mut go = |outcome: Outcome, said: &mut Vec<String>| {
            tick(&store, &mut active, &|| now.get(), &|| 0, false, &mut |_| { runs.set(runs.get() + 1); outcome.clone() }, &mut |l| said.push(l)).unwrap();
        };
        go(Outcome::Ok, &mut said);
        assert_eq!(runs.get(), 0, "nothing runs at the start");
        now.set(HOUR);
        go(failed("conflict", false), &mut said);
        assert_eq!(runs.get(), 1);
        assert_eq!(store.load_state("nightly"), Persisted { failures: 1, paused: None });
        // not due again until another hour
        now.set(HOUR + 1000);
        go(Outcome::Ok, &mut said);
        assert_eq!(runs.get(), 1);
        now.set(2 * HOUR + 1000);
        go(failed("conflict", false), &mut said);
        let st = store.load_state("nightly");
        assert_eq!(st.failures, 2);
        assert!(st.paused.as_deref().unwrap().contains("conflict"), "{st:?}");
        assert!(said.last().unwrap().contains("PAUSED") && said.last().unwrap().contains("schedule resume nightly"), "{said:?}");
        // paused: never runs again, however long it is left
        now.set(100 * HOUR);
        go(Outcome::Ok, &mut said);
        assert_eq!(runs.get(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn an_at_schedule_runs_at_its_time_and_skips_one_that_was_slept_through() {
        let dir = tmp("at");
        let store = Store::schedules(dir.clone());
        let s = Schedule::parse("morning", "recipe = \"textedit-append-text\"\nat = \"09:00\"\n").unwrap();
        let wall0 = 1_800_000_000_000u64;
        let mut active = vec![(s.clone(), State::start(&s, Persisted::default(), 0, wall0))];
        let due = active[0].1.due_wall_ms.unwrap();
        let wall = Cell::new(wall0);
        let runs = Cell::new(0);
        let mut said = vec![];
        let mut go = |said: &mut Vec<String>| {
            tick(&store, &mut active, &|| 0, &|| wall.get(), false, &mut |_| { runs.set(runs.get() + 1); Outcome::Ok }, &mut |l| said.push(l)).unwrap();
        };
        go(&mut said);
        assert_eq!(runs.get(), 0, "not at the start");
        wall.set(due + 2_000);
        go(&mut said);
        assert_eq!(runs.get(), 1);
        // the next day's time passes while the machine sleeps: it wakes 45 minutes late and does not run
        let next = due + 24 * HOUR;
        wall.set(next + 45 * 60_000);
        go(&mut said);
        assert_eq!(runs.get(), 1);
        assert!(said.last().unwrap().contains("missed its time"), "{said:?}");
        let log = std::fs::read_to_string(dir.join(".state").join(LOG_FILE)).unwrap_or_default();
        assert!(log.contains("\"outcome\":\"missed\""), "{log}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resume_on_disk_restarts_a_paused_schedule_with_a_full_wait() {
        let dir = tmp("b");
        let store = Store::schedules(dir);
        let s = sched("");
        let mut active = vec![(s.clone(), State::start(&s, Persisted::default(), 0, 0))];
        let now = Cell::new(HOUR);
        let mut said = vec![];
        tick(&store, &mut active, &|| now.get(), &|| 0, false, &mut |_| failed("conflict", false), &mut |l| said.push(l)).unwrap();
        assert!(store.load_state("nightly").paused.is_some());
        // still paused on disk: a poll changes nothing
        now.set(2 * HOUR);
        tick(&store, &mut active, &|| now.get(), &|| 0, true, &mut |_| panic!("must not run"), &mut |l| said.push(l)).unwrap();
        // the person resumes it
        store.save_state("nightly", &Persisted::default()).unwrap();
        tick(&store, &mut active, &|| now.get(), &|| 0, true, &mut |_| panic!("a resumed schedule waits a full interval"), &mut |l| said.push(l)).unwrap();
        assert!(said.last().unwrap().contains("resumed"));
        now.set(3 * HOUR);
        let mut ran = false;
        tick(&store, &mut active, &|| now.get(), &|| 0, true, &mut |_| { ran = true; Outcome::Ok }, &mut |l| said.push(l)).unwrap();
        assert!(ran);
    }

    #[test]
    fn a_retry_runs_again_after_the_delay_and_is_logged_without_params() {
        let dir = tmp("c");
        let store = Store::schedules(dir.clone());
        let s = Schedule::parse("nightly", "recipe = \"textedit-append-text\"\nevery = \"1h\"\non_failure = \"retry\"\nretry_delay = \"10s\"\n[params]\ntext = \"SECRET-PARAM-VALUE\"\n").unwrap();
        let mut active = vec![(s.clone(), State::start(&s, Persisted::default(), 0, 0))];
        let now = Cell::new(HOUR);
        let mut said = vec![];
        tick(&store, &mut active, &|| now.get(), &|| 0, false, &mut |_| failed("user_active", true), &mut |l| said.push(l)).unwrap();
        assert!(said[0].contains("trying again (attempt 2) in 10s"), "{said:?}");
        now.set(HOUR + 5_000);
        tick(&store, &mut active, &|| now.get(), &|| 0, false, &mut |_| panic!("too early"), &mut |l| said.push(l)).unwrap();
        now.set(HOUR + 10_000);
        tick(&store, &mut active, &|| now.get(), &|| 0, false, &mut |_| Outcome::Ok, &mut |l| said.push(l)).unwrap();
        assert_eq!(said[1], "schedule nightly: ok");
        assert_eq!(store.load_state("nightly"), Persisted::default());
        let log = std::fs::read_to_string(dir.join(".state").join(LOG_FILE)).unwrap();
        assert_eq!(log.lines().count(), 2);
        assert!(!log.contains("SECRET-PARAM-VALUE"), "{log}");
        assert!(log.contains("\"attempt\":2"), "{log}");
    }

    #[test]
    fn a_damaged_state_file_means_paused_not_run() {
        let dir = tmp("d");
        let store = Store::schedules(dir.clone());
        store.ensure().unwrap();
        std::fs::write(dir.join(".state").join("nightly.json"), "{not json").unwrap();
        let st = store.load_state("nightly");
        assert!(st.paused.as_deref().unwrap().contains("damaged"), "{st:?}");
        // a missing one is a schedule never run
        assert_eq!(store.load_state("other"), Persisted::default());
    }

    #[cfg(unix)]
    #[test]
    fn state_is_kept_private_and_a_state_that_cannot_be_saved_stops_the_scheduler() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp("e");
        let store = Store::schedules(dir.clone());
        store.save_state("nightly", &Persisted::default()).unwrap();
        assert_eq!(std::fs::metadata(dir.join(".state")).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(dir.join(".state").join("nightly.json")).unwrap().permissions().mode() & 0o777, 0o600);
        // a directory where the state file should go: the save fails, and so does the tick
        std::fs::remove_file(dir.join(".state").join("nightly.json")).unwrap();
        std::fs::create_dir(dir.join(".state").join("nightly.json")).unwrap();
        let s = sched("");
        let mut active = vec![(s.clone(), State::start(&s, Persisted::default(), 0, 0))];
        let r = tick(&store, &mut active, &|| HOUR, &|| 0, false, &mut |_| Outcome::Ok, &mut |_| {});
        assert!(r.is_err());
    }

    #[test]
    fn resume_clears_the_count_of_a_schedule_that_is_running() {
        let store = Store::schedules(tmp("g"));
        let s = sched("on_failure = \"skip\"\nmax_failures = 3\n");
        let mut active = vec![(s.clone(), State::start(&s, Persisted::default(), 0, 0))];
        let now = Cell::new(HOUR);
        tick(&store, &mut active, &|| now.get(), &|| 0, false, &mut |_| failed("conflict", false), &mut |_| {}).unwrap();
        assert_eq!(store.load_state("nightly").failures, 1);
        store.save_state("nightly", &Persisted::default()).unwrap(); // `schedule resume`
        tick(&store, &mut active, &|| now.get(), &|| 0, true, &mut |_| panic!("not due"), &mut |_| {}).unwrap();
        now.set(2 * HOUR);
        tick(&store, &mut active, &|| now.get(), &|| 0, false, &mut |_| failed("conflict", false), &mut |_| {}).unwrap();
        assert_eq!(store.load_state("nightly").failures, 1, "the count started again from the resume");
    }

    #[cfg(unix)]
    #[test]
    fn a_schedule_directory_others_can_write_to_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp("h");
        std::fs::write(dir.join("good.toml"), "recipe = \"textedit-append-text\"\nevery = \"1h\"\n").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(load_schedules(&dir).unwrap_err().contains("written by others"));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(load_schedules(&dir).is_ok());
    }

    #[test]
    fn a_log_line_for_a_bad_recipe_quotes_nothing() {
        let s = sched("");
        let o = Outcome::Failed { code: "invalid_recipe".into(), retryable: false, detail: "value 12345 is too big".into() };
        assert!(!log_line(&s, "scheduled", 1, &o, None).to_string().contains("12345"));
    }

    #[test]
    fn schedule_files_are_read_with_care() {
        let dir = tmp("f");
        std::fs::write(dir.join("good.toml"), "recipe = \"textedit-append-text\"\nevery = \"1h\"\n").unwrap();
        std::fs::write(dir.join("Bad Name.toml"), "x").unwrap();
        std::fs::write(dir.join("broken.toml"), "recipe = ").unwrap();
        std::fs::write(dir.join("big.toml"), "#".repeat(MAX_SCHEDULE_BYTES + 10)).unwrap();
        std::fs::write(dir.join("note.txt"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("good.toml"), dir.join("link.toml")).unwrap();
        let all = load_schedules(&dir).unwrap();
        let get = |n: &str| all.iter().find(|(x, _)| x == n).map(|(_, r)| r.is_ok());
        assert_eq!(get("good"), Some(true));
        assert_eq!(get("broken"), Some(false));
        assert_eq!(get("big"), Some(false));
        assert!(all.iter().any(|(n, r)| n.contains("Bad Name") && r.is_err()));
        assert!(get("note").is_none());
        #[cfg(unix)]
        assert_eq!(get("link"), Some(false), "a link is not followed");
    }
}
