//! Real binaries end to end, with a Rust stand-in for the browser extension:
//!   fake extension <-native-messaging frames-> deskhand-browser-host <-socket-> deskhand daemon <- deskhand CLI
use deskhand_browser::host::{read_frame, write_frame};
use deskhand_core::{Action, Api, BrowserOp, Capability, ElementId, ErrorCode};
use deskhand_rpc::Client;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

fn host_bin() -> PathBuf {
    let name = if cfg!(windows) { "deskhand-browser-host.exe" } else { "deskhand-browser-host" };
    PathBuf::from(env!("CARGO_BIN_EXE_deskhand")).with_file_name(name)
}

struct Stack {
    daemon: Child,
    host: Option<Child>,
    sock: PathBuf,
    bridge: PathBuf,
    audit: PathBuf,
}

impl Stack {
    fn start() -> Self { Self::start_with(&[]) }

    /// The default stack allows `x.test` only; `extra` are more daemon flags.
    fn start_with(extra: &[&std::ffi::OsStr]) -> Self { Self::start_sites(&["--allow-sites", "x.test"], extra) }

    fn start_sites(site_flags: &[&str], extra: &[&std::ffi::OsStr]) -> Self {
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let p = |s: &str| std::env::temp_dir().join(format!("dh-bro-{}-{n}.{s}", std::process::id()));
        let (sock, bridge, audit) = (p("sock"), p("bridge"), p("audit"));
        for f in [&sock, &bridge, &audit, &deskhand_browser::token_path(&bridge)] { let _ = std::fs::remove_file(f); }
        let mut daemon = bin()
            .args(["daemon", "--fake", "--browser-bridge"]).args(site_flags).arg("--socket").arg(&sock)
            .arg("--bridge").arg(&bridge).arg("--audit").arg(&audit)
            .args(extra)
            .stderr(Stdio::piped()).spawn().unwrap();
        // the daemon prints two "listening" lines (main socket, then bridge)
        let mut err = BufReader::new(daemon.stderr.take().unwrap());
        let mut seen = String::new();
        while !(seen.contains("browser bridge listening")) {
            let mut l = String::new();
            assert!(err.read_line(&mut l).unwrap() > 0, "daemon exited early: {seen}");
            seen.push_str(&l);
        }
        std::mem::forget(err); // keep the pipe open so the daemon never gets SIGPIPE
        Stack { daemon, host: None, sock, bridge, audit }
    }

    fn token(&self) -> PathBuf { deskhand_browser::token_path(&self.bridge) }

    /// The audit log, as text.
    fn audit_text(&self) -> String { std::fs::read_to_string(&self.audit).unwrap_or_default() }

