//! Event-driven recipe runs (R7.2) with the real binary: a change in a watched app runs a recipe through the daemon.
use deskhand_core::{Action, Api, ElementId};
use deskhand_rpc::Client;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

struct Daemon { child: Child, sock: PathBuf, audit: PathBuf, dir: PathBuf, tdir: PathBuf, _stderr: BufReader<std::process::ChildStderr> }

impl Daemon {
    fn start(tag: &str, extra: &[&str]) -> Self {
        let id = format!("dh-trg-{}-{tag}", std::process::id());
        let sock = std::env::temp_dir().join(format!("{id}.sock"));
        let audit = std::env::temp_dir().join(format!("{id}.audit.jsonl"));
        let dir = std::env::temp_dir().join(format!("{id}-d"));
        let tdir = dir.join("triggers");
        let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit), std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&tdir).unwrap();
        let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).args(extra).stderr(Stdio::piped()).spawn().unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        stderr.read_line(&mut line).unwrap();
        assert!(line.contains("listening"), "daemon said: {line}");
        Daemon { child, sock, audit, dir, tdir, _stderr: stderr }
    }

    fn write(&self, name: &str, text: &str) { std::fs::write(self.tdir.join(format!("{name}.toml")), text).unwrap(); }

    fn cmd(&self, args: &[&str]) -> std::process::Output {
        let mut c = bin();
        c.args(args).arg("--socket").arg(&self.sock).arg("--trigger-dir").arg(&self.tdir);
        if args[0] == "scheduler" { c.arg("--schedule-dir").arg(self.dir.join("no-schedules-here")); }
        c.output().unwrap()
    }

    fn log(&self) -> String { std::fs::read_to_string(self.tdir.join(".state").join("trigger-log.jsonl")).unwrap_or_default() }
    fn audit_text(&self) -> String { std::fs::read_to_string(&self.audit).unwrap_or_default() }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = (std::fs::remove_file(&self.sock), std::fs::remove_file(&self.audit), std::fs::remove_dir_all(&self.dir));
    }
}

fn text(o: &std::process::Output) -> String { format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)) }

/// Notes is watched; the recipe types into TextEdit (the fake has one app, so the trigger watches TextEdit with a filter).
const TRIGGER: &str = "recipe = \"textedit-append-text\"\nwatch = \"TextEdit\"\ncontains = \"go-trigger\"\ncooldown = \"5s\"\n[params]\ntext = \"AUTO-REPLY\"\n";

fn scheduler(d: &Daemon, secs: &str) -> Child {
    bin().args(["scheduler", "--for", secs, "--socket"]).arg(&d.sock).arg("--trigger-dir").arg(&d.tdir).arg("--schedule-dir").arg(d.dir.join("no-schedules-here")).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
}

fn type_somewhere(d: &Daemon, what: &str) {
    // the recipe the trigger started may still hold TextEdit's lease for a moment: the person tries again, as a person would
    let mut last = String::new();
    for _ in 0..40 {
        let mut c = Client::connect_named(&d.sock, "the person").unwrap();
        let done = c.tree("TextEdit").map_err(|e| format!("{e:?}")).and_then(|_| c.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), what.into())).map(|_| ()).map_err(|e| format!("{e:?}")));
        match done {
            Ok(()) => return,
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("could not type into TextEdit: {last}");
}

#[test]
fn a_change_runs_the_recipe_through_the_daemon_once_and_never_logs_what_changed() {
    let d = Daemon::start("fire", &[]);
    d.write("auto", TRIGGER);
    let sched = scheduler(&d, "9");
    std::thread::sleep(Duration::from_millis(1500)); // subscribed
    type_somewhere(&d, "nothing to see");
    std::thread::sleep(Duration::from_millis(1000));
    assert!(!d.audit_text().contains("name=trigger-auto"), "a change that does not match runs nothing");
    type_somewhere(&d, "please GO-TRIGGER now");
    let t0 = Instant::now();
    while !d.audit_text().contains("name=trigger-auto") {
        assert!(t0.elapsed() < Duration::from_secs(6), "the recipe never ran: {}", d.log());
        std::thread::sleep(Duration::from_millis(100));
    }
    // its own typing, and a second matching change inside the cooldown, run nothing more
    type_somewhere(&d, "go-trigger again");
    let out = sched.wait_with_output().unwrap();
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("1 trigger(s)") && said.contains("trigger auto: ok"), "{said}");
    assert_eq!(d.audit_text().lines().filter(|l| l.contains("session.open") && l.contains("name=trigger-auto")).count(), 1, "exactly one run: {}", d.audit_text());
    let log = d.log();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.contains("\"outcome\":\"ok\"") && log.contains("\"change\":\"value_changed\""), "{log}");
    assert!(!log.to_lowercase().contains("go-trigger") && !log.contains("AUTO-REPLY"), "no event text and no parameter in the log: {log}");
}

#[test]
fn the_daemons_policy_decides_what_may_be_watched() {
    let d = Daemon::start("deny", &["--deny", "TextEdit"]);
    d.write("auto", TRIGGER);
    let o = d.cmd(&["scheduler", "--for", "2"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("cannot watch TextEdit yet") && text(&o).contains("trying again every 30s"), "{}", text(&o));
    assert!(d.log().contains("subscribe_failed"), "{}", d.log());
}

#[test]
fn a_trigger_that_would_feed_itself_is_refused_and_a_quitting_recipe_too() {
    let d = Daemon::start("refuse", &[]);
    d.write("loop", "recipe = \"textedit-append-text\"\nwatch = \"TextEdit\"\n[params]\ntext = \"x\"\n");
    let o = d.cmd(&["trigger", "validate", d.tdir.join("loop.toml").to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("its own typing"), "{}", text(&o));
    // typing is a value change: naming value changes alone is not a filter
    d.write("loop2", "recipe = \"textedit-append-text\"\nwatch = \"TextEdit\"\non = [\"value_changed\"]\n[params]\ntext = \"x\"\n");
    assert_eq!(d.cmd(&["trigger", "validate", d.tdir.join("loop2.toml").to_str().unwrap()]).status.code(), Some(1));
    d.write("fine", TRIGGER);
    let o = d.cmd(&["trigger", "validate", d.tdir.join("fine.toml").to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    let o = d.cmd(&["trigger", "list"]);
    assert!(text(&o).contains("BROKEN") && text(&o).contains("running") , "{}", text(&o));
}

#[test]
fn run_is_manual_logged_and_uncounted_and_resume_clears_a_pause() {
    let d = Daemon::start("run", &[]);
    d.write("auto", TRIGGER);
    let o = d.cmd(&["trigger", "run", "auto"]);
    assert!(o.status.success() && text(&o).contains("ran all 1 steps"), "{}", text(&o));
    assert!(d.log().contains("\"how\":\"manual\""), "{}", d.log());
    std::fs::create_dir_all(d.tdir.join(".state")).unwrap();
    std::fs::write(d.tdir.join(".state").join("auto.json"), "{\"failures\":1,\"paused\":\"it would have run a 21th time in an hour\"}").unwrap();
    assert!(text(&d.cmd(&["trigger", "list"])).contains("PAUSED"));
    let o = d.cmd(&["trigger", "resume", "auto"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(!text(&d.cmd(&["trigger", "list"])).contains("PAUSED"));
    // without a daemon, nothing runs on its own
    let o = bin().args(["trigger", "run", "auto"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
}
