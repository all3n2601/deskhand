//! Scheduled recipe runs (R7.2) with the real binary: a schedule runs a recipe through a daemon, so the daemon's
//! policy applies; a failure is kept and a paused schedule stays paused.
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

struct Daemon { child: Child, sock: PathBuf, audit: PathBuf, dir: PathBuf, _stderr: BufReader<std::process::ChildStderr> }

impl Daemon {
    fn start(tag: &str, extra: &[&str]) -> Self {
        let id = format!("dh-sch-{}-{tag}", std::process::id());
        let sock = std::env::temp_dir().join(format!("{id}.sock"));
        let audit = std::env::temp_dir().join(format!("{id}.audit.jsonl"));
        let dir = std::env::temp_dir().join(format!("{id}-schedules"));
        let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit), std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).args(extra).stderr(Stdio::piped()).spawn().unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        stderr.read_line(&mut line).unwrap();
        assert!(line.contains("listening"), "daemon said: {line}");
        Daemon { child, sock, audit, dir, _stderr: stderr }
    }

    fn write(&self, name: &str, text: &str) { std::fs::write(self.dir.join(format!("{name}.toml")), text).unwrap(); }

    fn cmd(&self, args: &[&str]) -> std::process::Output {
        let mut c = bin();
        c.args(args).arg("--socket").arg(&self.sock).arg("--schedule-dir").arg(&self.dir);
        // never the real ~/.config/deskhand/triggers
        if args[0] == "scheduler" { c.arg("--trigger-dir").arg(self.dir.join("no-triggers-here")); }
        c.output().unwrap()
    }

    fn log(&self) -> String { std::fs::read_to_string(self.dir.join(".state").join("schedule-log.jsonl")).unwrap_or_default() }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = (std::fs::remove_file(&self.sock), std::fs::remove_file(&self.audit), std::fs::remove_dir_all(&self.dir));
    }
}

fn text(o: &std::process::Output) -> String { format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)) }

const APPEND: &str = "recipe = \"textedit-append-text\"\nevery = \"1h\"\n[params]\ntext = \"scheduled-hello\"\n";