    /// Wait until the audit log says a peer was refused for `code`.
    fn wait_refused(&self, code: &str) -> String {
        let t0 = std::time::Instant::now();
        loop {
            let log = self.audit_text();
            if let Some(l) = log.lines().find(|l| l.contains("bridge.peer_refused") && l.contains(code)) { return l.to_string(); }
            assert!(t0.elapsed().as_secs() < 5, "no `bridge.peer_refused` with {code} in the audit log: {log}");
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    }

    /// Launch the real host binary the way a browser would, and act as the extension on its stdio.
    fn attach_extension(&mut self) {
        let host_path = host_bin();
        self.attach_extension_through(&host_path);
    }

    /// Start `host_path` the way a browser would and speak the extension's side; returns when the daemon has the browser.
    fn attach_extension_through(&mut self, host_path: &std::path::Path) {
        self.spawn_extension(host_path);
        self.wait_attached();
    }

    fn spawn_extension(&mut self, host_path: &std::path::Path) {
        let mut host = Command::new(host_path)
            .arg("chrome-extension://fakedaknbclodkmheppfhhbnnobmlmhd/") // browsers pass the caller's origin
            .env("DESKHAND_BRIDGE", &self.bridge)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut to_host = host.stdin.take().unwrap();
        let mut from_host = host.stdout.take().unwrap();
        write_frame(&mut to_host, json!({"type": "hello", "browser": "chrome", "extension_version": "test"}).to_string().as_bytes()).unwrap();
        std::thread::spawn(move || {
            let mut name = String::new();
            while let Ok(Some(f)) = read_frame(&mut from_host) {
                let v: Value = serde_json::from_slice(&f).unwrap();
                if v["type"] == "ready" { continue; }
                let id = v["id"].clone();
                let out = match v["cmd"].as_str().unwrap_or("") {
                    "tabs" => json!({"id": id, "ok": [{"tab": 5, "title": "Sign up", "url": "https://x.test/", "active": true}, {"tab": 6, "title": "My Bank", "url": "https://bank.example/", "active": false}]}),
                    "snapshot" => json!({"id": id, "ok": {"id": "", "role": "AXWebArea", "title": "Sign up", "value": "https://x.test/", "children": [
                        {"id": "0", "role": "AXTextField", "title": "Name", "value": name.clone()},
                        {"id": "1", "role": "AXButton", "title": "Submit"}]}}),
                    "append" => {
                        let before = name.clone();
                        name.push_str(v["text"].as_str().unwrap());
                        json!({"id": id, "ok": {"before": before, "after": name.clone(), "verified": true}})
                    }
                    "click" | "watch" => json!({"id": id, "ok": {}}),
                    "select" => json!({"id": id, "ok": {"tab": 5, "url": "https://x.test/", "title": "Sign up", "loading": false}}),
                    _ => json!({"id": id, "err": "unsupported"}),
                };
                if write_frame(&mut to_host, out.to_string().as_bytes()).is_err() { break; }
            }
        });
        self.host = Some(host);
    }

    fn wait_attached(&self) {
        // wait until the daemon has registered the browser
        let t0 = std::time::Instant::now();
        loop {
            let o = self.cli(&["doctor"]);
            if o.1.contains("attached: Chrome") { break; }
            assert!(t0.elapsed().as_secs() < 5, "browser never attached: {}", o.1);
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    }

    fn cli(&self, args: &[&str]) -> (bool, String, String) {
        let o = bin().args(args).arg("--socket").arg(&self.sock).output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        if let Some(h) = self.host.as_mut() { let _ = h.kill(); let _ = h.wait(); }
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        for f in [&self.sock, &self.bridge, &self.audit, &self.token()] { let _ = std::fs::remove_file(f); }
    }
}

#[test]
fn the_cli_reads_and_writes_a_web_page_through_the_whole_chain() {
    let mut s = Stack::start();
    s.attach_extension();

    let (ok, out, err) = s.cli(&["tree", "Chrome"]);
    assert!(ok, "{err}");
    assert!(out.contains("[0] AXWebArea \"Sign up\" = \"https://x.test/\""), "{out}");
    assert!(out.contains("[0.0] AXTextField \"Name\"") && out.contains("[0.1] AXButton \"Submit\""), "{out}");

    // the policy allows x.test only: the bank tab is a placeholder, and its name and address never reach the CLI
    assert!(out.contains("[1] AXWebArea \"[blocked by site policy]\""), "{out}");
    assert!(!out.contains("Bank") && !out.contains("bank.example"), "{out}");

    // a write to the tab the person is looking at is refused until the session has taken it over (audit B3): the CLI has no
    // `browser_select_tab`, so it can read that page but not change it
    let (ok, _, err) = s.cli(&["append", "Chrome", "--role", "AXTextField", "Ada"]);
    assert!(!ok && err.contains("not_found"), "{err}");
    let (_, out, _) = s.cli(&["tree", "Chrome"]);
    assert!(!out.contains("= \"Ada\""), "nothing was written: {out}");

    // a session that takes the tab over writes to it exactly as it would to a desktop app, verified by read-back
    let mut agent = Client::connect_named(&s.sock, "agent").unwrap();
    agent.lease("Chrome", None).unwrap();
    let tree = agent.tree("Chrome").unwrap();
    assert!(tree.children[0].children.len() == 2);
    assert_eq!(agent.act("Chrome", &Action::AppendText(ElementId("0.0".into()), "Ada".into())).unwrap_err(), ErrorCode::NotFound, "not its tab yet");
    agent.capability(&Capability::Browser { app: "Chrome".into(), op: BrowserOp::SelectTab { tab: 5, show: false } }).unwrap();
    agent.tree("Chrome").unwrap();
    let o = agent.act("Chrome", &Action::AppendText(ElementId("0.0".into()), "Ada".into())).unwrap();
    assert!(o.verified && o.after.as_deref() == Some("Ada"), "{o:?}");
    assert_eq!(agent.tree("Chrome").unwrap().children[0].children[0].value.as_deref(), Some("Ada"));
    // and the person's tab is that session's now: another session reads nothing of it
    let (_, out, _) = s.cli(&["tree", "Chrome"]);
    assert!(!out.contains("AXTextField"), "{out}");

    // the desktop backend is untouched, and every action is in the audit log
    let (ok, out, _) = s.cli(&["tree", "TextEdit"]);
    assert!(ok && out.contains("AXTextArea"));
    let log = std::fs::read_to_string(&s.audit).unwrap();
    assert!(log.contains("\"app\":\"Chrome\"") && log.contains("act.request"), "{log}");
    assert!(!log.contains("\"Ada\"") && log.contains("append_text 0.0 (3 chars)"));
}

#[test]
fn a_deny_list_alone_opens_every_other_site() {
    let mut s = Stack::start_sites(&["--deny-sites", "bank.example"], &[]);
    s.attach_extension();
    let (ok, out, err) = s.cli(&["tree", "Chrome"]);
    assert!(ok, "{err}");
    // no --allow-sites: x.test is open, and only the denied bank tab is a placeholder
    assert!(out.contains("[0] AXWebArea \"Sign up\" = \"https://x.test/\""), "{out}");
    assert!(out.contains("[1] AXWebArea \"[blocked by site policy]\""), "{out}");
    assert!(!out.contains("Bank") && !out.contains("bank.example"), "{out}");
}

#[test]
fn allow_all_sites_still_honours_a_deny_list() {
    let mut s = Stack::start_sites(&["--allow-all-sites", "--deny-sites", "bank.example"], &[]);
    s.attach_extension();
    let (_, out, _) = s.cli(&["tree", "Chrome"]);
    assert!(out.contains("https://x.test/") && out.contains("[1] AXWebArea \"[blocked by site policy]\""), "{out}");
}

#[test]
fn without_an_extension_chrome_falls_through_to_the_desktop_backend() {
    let s = Stack::start();
    let (ok, out, _) = s.cli(&["doctor"]);
    assert!(ok && out.contains("no browser attached"), "{out}");
    // the fake desktop backend is named TextEdit, so "Chrome" is simply not found there
    let (ok, _, err) = s.cli(&["tree", "Chrome"]);
    assert!(!ok && err.contains("not_found"), "{err}");
}

#[test]
fn closing_the_browser_detaches_it() {
    let mut s = Stack::start();
    s.attach_extension();
    let mut host = s.host.take().unwrap();
    let _ = host.kill();
    let _ = host.wait();
    let t0 = std::time::Instant::now();
    loop {
        let (_, out, _) = s.cli(&["doctor"]);
        if out.contains("no browser attached") { break; }
        assert!(t0.elapsed().as_secs() < 5, "never detached: {out}");
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
}

#[test]
fn the_host_tells_the_extension_when_there_is_no_daemon() {
    let host_bin = host_bin();
    let o = Command::new(host_bin)
        .env("DESKHAND_BRIDGE", std::env::temp_dir().join("dh-no-such-bridge.sock"))
        .stdin(Stdio::null()).output().unwrap();
    assert!(!o.status.success());
    let mut c = std::io::Cursor::new(o.stdout);
    let frame = read_frame(&mut c).unwrap().expect("an error frame");
    assert_eq!(serde_json::from_slice::<Value>(&frame).unwrap()["error"], "daemon_unavailable");
}

#[test]
fn browser_install_writes_only_our_manifest_with_the_pinned_extension_id() {
    let dir = std::env::temp_dir().join(format!("dh-bro-install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dev.deskhand.desktop.json"), "other tool").unwrap();

    let hostdir = dir.join("hostbin");
    let o = bin().args(["browser", "install", "--browser", "chrome", "--host-dir"]).arg(&hostdir).arg("--dir").arg(&dir).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let m: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("dev.deskhand.engine.json")).unwrap()).unwrap();
    assert_eq!(m["name"], "dev.deskhand.engine");
    assert_eq!(m["allowed_origins"][0], "chrome-extension://fakedaknbclodkmheppfhhbnnobmlmhd/");
    assert_eq!(m["path"].as_str().unwrap(), hostdir.join(host_bin().file_name().unwrap()).to_str().unwrap(), "the manifest must point at the installed copy, not the build tree");
    assert!(std::path::Path::new(m["path"].as_str().unwrap()).is_file(), "the host binary the manifest points at must exist");
    assert_eq!(std::fs::read_to_string(dir.join("dev.deskhand.desktop.json")).unwrap(), "other tool");

    let o = bin().args(["browser", "install", "--browser", "firefox", "--extension-id", "x@y.z", "--host-dir"]).arg(&hostdir).arg("--dir").arg(&dir).output().unwrap();
    assert!(o.status.success());
    let m: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("dev.deskhand.engine.json")).unwrap()).unwrap();
    assert_eq!(m["allowed_extensions"][0], "x@y.z");

    let o = bin().args(["browser", "uninstall", "--browser", "chrome", "--dir"]).arg(&dir).output().unwrap();
    assert!(o.status.success());
    assert!(!dir.join("dev.deskhand.engine.json").exists());
    assert!(dir.join("dev.deskhand.desktop.json").exists(), "uninstall must not touch other manifests");

    // refusals
    assert!(!bin().args(["browser", "install", "--browser", "safari", "--dir"]).arg(&dir).output().unwrap().status.success());
    assert!(!bin().args(["browser", "install", "--dir"]).arg(&dir).output().unwrap().status.success());
    assert!(!bin().args(["browser", "install", "--browser", "chrome", "--extension-id", "*", "--dir"]).arg(&dir).output().unwrap().status.success());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- B1: who may connect to the bridge ----

