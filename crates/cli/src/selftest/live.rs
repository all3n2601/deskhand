//! The real services: the person at the terminal, `lsappinfo` for the front app, the private daemons the kit starts, and
//! subprocesses. Nothing here is run by the unit tests except the pure helpers at the bottom.
use super::desk::{self, Desk, McpDesk};
use super::services::{remove_scratch_dir, Cleanup, CleanupLine, CleanupStep, CmdOut, Scratch, Services};
use super::{Opts, APP};
use deskhand_rpc::Client;
use serde_json::json;
use std::io::{BufRead, IsTerminal, Read, Write};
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
        if let Some(r) = &self.repo { c.current_dir(r); }
        // the extension/test scripts take the binary from here (and the browser host from beside it)
        c.env("DESKHAND_BIN", &self.exe);
        c
    }

    fn start_daemon(&mut self, label: &'static str, extra: &[String]) -> Result<Daemon, String> {
        let s = self.scratch.as_ref().ok_or("no scratch directory")?;
        let socket = s.dir.join(format!("{}.sock", &label[..1]));
        let audit = s.dir.join(format!("audit-{label}.jsonl"));
        let log = s.dir.join(format!("daemon-{label}.log"));
        let mut argv: Vec<String> = vec![
            "deskhand".into(), "daemon".into(), "--socket".into(), socket.to_string_lossy().into(), "--audit".into(), audit.to_string_lossy().into(),
            // the scratch apps only: TextEdit, the Finder window on the scratch folder, and osascript, which shows the kit's own
            // scratch secure field (r4.5); nothing else may be read or touched through this daemon
            "--allow".into(), format!("{APP},Finder,osascript"),
        ];
        argv.extend(extra.iter().cloned());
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
        let _ = d.child.kill();
        Err(format!("the {label} daemon did not open its socket in 10 s"))
    }

    fn connect(socket: &Path, name: &str) -> Result<Box<dyn Desk>, String> {
        Client::connect_named(socket, name).map(|c| Box::new(McpDesk(c)) as Box<dyn Desk>).map_err(|c| deskhand_rpc::unreachable_message(c, socket))
    }

    fn stop(&mut self, label: &str) -> Result<String, String> {
        let d = if self.main.as_ref().is_some_and(|d| d.label == label) { self.main.take() } else if self.fg.as_ref().is_some_and(|d| d.label == label) { self.fg.take() } else { None };
        let Some(mut d) = d else { return Ok(format!("the {label} daemon was not running")) };
        // SIGTERM first so it can close its log, then make sure
        // SAFETY: kill(2) on a child we started.
        unsafe { libc::kill(d.child.id() as i32, libc::SIGTERM); }
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(3) && matches!(d.child.try_wait(), Ok(None)) { std::thread::sleep(Duration::from_millis(50)); }
        let _ = d.child.kill();
        let _ = d.child.wait();
        // keep its log and audit log with the evidence, the scratch directory goes next
        let logs = self.results.join("logs");
        let _ = std::fs::create_dir_all(&logs);
        for f in [&d.log, &d.audit] {
            if let Some(n) = f.file_name() { let _ = std::fs::copy(f, logs.join(n)); }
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

fn read_all(mut r: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || { let mut s = String::new(); let _ = r.read_to_string(&mut s); s })
}

fn collect(mut child: Child, timeout: Duration) -> CmdOut {
    let (o, e) = (child.stdout.take().map(read_all), child.stderr.take().map(read_all));
    let t = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code(),
            Ok(None) if t.elapsed() >= timeout => { let _ = child.kill(); let _ = child.wait(); timed_out = true; break None; }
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
    fn interactive(&self) -> bool { std::io::stdin().is_terminal() }
    fn ask(&mut self, question: &str) -> bool {
        print!("{question}");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).unwrap_or(0) == 0 { return false; }
        matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    }
    fn tell(&mut self, msg: &str) { println!("{msg}"); }
    fn sleep(&mut self, d: Duration) { std::thread::sleep(d); }
    fn session(&mut self, name: &str) -> Result<Box<dyn Desk>, String> {
        let s = self.main.as_ref().ok_or("the private daemon is not running")?.socket.clone();
        Self::connect(&s, name)
    }
    fn foreground_session(&mut self, name: &str) -> Result<Box<dyn Desk>, String> {
        if self.fg.is_none() {
            let d = self.start_daemon("foreground", &["--foreground".into(), "allow".into()])?;
            self.fg = Some(d);
        }
        let s = self.fg.as_ref().map(|d| d.socket.clone()).ok_or("no foreground daemon")?;
        Self::connect(&s, name)
    }
    fn foreground_running(&self) -> bool { self.fg.is_some() }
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
        let token = format!("{:08x}", (std::process::id() as u64 ^ super::now_ms()) & 0xffff_ffff);
        let dir = base.join(format!("dh-selftest-{token}"));
        let s = Scratch::create(&dir, &token).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        self.cleanup.push(CleanupStep::RemoveDir { path: dir.clone() });
        self.scratch = Some(s.clone());
        let extra = vec![
            "--record".into(), s.traces.to_string_lossy().into(),
            // a private bridge, only so the Open panel may take a file from the scratch folder (--upload-dirs needs it); no browser attaches
            "--browser-bridge".into(), "--bridge".into(), dir.join("b.sock").to_string_lossy().into(), "--allow-sites".into(), "127.0.0.1".into(),
            "--upload-dirs".into(), s.folder.to_string_lossy().into(),
            // a throwaway secret for this sitting, bound to the kit's own secure field only
            "--secrets-file".into(), s.secrets.to_string_lossy().into(), "--secret-bind".into(), format!("{}=osascript", super::services::SECRET_NAME),
        ];
        let d = self.start_daemon("main", &extra)?;
        self.main = Some(d);
        Ok(s)
    }
    fn on_cleanup(&mut self, step: CleanupStep) { self.cleanup.push(step); }
    fn cleanup(&mut self) -> Vec<CleanupLine> {
        for p in self.procs.iter_mut().filter_map(Option::take) {
            let mut p = p;
            let _ = p.kill();
            let _ = p.wait();
        }
        let mut c = std::mem::take(&mut self.cleanup);
        c.run(|s| match s {
            CleanupStep::CloseWindow { app, title_has } => self.close_window(app, title_has),
            CleanupStep::QuitApp { app } => self.quit(app),
            CleanupStep::StopDaemon { label, .. } => self.stop(label),
            CleanupStep::RemoveDir { path } => remove_scratch_dir(path),
        })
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
