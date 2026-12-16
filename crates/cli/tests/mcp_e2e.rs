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
    assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 6);

    let (t, e) = m.tool("read_tree", json!({"app": "TextEdit"}));
    assert!(!e && t.contains("AXTextArea"), "{t}");
    let (t, e) = m.tool("append_text", json!({"app": "TextEdit", "role": "AXTextArea", "text": "via mcp"}));
    assert!(!e && t.contains("verified"), "{t}");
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

fn start_daemon(name: &str) -> (Child, PathBuf, PathBuf) {
    let sock = std::env::temp_dir().join(format!("dh-mcp-{name}-{}.sock", std::process::id()));
    let audit = std::env::temp_dir().join(format!("dh-mcp-{name}-{}.jsonl", std::process::id()));
    let _ = (std::fs::remove_file(&sock), std::fs::remove_file(&audit));
    let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(&audit).stderr(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stderr.take().unwrap()).read_line(&mut line).unwrap();
    assert!(line.contains("listening"), "{line}");
    (child, sock, audit)
}

#[test]
fn through_the_daemon_mcp_holds_a_lease_and_other_agents_are_kept_out() {
    let (mut daemon, sock, audit) = start_daemon("lease");
    let s = sock.to_str().unwrap();
    let mut m = Mcp::start(&["--socket", s]);

    let (t, e) = m.tool("append_text", json!({"app": "TextEdit", "role": "AXTextArea", "text": "mcp was here"}));
    assert!(!e && t.contains("verified"), "{t}");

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
