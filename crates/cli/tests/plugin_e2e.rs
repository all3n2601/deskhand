//! A plugin nobody compiled into the kernel (examples/plugins/word-count, plain Python), driven
//! through the real daemon and CLI: the "add a capability with zero kernel edits" check.
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }
fn examples() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins") }

fn python_available() -> bool {
    Command::new("python3").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

struct Daemon { child: Child, sock: PathBuf, audit: PathBuf }

impl Daemon {
    fn start(name: &str, extra: &[&str]) -> Self {
        let sock = std::env::temp_dir().join(format!("dh-plug-{name}-{}.sock", std::process::id()));
        let audit = std::env::temp_dir().join(format!("dh-plug-{name}-{}.jsonl", std::process::id()));
        let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
        let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).args(extra)
            .stderr(Stdio::piped()).spawn().unwrap();
        // wait for the plugin summary lines, which come after "listening"
        let mut err = BufReader::new(child.stderr.take().unwrap());
        let mut seen = String::new();
        loop {
            let mut l = String::new();
            assert!(err.read_line(&mut l).unwrap() > 0, "daemon exited early: {seen}");
            seen.push_str(&l);
            if l.starts_with("plugin ") || (!extra.contains(&"--plugins") && l.contains("listening")) { break; }
        }
        std::mem::forget(err);
        Daemon { child, sock, audit }
    }

    fn cli(&self, args: &[&str]) -> (bool, String, String) {
        let o = bin().args(args).arg("--socket").arg(&self.sock).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = (std::fs::remove_file(&self.sock), std::fs::remove_file(&self.audit));
    }
}

#[test]
fn a_python_plugin_with_a_grant_reads_what_another_client_wrote() {
    if !python_available() { eprintln!("SKIPPED: python3 not installed"); return; }
    let ex = examples();
    let d = Daemon::start("ok", &["--plugins", ex.to_str().unwrap(), "--grant", "word-count=read_tree"]);

    let (ok, out, err) = d.cli(&["append", "TextEdit", "--role", "AXTextArea", "the quick brown fox"]);
    assert!(ok, "{err}");
    assert!(out.contains("verified"));
    // the CLI's session ended, which freed its lease; now call the plugin
    let (ok, out, err) = d.cli(&["plugin", "call", "word-count", "count_words", r#"{"app":"TextEdit"}"#, "--json"]);
    assert!(ok, "{err}");
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v, serde_json::json!({"id": "0.1", "words": 4}));

    let (ok, out, _) = d.cli(&["plugin", "list"]);
    assert!(ok);
    assert!(out.contains("word-count") && out.contains("running=true") && out.contains(r#"granted=["read_tree"]"#), "{out}");

    // the audit log has the call (plugin and tool name only) and the plugin's own read
    std::thread::sleep(std::time::Duration::from_millis(200));
    let log = std::fs::read_to_string(&d.audit).unwrap();
    assert!(log.contains("name=plugin:word-count") && log.contains("word-count/count_words"), "{log}");
    assert!(!log.contains("quick brown"), "appended text must not be logged");
}

#[test]
fn the_same_plugin_without_a_grant_is_refused_and_the_refusal_is_audited() {
    if !python_available() { return; }
    let ex = examples();
    let d = Daemon::start("nogrant", &["--plugins", ex.to_str().unwrap()]);
    let (ok, _, err) = d.cli(&["plugin", "call", "word-count", "count_words", r#"{"app":"TextEdit"}"#]);
    assert!(!ok);
    assert!(err.contains("permission_denied"), "{err}");
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(std::fs::read_to_string(&d.audit).unwrap().contains("plugin.denied"));
    let (_, out, _) = d.cli(&["plugin", "list"]);
    assert!(out.contains("granted=[]"), "{out}");
}

#[test]
fn a_grant_cannot_exceed_what_the_manifest_asks_for_and_bad_input_is_clear() {
    if !python_available() { return; }
    let ex = examples();
    let d = Daemon::start("cap", &["--plugins", ex.to_str().unwrap(), "--grant", "word-count=read_tree,act"]);
    let (ok, _, err) = d.cli(&["plugin", "call", "word-count", "peek_and_type", r#"{"app":"TextEdit","text":"x"}"#]);
    assert!(!ok && err.contains("permission_denied"), "{err}");
    let (_, out, _) = d.cli(&["tree", "TextEdit"]);
    assert!(out.contains("[0.1] AXTextArea = \"\""), "nothing was written: {out}");
    let (ok, _, err) = d.cli(&["plugin", "call", "word-count", "count_words", "{not json"]);
    assert!(!ok && err.contains("not valid JSON"), "{err}");
    let (ok, _, err) = d.cli(&["plugin", "call", "ghost", "t"]);
    assert!(!ok && err.contains("not_found"), "{err}");
}

#[test]
fn plugin_list_without_a_daemon_shows_manifests_and_flags_invalid_ones() {
    let root = std::env::temp_dir().join(format!("dh-plug-list-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("broken")).unwrap();
    std::fs::write(root.join("broken/plugin.json"), r#"{"name":"broken","version":"1","protocol":1,"command":["x"],"permissions":["root"]}"#).unwrap();
    let ex = examples();
    let o = bin().args(["plugin", "list", "--plugins"]).arg(&ex).output().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success() && out.contains("word-count 0.1.0 wants [read_tree] tools [count_words,peek_and_type]"), "{out}");
    let o = bin().args(["plugin", "list", "--plugins"]).arg(&root).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).contains("INVALID"), "{}", String::from_utf8_lossy(&o.stdout));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_daemon_survives_a_bad_grant_flag() {
    let sock = std::env::temp_dir().join(format!("dh-plug-badgrant-{}.sock", std::process::id()));
    let audit = std::env::temp_dir().join(format!("dh-plug-badgrant-{}.jsonl", std::process::id()));
    let ex = examples();
    let o = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit)
        .args(["--plugins", ex.to_str().unwrap(), "--grant", "word-count=root"]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("unknown permission"), "{}", String::from_utf8_lossy(&o.stderr));
    let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
}
