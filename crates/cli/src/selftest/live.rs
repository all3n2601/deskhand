//! The real services: the person at the terminal, `lsappinfo` for the front app, the private daemons the kit starts, and
//! subprocesses. Nothing here is run by the unit tests except the pure helpers at the bottom.
use super::desk::{self, Desk, McpDesk};
use super::services::{capture, daemon_argv, make_private_dir, random_token, remove_scratch_dir, Cleanup, CleanupLine, CleanupStep, CmdOut, Scratch, Services};
use super::Opts;
use deskhand_rpc::Client;
use serde_json::json;
use std::io::{IsTerminal, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Daemon {
    label: &'static str,
    child: Child,
    socket: PathBuf,
    log: PathBuf,
    audit: PathBuf,
}

pub struct LiveServices {
    exe: PathBuf,
    repo: Option<PathBuf>,
    results: PathBuf,
    scratch: Option<Scratch>,
    main: Option<Daemon>,
    fg: Option<Daemon>,
    procs: Vec<Option<Child>>,
    cleanup: Cleanup,
}

impl LiveServices {
    pub fn new(o: &Opts) -> Self {
        // the scripts are run with node: never guess where from. `--repo`, or else the source tree this binary was built from
        let repo = o.repo.clone().or_else(built_from);
        Self {
            exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("deskhand")),
            repo,
            results: o.results.clone(),
            scratch: None,
            main: None,
            fg: None,
            procs: vec![],
            cleanup: Cleanup::default(),
        }
    }

    fn command(&self, argv: &[String]) -> Command {
        let mut c = Command::new(if argv[0] == "deskhand" { self.exe.as_os_str().to_owned() } else { argv[0].clone().into() });
        c.args(&argv[1..]);
        // its own process group: a Ctrl-C at the terminal reaches the kit only, which then stops what it started, in order
        c.process_group(0);
        if let Some(r) = &self.repo { c.current_dir(r); }
        // the extension/test scripts take the binary from here (and the browser host from beside it)
        c.env("DESKHAND_BIN", &self.exe);
        c
    }

    fn start_daemon(&mut self, label: &'static str) -> Result<Daemon, String> {
        let s = self.scratch.as_ref().ok_or("no scratch directory")?;
        let socket = s.dir.join(format!("{}.sock", &label[..1]));
        let audit = s.dir.join(format!("audit-{label}.jsonl"));
        let log = s.dir.join(format!("daemon-{label}.log"));
        let mut argv = vec!["deskhand".to_string()];
        argv.extend(daemon_argv(s, label));
        let logf = std::fs::File::create(&log).map_err(|e| format!("cannot write {}: {e}", log.display()))?;
        let child = self.command(&argv).stdin(Stdio::null()).stdout(Stdio::null()).stderr(logf).spawn()
            .map_err(|e| format!("cannot start the {label} daemon: {e}"))?;
        let mut d = Daemon { label, child, socket, log, audit };
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            if Client::connect_bare(&d.socket).is_ok() {
                self.cleanup.push(CleanupStep::StopDaemon { label: label.into(), pid: d.child.id() });
                return Ok(d);
            }
            if let Ok(Some(st)) = d.child.try_wait() {
                return Err(format!("the {label} daemon exited ({st}): {}", std::fs::read_to_string(&d.log).unwrap_or_default().trim()));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        end(&mut d.child);
        Err(format!("the {label} daemon did not open its socket in 10 s"))
    }

    fn connect(socket: &Path, name: &str) -> Result<Box<dyn Desk>, String> {
        Client::connect_named(socket, name).map(|c| Box::new(McpDesk(c)) as Box<dyn Desk>).map_err(|c| deskhand_rpc::unreachable_message(c, socket))
    }

    fn stop(&mut self, label: &str) -> Result<String, String> {
        let d = if self.main.as_ref().is_some_and(|d| d.label == label) { self.main.take() } else if self.fg.as_ref().is_some_and(|d| d.label == label) { self.fg.take() } else { None };
        let Some(mut d) = d else { return Ok(format!("the {label} daemon was not running")) };
        end(&mut d.child);
        // keep its log and audit log with the evidence, the scratch directory goes next
        let logs = self.results.join("logs");
        if let Err(e) = super::kept_dir(&logs) { return Ok(format!("stopped pid {}; its logs were not kept: {e}", d.child.id())); }
        for f in [&d.log, &d.audit] {
            if let (Some(n), Ok(bytes)) = (f.file_name(), std::fs::read(f)) { let _ = super::write_kept(&logs.join(n), &bytes, false); }
        }
        Ok(format!("stopped pid {}; its log and audit log were copied to {}", d.child.id(), logs.display()))
    }

    fn close_window(&mut self, app: &str, title_has: &str) -> Result<String, String> {
        let Some(sock) = self.main.as_ref().map(|d| d.socket.clone()) else { return Err("the daemon is gone; close it by hand if it is still open".into()) };
        let mut d = Self::connect(&sock, "selftest-cleanup")?;
        let list = d.tool("list_windows", json!({"app": app}));
        let Some(w) = desk::windows(&list.text).into_iter().find(|w| w.title.contains(title_has)) else { return Ok("it was not open".into()) };
        let r = d.tool("manage_window", json!({"app": app, "id": w.id, "op": "close"}));
        if r.error { Err(format!("{}: {}", w.title, r.text)) } else { Ok(format!("closed {:?}", w.title)) }
    }

    fn quit(&mut self, app: &str) -> Result<String, String> {
        let Some(sock) = self.main.as_ref().map(|d| d.socket.clone()) else { return Err(format!("the daemon is gone; quit {app} yourself")) };
        let mut d = Self::connect(&sock, "selftest-cleanup")?;
        let r = d.tool("quit_app", json!({"app": app}));
        if r.error { Err(format!("{} (quit it yourself; choose Don't Save for the scratch documents)", r.text)) } else { Ok(r.text) }
    }
}

/// The checkout this binary was built from, when it is still there (a release binary built elsewhere has none).
pub fn built_from() -> Option<PathBuf> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    p.join("extension/test").is_dir().then(|| p.canonicalize().unwrap_or(p))
}

