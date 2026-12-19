//! Live recording (R7.2) with the real binary: `deskhand daemon --record <dir>` writes a trace per session, and
//! `deskhand replay` runs it again.
use deskhand_core::{Action, Api, ElementId};
use deskhand_rpc::Client;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

struct Daemon { child: Child, sock: PathBuf, audit: PathBuf, rec: PathBuf, _stderr: BufReader<std::process::ChildStderr> }

impl Daemon {
    fn start(tag: &str) -> Self {
        let id = format!("dh-rec-{}-{tag}", std::process::id());
        let sock = std::env::temp_dir().join(format!("{id}.sock"));
        let audit = std::env::temp_dir().join(format!("{id}.audit.jsonl"));
        let rec = std::env::temp_dir().join(format!("{id}-traces"));
        let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit), std::fs::remove_dir_all(&rec));
        let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).arg("--record").arg(&rec).stderr(Stdio::piped()).spawn().unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut all = String::new();
        // the daemon says it listens, then that it is recording (the person is told before anything is kept)
        for _ in 0..4 {
            let mut line = String::new();
            stderr.read_line(&mut line).unwrap();
            all.push_str(&line);
            if all.contains("listening") && all.contains("recording: every session") { break; }
        }
        assert!(all.contains("recording: every session") && all.contains("listening"), "daemon said: {all}");
        Daemon { child, sock, audit, rec, _stderr: stderr }
    }

    fn files(&self) -> Vec<PathBuf> {
        let mut v: Vec<_> = std::fs::read_dir(&self.rec).map(|d| d.map(|e| e.unwrap().path()).collect()).unwrap_or_default();
        v.sort();
        v
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = (std::fs::remove_file(&self.sock), std::fs::remove_file(&self.audit), std::fs::remove_dir_all(&self.rec));
    }
}

fn wait_for_file(d: &Daemon) -> PathBuf {
    let t0 = Instant::now();
    loop {
        if let Some(f) = d.files().pop() { return f; }
        assert!(t0.elapsed() < Duration::from_secs(5), "no trace file appeared");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn a_recorded_session_replays_and_holds_what_the_agent_did() {
    let d = Daemon::start("a");
    {
        let mut c = Client::connect_named(&d.sock, "scripted agent").unwrap();
        c.tree("TextEdit").unwrap();
        assert!(c.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "recorded hello".into())).unwrap().verified);
        c.tree("TextEdit").unwrap();
    }
    let file = wait_for_file(&d);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.lines().next().unwrap().contains("\"backend\":\"live\"") && text.contains("scripted agent"), "{text}");
    assert!(text.contains("recorded hello"), "typed text is part of the recording: {text}");
    // replay on the in-memory app: same steps, same results
    let o = bin().args(["replay"]).arg(&file).args(["--fake", "--verify", "--json"]).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}{}", String::from_utf8_lossy(&o.stderr));
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["verdict"], "ok", "{out}");
    assert!(!out.contains("recorded hello"), "a report holds no typed text");
    // on the real desktop it needs --live and an allow-list, as for any trace
    let o = bin().args(["replay"]).arg(&file).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn two_sessions_are_two_files_and_a_refusal_is_in_its_file() {
    let d = Daemon::start("b");
    let mut one = Client::connect_named(&d.sock, "one").unwrap();
    let mut two = Client::connect_named(&d.sock, "two").unwrap();
    one.tree("TextEdit").unwrap();
    two.tree("TextEdit").unwrap();
    assert!(one.tree("NoSuchApp").is_err());
    let t0 = Instant::now();
    while d.files().len() < 2 { assert!(t0.elapsed() < Duration::from_secs(5)); std::thread::sleep(Duration::from_millis(25)); }
    let all: Vec<String> = d.files().iter().map(|f| std::fs::read_to_string(f).unwrap()).collect();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|t| t.contains("\"scenario\":\"one\"") && t.contains("not_found")), "{all:?}");
    assert!(all.iter().any(|t| t.contains("\"scenario\":\"two\"") && !t.contains("not_found")), "{all:?}");
}

#[test]
fn record_only_applies_to_the_daemon() {
    let o = bin().args(["mcp", "--fake", "--record", "/tmp/x"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("--record only applies to `daemon`"), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn a_recording_becomes_a_recipe_that_runs_with_a_new_value() {
    let d = Daemon::start("c");
    {
        let mut c = Client::connect_named(&d.sock, "recipe source").unwrap();
        c.tree("TextEdit").unwrap();
        assert!(c.act("TextEdit", &Action::AppendText(ElementId("0.1".into()), "hello recorded world".into())).unwrap().verified);
    }
    let file = wait_for_file(&d);
    let dir = std::env::temp_dir().join(format!("dh-rec-{}-c-recipes", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("my-flow.toml");
    let o = bin().args(["recipe", "from-trace"]).arg(&file).args(["--name", "my-flow", "--param", "who=recorded world", "--out"]).arg(&out).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let toml = std::fs::read_to_string(&out).unwrap();
    assert!(toml.contains("hello {{who}}") && toml.contains("role = \"AXTextArea\"") && !toml.contains("id ="), "{toml}");
    // an existing file is never overwritten
    let again = bin().args(["recipe", "from-trace"]).arg(&file).args(["--name", "my-flow", "--out"]).arg(&out).output().unwrap();
    assert!(!again.status.success() && String::from_utf8_lossy(&again.stderr).contains("never overwritten"), "{}", String::from_utf8_lossy(&again.stderr));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), toml);
    // the loader accepts it, and it runs on the in-memory app with another value
    let o = bin().args(["recipe", "validate"]).arg(&out).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = bin().args(["recipe", "run", "my-flow", "--fake", "--param", "who=there", "--json", "--recipe-dir"]).arg(&dir).output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&out).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // the flags mean nothing elsewhere, and the name is required
    let o = bin().args(["recipe", "from-trace"]).arg(&file).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", String::from_utf8_lossy(&o.stderr));
    let o = bin().args(["recipe", "list", "--keep-ids"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}