#[test]
#[cfg(unix)]
fn the_session_secret_is_a_private_file_beside_the_bridge_socket() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stack::start();
    let md = std::fs::metadata(s.token()).expect("the daemon wrote the session secret before it opened the socket");
    assert_eq!(md.permissions().mode() & 0o777, 0o600);
    let secret = std::fs::read_to_string(s.token()).unwrap();
    assert!(secret.len() >= 32 && secret.chars().all(|c| c.is_ascii_hexdigit()), "random hex, not a fixed word");
    // and it is never printed or logged
    assert!(!s.audit_text().contains(secret.trim()));
}

#[test]
#[cfg(unix)]
fn a_process_that_knows_the_secret_but_is_not_the_host_is_refused_and_audited() {
    use std::io::Write;
    let s = Stack::start();
    let secret = std::fs::read_to_string(s.token()).unwrap();
    // the test program runs as this user and has read the secret file, like malware of the same user would; it is not an installed host
    let conn = deskhand_rpc::Stream::connect(&s.bridge).unwrap();
    (&conn).write_all(deskhand_browser::peer::auth_line(secret.trim()).as_bytes()).unwrap();
    writeln!(&conn, "{}", json!({"type": "hello", "browser": "chrome"})).unwrap();
    let mut line = String::new();
    assert_eq!(BufReader::new(&conn).read_line(&mut line).unwrap_or(0), 0, "nothing is answered to a refused peer: {line}");
    let entry = s.wait_refused("not_the_host");
    assert!(entry.contains("\"session\":\"bridge\"") && entry.contains("policy_blocked") && entry.contains("peer_pid="), "{entry}");
    assert!(!entry.contains(secret.trim()), "the log never holds the secret");
    let (ok, out, _) = s.cli(&["doctor"]);
    assert!(ok && out.contains("no browser attached") && out.contains("1 peer(s) refused by the bridge"), "{out}");
    assert!(out.contains("not_the_host"), "{out}");
}