/// The front app's name from `lsappinfo info -only name <asn>`, which prints `"LSDisplayName"="Terminal"` on some systems and
/// `"Terminal" ASN:0x0-0x1234: (in front)` followed by the record's fields on others.
pub fn parse_lsappinfo_name(out: &str) -> Option<String> {
    let kv = out.lines().find_map(|l| l.split_once('=').filter(|(k, _)| k.contains("Name")).map(|(_, v)| v.trim().trim_matches('"').to_string()));
    let v = kv.or_else(|| {
        let l = out.lines().find(|l| l.starts_with('"'))?;
        l[1..].split_once('"').map(|(name, _)| name.to_string())
    })?;
    (!v.is_empty() && v != "[ NULL ]").then_some(v)
}

/// A child's output, read on its own thread, kept to `MAX_CAPTURE` bytes (`services::capture`).
fn read_all(r: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || capture(r))
}

/// Stop a child the kit started, and anything it started (its process group): SIGTERM so it can close its log, then SIGKILL
/// after 3 s.
fn end(child: &mut Child) {
    if !matches!(child.try_wait(), Ok(None)) { return; }
    let pg = child.id() as i32;
    // SAFETY: killpg(2) on the group of a child we started in its own group (`process_group(0)`).
    unsafe { libc::killpg(pg, libc::SIGTERM); }
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) && matches!(child.try_wait(), Ok(None)) { std::thread::sleep(Duration::from_millis(50)); }
    // SAFETY: as above; whatever is left of the group
    unsafe { libc::killpg(pg, libc::SIGKILL); }
    let _ = child.kill();
    let _ = child.wait();
}

