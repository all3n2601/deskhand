//! Everything a check needs besides its own session: the person, the clock, other sessions, subprocesses, the front app,
//! and the scratch files. `live.rs` gives the real ones; the unit tests give scripted ones.
use super::desk::Desk;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The most a subprocess's stdout or stderr is kept to (each). A script that prints more cannot make the kit allocate more: the
/// rest is read and thrown away (so the script never blocks on a full pipe), and its size is noted at the end.
pub const MAX_CAPTURE: u64 = 1 << 20;

/// Read a subprocess's output to its end, keeping at most `MAX_CAPTURE` bytes.
pub fn capture(mut r: impl std::io::Read) -> String {
    let mut kept = Vec::new();
    let _ = std::io::Read::read_to_end(&mut std::io::Read::take(&mut r, MAX_CAPTURE), &mut kept);
    let rest = std::io::copy(&mut r, &mut std::io::sink()).unwrap_or(0);
    let mut s = String::from_utf8_lossy(&kept).into_owned();
    if rest > 0 { s.push_str(&format!("\n…(cut: {rest} more bytes not kept)")); }
    s
}

/// Line helpers over text already captured (and so already bounded by `capture`).
fn last_line(text: &str) -> &str { text.lines().last().unwrap_or_default() }
fn json_line(text: &str) -> Option<serde_json::Value> { text.lines().find_map(|l| serde_json::from_str(l).ok()) }

/// What a subprocess did. `status` is `None` when it could not be started or was killed at its timeout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CmdOut {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl CmdOut {
    pub fn ok(&self) -> bool { self.status == Some(0) }
    /// The last `n` characters of stdout then stderr, for evidence.
    /// The last line of stdout (the one a script that skips itself prints its reason on).
    pub fn last_line(&self) -> &str { last_line(&self.stdout) }
    /// The first line of stdout that is JSON.
    pub fn json_line(&self) -> Option<serde_json::Value> { json_line(&self.stdout) }
    pub fn tail(&self, n: usize) -> String {
        let all = format!("{}{}{}", self.stdout, if self.stderr.is_empty() { "" } else { "\n--- stderr ---\n" }, self.stderr);
        let cut = all.chars().count().saturating_sub(n);
        all.chars().skip(cut).collect()
    }
}

pub trait Services {
    /// The app in front now, by name (`None` when it cannot be read).
    fn front_app(&mut self) -> Option<String>;
    /// Whether an app of this name runs now.
    fn app_running(&mut self, app: &str) -> bool;
    /// Whether a window of `app` whose title holds `title_has` is on the Space in front (`None`: cannot tell). Behind a
    /// full-screen app, TextEdit's windows sit on another Space, where accessibility lists only the window it brought forward last.
    fn on_this_space(&mut self, app: &str, title_has: &str) -> Option<bool>;
    /// Whether a person can answer (stdin is a terminal).
    fn interactive(&self) -> bool;
    /// A yes/no question; anything but `y`/`yes` is no.
    fn ask(&mut self, question: &str) -> bool;
    fn tell(&mut self, msg: &str);
    fn sleep(&mut self, d: Duration);
    /// A new session on the private daemon (dropped when the box is: its leases and undo history go with it).
    fn session(&mut self, name: &str) -> Result<Box<dyn Desk>, String>;
    /// A session on the second private daemon, the one started with `--foreground allow` (started the first time it is asked for).
    fn foreground_session(&mut self, name: &str) -> Result<Box<dyn Desk>, String>;
    /// Your own daemon's socket, when one is there (the default socket exists). The kit never connects to it unless asked.
    fn real_daemon(&self) -> Option<PathBuf>;
    /// Whether the `--foreground allow` daemon has been started this sitting.
    fn foreground_running(&self) -> bool;
    /// The person's `resume` after a stop, over a connection with no session.
    fn resume(&mut self) -> Result<(), String>;
    /// Run a command to the end. `argv[0] == "deskhand"` is this very binary; the daemon's socket is added by the caller.
    fn run(&mut self, argv: &[String], timeout: Duration) -> CmdOut;
    /// Start a command and come back at once; `wait` collects it.
    fn spawn(&mut self, argv: &[String]) -> Result<usize, String>;
    fn wait(&mut self, handle: usize, timeout: Duration) -> CmdOut;
    /// The private daemon's socket.
    fn socket(&self) -> PathBuf;
    /// The repository root (for `extension/test`), when known.
    fn repo(&self) -> Option<PathBuf>;
    /// Create the scratch files and start the private daemon. Registers its own cleanup.
    fn start_desktop(&mut self) -> Result<Scratch, String>;
    /// Add a step to the cleanup list (run last-in first-out by `cleanup`).
    fn on_cleanup(&mut self, step: CleanupStep);
    /// Run every cleanup step once, and say what each did.
    fn cleanup(&mut self) -> Vec<CleanupLine>;
}