#[test]
fn the_real_host_with_the_wrong_secret_is_refused_and_audited() {
    let mut s = Stack::start();
    // another daemon's secret (or a stale one): same file, same mode, different bytes
    std::fs::write(s.token(), "7".repeat(64)).unwrap();
    s.spawn_extension(&host_bin());
    let entry = s.wait_refused("bad_secret");
    assert!(entry.contains("policy_blocked"), "{entry}");
    let (_, out, _) = s.cli(&["doctor"]);
    assert!(out.contains("no browser attached"), "the refused host did not attach: {out}");
    assert!(out.contains("deskhand browser install"), "doctor says how to fix a refused host: {out}");
    assert!(!s.audit_text().contains(&"7".repeat(64)), "the log never holds a presented secret");
}

#[test]
fn the_host_stops_when_the_secret_file_cannot_be_trusted() {
    let s = Stack::start();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(s.token(), std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    #[cfg(not(unix))]
    std::fs::remove_file(s.token()).unwrap();
    let o = Command::new(host_bin()).env("DESKHAND_BRIDGE", &s.bridge).stdin(Stdio::null()).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("deskhand-browser-host"), "{}", String::from_utf8_lossy(&o.stderr));
    // The host connects first and reads the secret after (so that it is the secret of the daemon it reached), then stops. The daemon
    // may therefore log a peer that was gone before the kernel could name its program (`not_the_host`): that depends on timing and
    // is not what is being checked. What must hold is that the host never presented a secret and never attached.
    let log = s.audit_text();
    assert!(!log.contains("bad_secret"), "{log}");
    let (_, out, _) = s.cli(&["doctor"]);
    assert!(out.contains("no browser attached"), "the host that stopped did not attach: {out}");
}