/// Read one line from the terminal without Rust's buffer (so nothing typed earlier is kept for the next question), giving up
/// when the sitting is interrupted. `None` when interrupted.
fn read_answer() -> Option<(usize, String)> {
    let mut buf = Vec::new();
    loop {
        if super::interrupted() { return None; }
        let mut p = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        // SAFETY: poll(2) on one pollfd we own
        let n = unsafe { libc::poll(&mut p, 1, 200) };
        if n <= 0 { continue; } // timeout, or EINTR from a signal: look at the flag again
        let mut b = [0u8; 256];
        // SAFETY: read(2) into a buffer we own, of its length
        let got = unsafe { libc::read(0, b.as_mut_ptr().cast(), b.len()) };
        if got < 0 { continue; }
        if got == 0 { return Some((buf.len(), String::from_utf8_lossy(&buf).into_owned())); }
        buf.extend_from_slice(&b[..got as usize]);
        if buf.contains(&b'\n') { return Some((buf.len(), String::from_utf8_lossy(&buf).into_owned())); }
    }
}

fn collect(mut child: Child, timeout: Duration) -> CmdOut {
    let (o, e) = (child.stdout.take().map(read_all), child.stderr.take().map(read_all));
    let t = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code(),
            Ok(None) if t.elapsed() >= timeout || super::interrupted() => { timed_out = !super::interrupted(); end(&mut child); break None; }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break None,
        }
    };
    CmdOut { status, stdout: o.and_then(|h| h.join().ok()).unwrap_or_default(), stderr: e.and_then(|h| h.join().ok()).unwrap_or_default(), timed_out }
}

impl Services for LiveServices {
    fn front_app(&mut self) -> Option<String> {
        let asn = Command::new("lsappinfo").arg("front").output().ok()?;
        let asn = String::from_utf8_lossy(&asn.stdout).trim().to_string();
        if asn.is_empty() { return None; }
        let out = Command::new("lsappinfo").args(["info", "-only", "name", &asn]).output().ok()?;
        parse_lsappinfo_name(&String::from_utf8_lossy(&out.stdout))
    }
    fn app_running(&mut self, app: &str) -> bool {
        Command::new("pgrep").args(["-x", app]).stdout(Stdio::null()).status().is_ok_and(|s| s.success())
    }
    #[cfg(target_os = "macos")]
    fn on_this_space(&mut self, app: &str, title_has: &str) -> Option<bool> { deskhand_platform_macos::window_on_this_space(app, title_has) }
    #[cfg(not(target_os = "macos"))]
    fn on_this_space(&mut self, _app: &str, _title_has: &str) -> Option<bool> { None }
    fn interactive(&self) -> bool { std::io::stdin().is_terminal() }
    fn ask(&mut self, question: &str) -> bool {
        print!("{question}");
        let _ = std::io::stdout().flush();
        if super::interrupted() { println!("(interrupted: no)"); return false; }
        // drop anything typed before the question was shown: only an answer to this question counts
        // SAFETY: tcflush(3) on stdin; harmless when it is not a terminal
        unsafe { libc::tcflush(0, libc::TCIFLUSH); }
        match read_answer() {
            Some((n, line)) => super::is_yes(n, &line),
            None => { println!("\n(interrupted: no)"); false }
        }
    }
    fn tell(&mut self, msg: &str) { println!("{msg}"); }
    fn sleep(&mut self, d: Duration) { std::thread::sleep(d); }
    fn session(&mut self, name: &str) -> Result<Box<dyn Desk>, String> {
        let s = self.main.as_ref().ok_or("the private daemon is not running")?.socket.clone();
        Self::connect(&s, name)
    }
    fn foreground_session(&mut self, name: &str) -> Result<Box<dyn Desk>, String> {
        if self.fg.is_none() {
            let d = self.start_daemon("foreground")?;
            self.fg = Some(d);
        }
        let s = self.fg.as_ref().map(|d| d.socket.clone()).ok_or("no foreground daemon")?;
        Self::connect(&s, name)
    }
    fn foreground_running(&self) -> bool { self.fg.is_some() }
    fn real_daemon(&self) -> Option<PathBuf> {
        let p = deskhand_rpc::default_socket_path();
        p.exists().then_some(p)
    }
    fn resume(&mut self) -> Result<(), String> {
        let s = self.socket();
        let mut c = Client::connect_bare(&s).map_err(|c| deskhand_rpc::unreachable_message(c, &s))?;
        deskhand_core::Api::resume(&mut c).map_err(|c| c.to_string())
    }
    fn run(&mut self, argv: &[String], timeout: Duration) -> CmdOut {
        match self.command(argv).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
            Ok(c) => collect(c, timeout),
            Err(e) => CmdOut { stderr: format!("cannot run {}: {e}", argv[0]), ..CmdOut::default() },
        }
    }
    fn spawn(&mut self, argv: &[String]) -> Result<usize, String> {
        let c = self.command(argv).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("cannot run {}: {e}", argv[0]))?;
        self.procs.push(Some(c));
        Ok(self.procs.len() - 1)
    }
    fn wait(&mut self, h: usize, timeout: Duration) -> CmdOut {
        match self.procs.get_mut(h).and_then(Option::take) {
            Some(c) => collect(c, timeout),
            None => CmdOut { stderr: "no such process".into(), ..CmdOut::default() },
        }
    }
    fn socket(&self) -> PathBuf { self.main.as_ref().map(|d| d.socket.clone()).unwrap_or_default() }
    fn repo(&self) -> Option<PathBuf> { self.repo.clone() }
    fn start_desktop(&mut self) -> Result<Scratch, String> {
        // a unix socket path must fit in about 100 bytes: a long TMPDIR would not do
        let tmp = std::env::temp_dir();
        let base = if tmp.as_os_str().len() > 40 { PathBuf::from("/tmp") } else { tmp };
        let token = random_token();
        let dir = base.join(format!("dh-selftest-{token}"));
        make_private_dir(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        // from here the directory is ours: its removal is queued before anything can fail
        self.cleanup.push(CleanupStep::RemoveDir { path: dir.clone() });
        let s = Scratch::populate(&dir, &token).map_err(|e| format!("cannot fill {}: {e}", dir.display()))?;
        self.scratch = Some(s.clone());
        let d = self.start_daemon("main")?;
        self.main = Some(d);
        Ok(s)
    }
    fn on_cleanup(&mut self, step: CleanupStep) { self.cleanup.push(step); }
    fn cleanup(&mut self) -> Vec<CleanupLine> {
        for mut p in self.procs.iter_mut().filter_map(Option::take) { end(&mut p); }
        let mut c = std::mem::take(&mut self.cleanup);
        c.run(|s| match s {
            CleanupStep::CloseWindow { app, title_has } => self.close_window(app, title_has),
            CleanupStep::QuitApp { app } => self.quit(app),
            CleanupStep::StopDaemon { label, .. } => self.stop(label),
            CleanupStep::RemoveDir { path } => remove_scratch_dir(path),
        })
    }
}