/// The throwaway files of one sitting, all under one temp directory the kit made and removes, all named with one token.
#[derive(Debug, Clone)]
pub struct Scratch {
    pub dir: PathBuf,
    pub token: String,
    pub doc: PathBuf,
    pub folder: PathBuf,
    pub pick: PathBuf,
    pub traces: PathBuf,
    /// The daemon's `--secrets-file`: one throwaway secret, `selftest_pw`, made for this sitting (mode 0600).
    pub secrets: PathBuf,
}

/// The name the throwaway secret is bound under.
pub const SECRET_NAME: &str = "selftest_pw";

/// Random bytes from the system, or (only where it has no `/dev/urandom`) a mix of the clock and the pid.
fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    let got = std::fs::File::open("/dev/urandom").and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b)).is_ok();
    if !got {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0) ^ u128::from(std::process::id());
        for (i, x) in b.iter_mut().enumerate() { *x = n.to_le_bytes()[i % 16]; }
    }
    b
}

fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }

/// A throwaway secret for one sitting.
fn throwaway_secret() -> String { format!("st-{}", hex(&random_bytes::<12>())) }

/// The token that names one sitting's scratch files and windows: random, so no other run (or a guess) can share it.
pub fn random_token() -> String { hex(&random_bytes::<5>()) }

/// Create a directory that must not exist yet, readable by its owner only.
pub fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(dir);
    #[cfg(not(unix))]
    std::fs::DirBuilder::new().create(dir)
}

/// What the scratch document says when it opens: a line for OCR to find, and the token that names its window.
pub fn doc_seed(token: &str) -> String {
    format!("deskhand selftest scratch {token}\nQUICK BROWN FOX OCR MARKER\n")
}

impl Scratch {
    /// The names, without touching the disk.
    pub fn plan(dir: &Path, token: &str) -> Scratch {
        let folder = dir.join(format!("deskhand-selftest-{token}-folder"));
        Scratch {
            dir: dir.to_path_buf(),
            token: token.to_string(),
            doc: dir.join(format!("deskhand-selftest-{token}.txt")),
            pick: folder.join(format!("pick-me-{token}.txt")),
            folder,
            traces: dir.join("traces"),
            secrets: dir.join("secrets.json"),
        }
    }

    /// Make the directory (which must not exist yet; owner only) and the files in it. (The live kit makes the directory first and
    /// queues its removal before it fills it.)
    #[cfg(test)]
    pub fn create(dir: &Path, token: &str) -> std::io::Result<Scratch> {
        make_private_dir(dir)?;
        Scratch::populate(dir, token)
    }

    /// The files, in a directory `make_private_dir` made.
    pub fn populate(dir: &Path, token: &str) -> std::io::Result<Scratch> {
        let s = Scratch::plan(dir, token);
        std::fs::create_dir(&s.folder)?;
        std::fs::create_dir(&s.traces)?;
        std::fs::write(&s.doc, doc_seed(token))?;
        std::fs::write(&s.pick, format!("picked by the deskhand selftest {token}\n"))?;
        std::fs::write(s.folder.join("leave-me.txt"), "the selftest never opens this one\n")?;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        std::io::Write::write_all(&mut o.open(&s.secrets)?, serde_json::json!({ SECRET_NAME: throwaway_secret() }).to_string().as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // the traces hold what was typed: owner only, like the daemon's own --record directory
            std::fs::set_permissions(&s.traces, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(s)
    }

    /// The throwaway secret's value (for the check to compare with what the field got; never written to evidence).
    pub fn secret(&self) -> Option<String> {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&self.secrets).ok()?).ok()?;
        v[SECRET_NAME].as_str().map(String::from)
    }
    /// The document's window title as TextEdit shows it.
    pub fn doc_title(&self) -> String { self.doc.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }
    pub fn folder_title(&self) -> String { self.folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }
}