#[test]
fn a_host_installed_with_browser_install_attaches_when_it_is_the_one_the_daemon_was_told_about() {
    // the real install command (manifest and copied host in a throwaway place), then a daemon that names that copy
    let dir = std::env::temp_dir().join(format!("dh-bro-instattach-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let hostdir = dir.join("hostbin");
    let o = bin().args(["browser", "install", "--browser", "chrome", "--host-dir"]).arg(&hostdir).arg("--dir").arg(&dir).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let installed = hostdir.join(host_bin().file_name().unwrap());
    assert!(installed.is_file());
    // that copy is not the host next to the daemon and no browser reads this manifest: unnamed, it is refused ...
    let mut s = Stack::start();
    s.spawn_extension(&installed);
    #[cfg(unix)]
    s.wait_refused("not_the_host");
    drop(s);
    // ... and named with --bridge-host, it attaches through the whole chain
    let mut s = Stack::start_with(&[std::ffi::OsStr::new("--bridge-host"), installed.as_os_str()]);
    s.attach_extension_through(&installed);
    let (ok, out, err) = s.cli(&["tree", "Chrome"]);
    assert!(ok && out.contains("AXWebArea"), "{out} {err}");
    assert!(!s.audit_text().contains("bridge.peer_refused"), "{}", s.audit_text());
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}