/// A sitting that ends any other way than through `finish` (a panic past the catch, an early return in `main`) still cleans
/// up: whatever is left in the queue runs here, and is printed.
impl Drop for LiveServices {
    fn drop(&mut self) {
        let pending = !self.cleanup.is_empty() || self.procs.iter().any(Option::is_some) || self.main.is_some() || self.fg.is_some();
        if !pending { return; }
        let lines = Services::cleanup(self);
        for mut d in [self.main.take(), self.fg.take()].into_iter().flatten() { end(&mut d.child); }
        eprintln!("selftest: cleaning up on the way out:");
        for l in lines { eprintln!("  {} {}: {}", if l.ok { "done" } else { "FAILED" }, l.step, l.detail); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_front_app_is_read_from_lsappinfo_output() {
        assert_eq!(parse_lsappinfo_name("\"LSDisplayName\"=\"Terminal\"\n").as_deref(), Some("Terminal"));
        assert_eq!(parse_lsappinfo_name("\"LSDisplayName\"=\"T3 Code\"").as_deref(), Some("T3 Code"));
        assert_eq!(parse_lsappinfo_name(""), None);
        assert_eq!(parse_lsappinfo_name("\"LSDisplayName\"=[ NULL ]"), None);
        let long = "\"T3 Code (Nightly)\" ASN:0x0-0x2c02c: (in front) \n    bundleID=[ NULL ] \n    bundle path=[ NULL ] \n";
        assert_eq!(parse_lsappinfo_name(long).as_deref(), Some("T3 Code (Nightly)"));
    }
}