/// The private daemon's command line (after `deskhand`). `main` is the one every native check uses; `foreground` the one the pointer
/// steps use, started only once the person said yes. Both see only the scratch apps, and keep their socket and audit log in the
/// scratch directory.
pub fn daemon_argv(s: &Scratch, label: &str) -> Vec<String> {
    let sock = s.dir.join(format!("{}.sock", &label[..1]));
    let audit = s.dir.join(format!("audit-{label}.jsonl"));
    let p = |x: &Path| x.to_string_lossy().into_owned();
    let mut v: Vec<String> = vec![
        "daemon".into(), "--socket".into(), p(&sock), "--audit".into(), p(&audit),
        // the scratch apps only: TextEdit, the Finder window on the scratch folder, and osascript, which shows the kit's own
        // scratch secure field (r4.5); nothing else may be read or touched through this daemon
        "--allow".into(), "TextEdit,Finder,osascript".into(),
    ];
    if label == "foreground" {
        v.extend(["--foreground".into(), "allow".into()]);
        return v;
    }
    v.extend([
        "--record".into(), p(&s.traces),
        // a private bridge, only so the Open panel may take a file from the scratch folder (--upload-dirs needs it). No browser attaches
        // (its secret is in the scratch directory); the site list names this machine only, which needs --allow-private-network to be valid
        "--browser-bridge".into(), "--bridge".into(), p(&s.dir.join("b.sock")), "--allow-sites".into(), "127.0.0.1".into(), "--allow-private-network".into(),
        "--upload-dirs".into(), p(&s.folder),
        // a throwaway secret for this sitting, bound to the kit's own secure field only
        "--secrets-file".into(), p(&s.secrets), "--secret-bind".into(), format!("{SECRET_NAME}=osascript"),
    ]);
    v
}

/// One thing to put back at the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupStep {
    /// Close a window the kit opened, found by a title that holds the scratch token (never any other window).
    CloseWindow { app: String, title_has: String },
    /// Quit an app the kit itself launched (it was not running when the sitting started). Never forced.
    QuitApp { app: String },
    /// Stop a daemon the kit started.
    StopDaemon { label: String, pid: u32 },
    /// Remove the scratch directory.
    RemoveDir { path: PathBuf },
}

impl CleanupStep {
    pub fn describe(&self) -> String {
        match self {
            CleanupStep::CloseWindow { app, title_has } => format!("close the {app} window titled with {title_has:?}"),
            CleanupStep::QuitApp { app } => format!("quit {app} (the selftest launched it)"),
            CleanupStep::StopDaemon { label, pid } => format!("stop the {label} daemon (pid {pid})"),
            CleanupStep::RemoveDir { path } => format!("remove {}", path.display()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupLine {
    pub step: String,
    pub ok: bool,
    pub detail: String,
}

/// The cleanup list: last in, first out, each step once, and a failure never stops the steps after it.
#[derive(Debug, Default)]
pub struct Cleanup {
    steps: Vec<CleanupStep>,
}

impl Cleanup {
    pub fn is_empty(&self) -> bool { self.steps.is_empty() }
    pub fn push(&mut self, s: CleanupStep) {
        if !self.steps.contains(&s) {
            self.steps.push(s);
        }
    }
    pub fn run(&mut self, mut exec: impl FnMut(&CleanupStep) -> Result<String, String>) -> Vec<CleanupLine> {
        let mut out = vec![];
        while let Some(s) = self.steps.pop() {
            let r = exec(&s);
            out.push(CleanupLine { step: s.describe(), ok: r.is_ok(), detail: r.unwrap_or_else(|e| e) });
        }
        out
    }
}

/// Remove the scratch directory, refusing anything that is not one the kit made (a name it gives, under a temp root).
pub fn remove_scratch_dir(path: &Path) -> Result<String, String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !name.starts_with("dh-selftest-") {
        return Err(format!("refused to remove {}: not a directory the selftest made", path.display()));
    }
    if !path.exists() {
        return Ok(format!("{} was already gone", path.display()));
    }
    std::fs::remove_dir_all(path).map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
    Ok(format!("removed {}", path.display()))
}
