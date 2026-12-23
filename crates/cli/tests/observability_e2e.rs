//! End-to-end tests for `deskhand top` and opt-in OTLP/HTTP JSON export (R7.8).
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_deskhand"))
}

struct Daemon {
    child: Child,
    sock: PathBuf,
    audit: PathBuf,
}

impl Daemon {
    fn start(extra: &[&str]) -> Self {
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let sock = std::env::temp_dir().join(format!("dh-obs-{}-{n}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let audit = std::env::temp_dir().join(format!("dh-obs-{}-{n}.audit.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&audit);
        let mut child = bin()
            .args(["daemon", "--fake", "--socket"])
            .arg(&sock)
            .arg("--audit")
            .arg(&audit)
            .args(extra)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.contains("listening"), "daemon said: {line}");
        std::thread::spawn(move || {
            let mut sink = String::new();
            while reader.read_line(&mut sink).unwrap_or(0) > 0 {
                sink.clear();
            }
        });
        Daemon { child, sock, audit }
    }

    fn cli(&self, args: &[&str]) -> (bool, String, String) {
        let o = bin()
            .args(args)
            .arg("--socket")
            .arg(&self.sock)
            .output()
            .unwrap();
        (
            o.status.success(),
            String::from_utf8_lossy(&o.stdout).into(),
            String::from_utf8_lossy(&o.stderr).into(),
        )
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.sock);
        let _ = std::fs::remove_file(&self.audit);
    }
}

#[test]
fn top_once_prints_table_without_control_codes() {
    let d = Daemon::start(&[]);
    let (ok, _, err) = d.cli(&["append", "TextEdit", "--role", "AXTextArea", "hello-top"]);
    assert!(ok, "{err}");

    let (ok, out, err) = d.cli(&["top", "--once"]);
    assert!(ok, "{err}");
    assert!(!out.contains('\x1b'), "non-TTY stdout must have no ANSI escapes: {out:?}");
    for required in [
        "sessions 1",
        "actions/min",
        "last action",
        "append_text",
        "outcome=ok",
        "focus steals",
        "budget use",
        "cache hits",
        "hung-app refusals",
    ] {
        assert!(out.contains(required), "missing {required:?} in:\n{out}");
    }
}

#[test]
fn daemon_refuses_non_loopback_otel_http_without_insecure_remote() {
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let sock = std::env::temp_dir().join(format!("dh-obs-refuse-{}-{n}.sock", std::process::id()));
    let audit = std::env::temp_dir().join(format!("dh-obs-refuse-{}-{n}.audit.jsonl", std::process::id()));
    let o = bin()
        .args([
            "daemon",
            "--fake",
            "--socket",
        ])
        .arg(&sock)
        .args(["--audit"])
        .arg(&audit)
        .args(["--otel-endpoint", "http://192.168.10.20:4318"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(stderr.contains("--otel-insecure-remote"), "{stderr}");
    assert!(!sock.exists(), "must not bind socket when OTel endpoint is refused");
    let _ = std::fs::remove_file(&audit);
}

#[test]
fn daemon_exports_otlp_json_to_local_collector_without_secrets() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let collector = std::thread::spawn(move || {
        for _ in 0..10 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            reader.read_line(&mut req_line).unwrap();
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            let mut body = vec![0u8; content_len];
            reader.read_exact(&mut body).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
            let body_str = String::from_utf8_lossy(&body);
            if body_str.contains("\"append_text\"") {
                tx.send((req_line, body)).unwrap();
                break;
            }
        }
    });

    let ep = format!("http://{addr}");
    let d = Daemon::start(&["--otel-endpoint", &ep, "--otel-interval", "1"]);
    let secret = "SECRET_E2E_PASSWORD_VALUE_999";
    let (ok, _, err) = d.cli(&["append", "TextEdit", "--role", "AXTextArea", secret]);
    assert!(ok, "{err}");

    let (req_line, body_bytes) = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("OTLP collector should receive a request");
    collector.join().unwrap();
    assert_eq!(req_line.trim(), "POST /v1/metrics HTTP/1.1");

    let body = String::from_utf8(body_bytes).unwrap();
    assert!(!body.contains(secret), "secret leaked in OTLP body: {body}");
    assert!(!body.contains("TextEdit"), "app name leaked in OTLP body: {body}");

    let v: Value = serde_json::from_str(&body).unwrap();
    let metrics = v["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
        .as_array()
        .unwrap();
    let latency = metrics
        .iter()
        .find(|m| m["name"] == "deskhand.action.latency")
        .unwrap();
    let pts = latency["histogram"]["dataPoints"].as_array().unwrap();
    assert!(
        pts.iter().any(|p| p["attributes"][0]["value"]["stringValue"] == "append_text"
            && p["attributes"][1]["value"]["stringValue"] == "ok"),
        "expected append_text/ok histogram point: {pts:?}"
    );
}