#[test]
fn schedule_run_goes_through_the_daemon_and_is_logged_without_its_parameters() {
    let d = Daemon::start("run", &[]);
    d.write("nightly", APPEND);
    let o = d.cmd(&["schedule", "run", "nightly"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("ran all 1 steps"), "{}", text(&o));
    let log = d.log();
    assert!(log.contains("\"schedule\":\"nightly\"") && log.contains("\"kind\":\"manual\"") && log.contains("\"outcome\":\"ok\""), "{log}");
    assert!(!log.contains("scheduled-hello"), "a parameter value is not logged: {log}");
    // the daemon saw it: its audit log has the action
    let audit = std::fs::read_to_string(&d.audit).unwrap_or_default();
    assert!(audit.contains("append_text") || audit.contains("AppendText"), "{audit}");
    // a dry run runs nothing and logs nothing more
    let before = d.log().lines().count();
    let o = d.cmd(&["schedule", "run", "nightly", "--dry-run"]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(d.log().lines().count(), before);
}

#[test]
fn the_daemons_policy_applies_to_an_unattended_run() {
    let d = Daemon::start("deny", &["--deny", "TextEdit"]);
    d.write("nightly", APPEND);
    let o = d.cmd(&["schedule", "run", "nightly"]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("policy_blocked"), "{}", text(&o));
    let log = d.log();
    assert!(log.contains("\"outcome\":\"failed\"") && log.contains("policy_blocked"), "{log}");
}

#[test]
fn without_a_daemon_nothing_is_scheduled_to_run() {
    let o = bin().args(["schedule", "run", "x"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    assert!(text(&o).contains("through a daemon"), "{}", text(&o));
    let o = bin().args(["scheduler"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
}

#[test]
fn a_schedule_for_a_recipe_that_quits_or_is_only_in_the_project_directory_is_refused() {
    let d = Daemon::start("refuse", &[]);
    let rd = std::env::temp_dir().join(format!("dh-sch-{}-recipes", std::process::id()));
    let _ = std::fs::remove_dir_all(&rd);
    std::fs::create_dir_all(&rd).unwrap();
    std::fs::write(rd.join("quitter.toml"), "name = \"quitter\"\ndescription = \"quits\"\napp = \"TextEdit\"\n\n[[steps]]\ntool = \"quit_app\"\n").unwrap();
    d.write("q", "recipe = \"quitter\"\nevery = \"1h\"\n");
    let o = d.cmd(&["schedule", "validate", d.dir.join("q.toml").to_str().unwrap(), "--recipe-dir", rd.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("not run unattended"), "{}", text(&o));
    // a recipe in ./recipes of the directory the scheduler starts in is never found
    let cwd = std::env::temp_dir().join(format!("dh-sch-{}-cwd", std::process::id()));
    let _ = std::fs::remove_dir_all(&cwd);
    std::fs::create_dir_all(cwd.join("recipes")).unwrap();
    std::fs::write(cwd.join("recipes").join("mine.toml"), "name = \"mine\"\ndescription = \"d\"\napp = \"TextEdit\"\n\n[[steps]]\ntool = \"press_key\"\nkey = \"a\"\n").unwrap();
    d.write("m", "recipe = \"mine\"\nevery = \"1h\"\n");
    let o = bin().current_dir(&cwd).args(["schedule", "validate"]).arg(d.dir.join("m.toml")).output().unwrap();
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("no recipe named"), "{}", text(&o));
    let _ = (std::fs::remove_dir_all(&rd), std::fs::remove_dir_all(&cwd));
}

#[test]
fn a_paused_schedule_is_listed_and_not_run_and_resume_clears_it() {
    let d = Daemon::start("paused", &[]);
    d.write("nightly", APPEND);
    std::fs::create_dir_all(d.dir.join(".state")).unwrap();
    std::fs::write(d.dir.join(".state").join("nightly.json"), "{\"failures\":3,\"paused\":\"3 failed run(s) in a row; the last was conflict\"}").unwrap();
    let o = d.cmd(&["schedule", "list"]);
    assert!(text(&o).contains("PAUSED: 3 failed run(s) in a row"), "{}", text(&o));
    let o = d.cmd(&["schedule", "list", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v[0]["paused"], "3 failed run(s) in a row; the last was conflict");
    // the scheduler starts, says it is paused, and runs nothing in the seconds it is up
    let o = d.cmd(&["scheduler", "--for", "2"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("PAUSED"), "{}", text(&o));
    assert!(d.log().is_empty(), "nothing ran: {}", d.log());
    let o = d.cmd(&["schedule", "resume", "nightly"]);
    assert!(o.status.success() && text(&o).contains("resumed"), "{}", text(&o));
    assert!(!text(&d.cmd(&["schedule", "list"])).contains("PAUSED"));
}

#[test]
fn the_scheduler_does_not_run_at_start_and_only_one_runs_per_directory() {
    let d = Daemon::start("lock", &[]);
    d.write("nightly", APPEND);
    d.write("broken", "recipe = ");
    let first = bin().args(["scheduler", "--for", "4", "--socket"]).arg(&d.sock).arg("--schedule-dir").arg(&d.dir).arg("--trigger-dir").arg(d.dir.join("no-triggers-here")).stderr(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    let o = d.cmd(&["scheduler", "--for", "1"]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("already running"), "{}", text(&o));
    let out = first.wait_with_output().unwrap();
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("schedule broken: not run") && said.contains("1 schedule(s)"), "{said}");
    // every = 1h: no run in those seconds, so no run line
    assert!(!said.contains("schedule nightly: ok"), "{said}");
    assert!(!d.log().contains("\"kind\":\"scheduled\""), "{}", d.log());
}

/// `at = "HH:MM"` for the next minute on this machine's clock, started with at least 25 seconds to spare (the setup
/// that follows takes well under a second). `None` when that minute is next to a clock change (it may not exist).
#[cfg(unix)]
fn next_minute_local() -> Option<String> {
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    if now() % 60 > 35 {
        std::thread::sleep(Duration::from_secs((60 - now() % 60) as u64 + 1));
    }
    let t = now();
    let target = (t / 60 + 1) * 60;
    let off = |x: i64| deskhand_recipes::local_offset_secs(x).unwrap();
    if [t - 7200, t + 7200, target + 3600, target - 3600].iter().any(|x| off(*x) != off(t)) {
        return None;
    }
    let local = target + off(t);
    let minute = local.div_euclid(60).rem_euclid(24 * 60);
    Some(format!("{:02}:{:02}", minute / 60, minute % 60))
}

#[cfg(unix)]
#[test]
fn a_time_of_day_schedule_runs_at_its_time_and_once() {
    let d = Daemon::start("at", &[]);
    let Some(at) = next_minute_local() else {
        eprintln!("skipped: a clock change is within two hours");
        return;
    };
    d.write("morning", &format!("recipe = \"textedit-append-text\"\nat = \"{at}\"\n[params]\ntext = \"scheduled-hello\"\n"));
    let o = d.cmd(&["schedule", "list"]);
    assert!(text(&o).contains(&format!("at {at}")), "{}", text(&o));
    let o = d.cmd(&["schedule", "list", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v[0]["at"], at.as_str());
    // at most 35 seconds away: the scheduler stays up for 70 and runs it once, not at start
    let o = d.cmd(&["scheduler", "--for", "70"]);
    assert!(o.status.success(), "{}", text(&o));
    let log = d.log();
    assert_eq!(log.matches("\"kind\":\"scheduled\"").count(), 1, "{log}\n{}", text(&o));
    assert!(log.contains("\"outcome\":\"ok\"") && !log.contains("scheduled-hello"), "{log}");
}

#[test]
fn a_schedule_names_a_gap_or_a_time_of_day_not_both() {
    let d = Daemon::start("both", &[]);
    d.write("a", "recipe = \"textedit-append-text\"\nevery = \"1h\"\nat = \"09:00\"\n");
    d.write("b", "recipe = \"textedit-append-text\"\nat = \"9am\"\n");
    let o = text(&d.cmd(&["schedule", "list"]));
    assert!(o.matches("BROKEN").count() == 2, "{o}");
}
