//! The real `deskhand mcp` binary, spoken to the way an MCP client does: JSON lines on stdio.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    next: u64,
}

impl Mcp {
    fn start(args: &[&str]) -> Self {
        let mut child = bin().arg("mcp").args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take();
        let out = BufReader::new(child.stdout.take().unwrap());
        Mcp { child, stdin, out, next: 1 }
    }

    fn send(&mut self, v: Value) {
        let w = self.stdin.as_mut().unwrap();
        writeln!(w, "{v}").unwrap();
        w.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("stdout must be pure protocol, got {line:?}: {e}"));
        assert_eq!(v["id"], json!(id));
        v
    }

    fn tool(&mut self, name: &str, args: Value) -> (String, bool) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        (r["result"]["content"][0]["text"].as_str().unwrap().to_string(), r["result"]["isError"].as_bool().unwrap())
    }

    fn finish(mut self) -> String {
        drop(self.stdin.take()); // EOF on stdin ends the server
        let status = self.child.wait().unwrap();
        assert!(status.success());
        let mut err = String::new();
        std::io::Read::read_to_string(self.child.stderr.as_mut().unwrap(), &mut err).unwrap();
        err
    }
}

#[test]
fn a_client_can_handshake_list_and_call_tools_over_stdio() {
    let mut m = Mcp::start(&["--fake"]);
    let r = m.request("initialize", json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}));
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
    m.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let r = m.request("tools/list", json!({}));
    assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 60); // 29 + 20 browser (wave2, browser_read, browser_form_snapshot, browser_release_tab, browser_element_at, browser_dialog, browser_handle_dialog, browser_page_errors, browser_upload_file, browser_frames and browser_request_credentials) + 2 window (wave3) + ocr (wave4) + type_secret (r4.5) + zoom, quit_app + list_displays, file_picker_state, file_picker_choose + get_media_state, media_control

    let (t, e) = m.tool("read_tree", json!({"app": "TextEdit"}));
    assert!(!e && t.contains(" TextArea") && !t.contains("AX"), "{t}");
    let area = t.lines().find(|l| l.contains(" TextArea")).unwrap().trim_start().split(' ').next().unwrap().to_string();
    let (t, e) = m.tool("append_text", json!({"app": "TextEdit", "role": "TextArea", "text": "via mcp"}));
    assert!(!e && t.contains("verified"), "{t}");
    // a name from the read acts on what it named, over the wire
    let (t, e) = m.tool("set_value", json!({"app": "TextEdit", "id": area, "text": "by name"}));
    assert!(!e && t.contains("verified"), "{t}");
    let (t, e) = m.tool("set_value", json!({"app": "TextEdit", "id": "e999", "text": "x"}));
    assert!(e && t.contains("not_found"), "{t}");
    let (t, e) = m.tool("read_tree", json!({"app": "Nope"}));
    assert!(e && t.contains("not_found"), "{t}");
    let err = m.finish();
    assert!(!err.contains("Traceback") && !err.contains("panicked"), "{err}");
}

#[test]
fn the_stateless_era_works_without_initialize() {
    let mut m = Mcp::start(&["--fake"]);
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28"});
    let r = m.request("server/discover", json!({"_meta": meta}));
    assert_eq!(r["result"]["resultType"], "complete");
    let r = m.request("tools/call", json!({"name": "doctor", "arguments": {}, "_meta": meta}));
    assert_eq!(r["result"]["resultType"], "complete");
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("[ok]"));
    m.finish();
}

#[test]
fn policy_flags_apply_to_the_in_process_server() {
    let mut m = Mcp::start(&["--fake", "--deny", "TextEdit"]);
    let (t, e) = m.tool("read_tree", json!({"app": "TextEdit"}));
    assert!(e && t.contains("policy_blocked"), "{t}");
    m.finish();
}

fn start_daemon(name: &str, extra: &[&str]) -> (Child, PathBuf, PathBuf) {
    let sock = std::env::temp_dir().join(format!("dh-mcp-{name}-{}.sock", std::process::id()));
    let audit = std::env::temp_dir().join(format!("dh-mcp-{name}-{}.jsonl", std::process::id()));
    let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
    let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).args(extra).stderr(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stderr.take().unwrap()).read_line(&mut line).unwrap();
    assert!(line.contains("listening"), "{line}");
    (child, sock, audit)
}

#[test]
fn through_the_daemon_mcp_holds_a_lease_and_other_agents_are_kept_out() {
    let (mut daemon, sock, audit) = start_daemon("lease", &[]);
    let s = sock.to_str().unwrap();
    let mut m = Mcp::start(&["--socket", s]);

    let (t, e) = m.tool("append_text", json!({"app": "TextEdit", "role": "AXTextArea", "text": "mcp was here"}));
    assert!(!e && t.contains("verified"), "{t}");
    // names work through the daemon too (the client keeps its own table)
    let (t, _) = m.tool("read_tree", json!({"app": "TextEdit"}));
    let area = t.lines().find(|l| l.contains(" TextArea")).unwrap().trim_start().split(' ').next().unwrap().to_string();
    let (t, e) = m.tool("press", json!({"app": "TextEdit", "id": area, "dry_run": true}));
    assert!(!e && t.contains("TextArea"), "{t}");

    // the MCP session now holds TextEdit: a second agent cannot act on it...
    let o = bin().args(["append", "TextEdit", "--role", "AXTextArea", "intruder", "--socket", s]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("locked"), "{}", String::from_utf8_lossy(&o.stderr));
    // ...but can read, and sees the MCP agent's write
    let o = bin().args(["tree", "TextEdit", "--socket", s]).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).contains("mcp was here"));

    m.finish(); // MCP disconnects, so the lease is freed
    let t0 = std::time::Instant::now();
    loop {
        let o = bin().args(["append", "TextEdit", "--role", "AXTextArea", " + cli", "--socket", s]).output().unwrap();
        if o.status.success() { break; }
        assert!(t0.elapsed().as_secs() < 3, "lease was never freed");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let log = std::fs::read_to_string(&audit).unwrap();
    assert!(log.contains("name=mcp") && log.contains("act.request"));
    assert!(!log.contains("mcp was here"), "text must not be logged");
    let _ = daemon.kill();
    let _ = daemon.wait();
    let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
}

#[test]
fn the_daemons_policy_applies_to_mcp_calls_through_it() {
    let (mut daemon, sock, audit) = start_daemon("deny", &["--deny", "TextEdit"]);
    let mut m = Mcp::start(&["--socket", sock.to_str().unwrap()]);
    for (name, args) in [("read_tree", json!({"app": "TextEdit"})), ("screenshot", json!({"app": "TextEdit"})), ("set_value", json!({"app": "TextEdit", "id": "0.1", "text": "x"}))] {
        let (t, e) = m.tool(name, args);
        assert!(e && t.contains("policy_blocked"), "{name}: {t}");
    }
    m.finish();
    let _ = daemon.kill();
    let _ = daemon.wait();
    let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
}

#[test]
fn the_five_new_tools_are_served_through_the_daemon() {
    let (mut daemon, sock, audit) = start_daemon("five", &[]);
    let mut m = Mcp::start(&["--socket", sock.to_str().unwrap()]);
    let r = m.request("tools/list", json!({}));
    let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 60);
    for n in ["list_displays", "file_picker_state", "file_picker_choose", "get_media_state", "media_control"] {
        assert!(names.contains(&n), "{n} is not served: {names:?}");
    }
    // what the fake platform answers: no displays or Open panels off macOS, and a file nobody allowed is refused by policy
    let (t, e) = m.tool("list_displays", json!({}));
    assert!(e && t.starts_with("error: unsupported"), "{t}");
    let (t, e) = m.tool("file_picker_state", json!({"app": "TextEdit"}));
    assert!(e && t.starts_with("error: unsupported"), "{t}");
    let (t, e) = m.tool("file_picker_choose", json!({"app": "TextEdit", "picker_id": "abc", "path": "/tmp/cv.pdf"}));
    assert!(e && t.starts_with("error: policy_blocked") && t.contains("--upload-dirs"), "{t}");
    let (t, e) = m.tool("get_media_state", json!({"app": "TextEdit"}));
    assert!(!e && t.starts_with("media in TextEdit: playback=unknown"), "{t}");
    let (t, e) = m.tool("media_control", json!({"app": "TextEdit", "action": "play"}));
    assert!(e && t.starts_with("error: not_found") && t.contains("play/pause"), "{t}");
    m.finish();
    let _ = daemon.kill();
    let _ = daemon.wait();
    let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
}
