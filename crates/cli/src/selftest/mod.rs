//! `deskhand selftest`: the live check kit. A guided, resumable sitting that runs the checks no CI machine can (pointer
//! actions, a person typing, Escape twice, the file panel, real screenshots ...) on a macOS desktop, safely:
//!
//! - only a scratch TextEdit document and a scratch Finder folder, in a temp directory the kit makes and removes, through a
//!   private daemon (own socket, own audit log, `--allow TextEdit,Finder`) the kit starts and stops;
//! - browser checks in a throwaway headless Chrome for Testing, through the named scripts under `extension/test`;
//! - refuses to start when the front app is not the terminal it expects (unless told to proceed) or TextEdit already runs
//!   (the person's own documents);
//! - reads the front app before and after every check and stops the sitting at the first change nobody asked for;
//! - asks before every step that brings an app forward, says it will move the pointer, and lets it be skipped;
//! - writes one evidence file per check and a summary that maps each check to its roadmap row, and prints the cleanup it did.
//!
//! Each check is a small module under `checks/`. See `docs/live-checks.md`.
// the sitting itself runs on macOS only; elsewhere only `--list`, the refusal and the unit tests use this module
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod checks;
pub mod desk;
#[cfg(target_os = "macos")]
pub mod live;
pub mod model;
pub mod services;
#[cfg(test)]
mod tests;

use desk::{Desk, Line, Reply};
use model::{skip_reason, Check, CheckResult, Gate, Status, Verdict};
use serde_json::{json, Value};
use services::{CleanupLine, Scratch, Services};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The scratch app every native check works in.
pub const APP: &str = "TextEdit";
/// Why a check that needs two TextEdit windows, or its Open panel, is skipped when TextEdit's windows are on another Space.
pub const OFF_SPACE: &str = "TextEdit's windows are on another Space than the app in front (a full-screen terminal puts them there): \
    accessibility then lists at most the window TextEdit brought forward last, so a second window or the Open panel cannot be seen. \
    Run the kit with the terminal in a regular window on the desktop (docs/live-checks.md)";
/// Apps a terminal sitting usually has in front. `--expect-front` replaces the list.
pub const TERMINALS: [&str; 16] = [
    "Terminal", "iTerm2", "iTerm", "WezTerm", "Ghostty", "Alacritty", "kitty", "Warp", "Hyper", "Tabby", "Rio",
    "Code", "Visual Studio Code", "Cursor", "Zed", "T3 Code",
];
/// A marker in the results directory: the kit writes only into a directory that is empty or already has it.
pub const MARKER: &str = ".deskhand-selftest";

pub const USAGE: &str = "\
deskhand selftest [--results <dir>] [--only id,R1.3,..] [--skip id,..] [--rerun] [--list]
                  [--expect-front <App>]... [--proceed] [--no-foreground] [--no-browser] [--no-desktop] [--repo <dir>]
                  [--include-real-daemon]

  The live check kit (macOS). Runs the checks CI cannot, on a scratch TextEdit document and a scratch Finder folder
  the kit creates and removes, through a private daemon it starts and stops, and the browser checks in a throwaway
  headless Chrome for Testing. Resumable: a check that passed (with this same build) is not run again unless --rerun.
  Ctrl-C stops between checks (at a question it means no) and cleans up. See docs/live-checks.md.

  --results <dir>      evidence and summary.md go here (default ./deskhand-selftest-results)
  --only a,b / --skip  check ids or roadmap rows (R1.3)
  --rerun              run checks that passed on an earlier sitting too
  --list               print the checks and their roadmap rows, run nothing
  --expect-front App   the app you expect in front (your terminal); repeatable. Default: common terminals and editors
  --proceed            start even if the front app is not the expected one (TextEdit already running is never allowed)
  --no-foreground      skip every check that brings an app forward (R1.3 pointer actions)
  --no-browser         skip the Chrome for Testing checks
  --no-desktop         skip the native checks (browser checks only)
  --include-real-daemon  also read your own daemon (default socket) in the `top` check, read-only; off by default
  --repo <dir>         the repository whose extension/test scripts run (default: the checkout this binary was built from;
                       never guessed from the current directory)";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opts {
    pub results: PathBuf,
    pub only: Vec<String>,
    pub skip: Vec<String>,
    pub rerun: bool,
    pub list: bool,
    pub expect_front: Vec<String>,
    pub proceed: bool,
    pub no_foreground: bool,
    pub no_browser: bool,
    pub no_desktop: bool,
    pub repo: Option<PathBuf>,
    /// `--include-real-daemon`: also read your own daemon (default socket) in the `top` check. Off by default.
    pub include_real_daemon: bool,
    /// This binary's identity (`build_id`), stamped into every result. Not a flag.
    pub build: String,
}

/// This binary's identity: the version, and the executable's size and modification time. A rebuild changes it, so a pass
/// from an older build is not taken as a pass on resume.
pub fn build_id() -> String {
    let meta = std::env::current_exe().and_then(std::fs::metadata);
    let stamp = meta.map(|m| {
        let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        format!("{}-{t}", m.len())
    }).unwrap_or_else(|_| "unknown".into());
    format!("{}+{stamp}", env!("CARGO_PKG_VERSION"))
}

fn csv(v: &str) -> Vec<String> { v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect() }

/// `selftest` has flags no other command has, so it parses its own (after the word `selftest`).
pub fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts { results: PathBuf::from("deskhand-selftest-results"), ..Opts::default() };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = |flag: &str| it.next().cloned().ok_or(format!("{flag} needs a value"));
        match a.as_str() {
            "--results" => o.results = PathBuf::from(val("--results")?),
            "--only" => o.only.extend(csv(&val("--only")?)),
            "--skip" => o.skip.extend(csv(&val("--skip")?)),
            "--expect-front" => o.expect_front.push(val("--expect-front")?),
            "--repo" => o.repo = Some(PathBuf::from(val("--repo")?)),
            "--rerun" => o.rerun = true,
            "--list" => o.list = true,
            "--proceed" => o.proceed = true,
            "--no-foreground" => o.no_foreground = true,
            "--no-browser" => o.no_browser = true,
            "--no-desktop" => o.no_desktop = true,
            "--include-real-daemon" => o.include_real_daemon = true,
            "-h" | "--help" => return Err(USAGE.to_string()),
            other => return Err(format!("unknown selftest argument {other:?}\n\n{USAGE}")),
        }
    }
    let reg = checks::registry();
    for x in o.only.iter().chain(&o.skip) {
        let known = reg.iter().any(|c| c.id == x || c.rows.iter().any(|r| r.eq_ignore_ascii_case(x)));
        if !known {
            return Err(format!("no check is called {x:?}, and no check covers a roadmap row by that name (see `deskhand selftest --list`)"));
        }
    }
    Ok(o)
}

/// `front` is the app `expected` names: the same name in any case, or that name and a parenthesised edition (`T3 Code (Nightly)`).
pub fn front_is(front: &str, expected: &str) -> bool {
    front.eq_ignore_ascii_case(expected)
        || front.len() > expected.len() && front.is_char_boundary(expected.len()) && front[..expected.len()].eq_ignore_ascii_case(expected) && front[expected.len()..].starts_with(" (")
}

/// Why the sitting does not start, before anything is created or started.
pub fn preflight(o: &Opts, macos: bool, front: Option<&str>, textedit_running: bool, desktop_wanted: bool) -> Result<(), String> {
    if !macos {
        return Err("the live check kit runs on macOS only (the checks it runs are macOS ones)".into());
    }
    let expected: Vec<&str> = if o.expect_front.is_empty() { TERMINALS.to_vec() } else { o.expect_front.iter().map(String::as_str).collect() };
    match front {
        Some(f) if expected.iter().any(|e| front_is(f, e)) => {}
        Some(f) if o.proceed => eprintln!("note: {f} is in front, which is not the expected {}; going on (--proceed)", expected.join(" / ")),
        None if o.proceed => eprintln!("note: cannot read the front app; going on (--proceed)"),
        Some(f) => return Err(format!(
            "{f} is in front, not your terminal ({}). The kit compares the front app before and after every check, so it starts from a known one. \
             Bring your terminal forward, or pass --expect-front \"{f}\" if that is where you run it, or --proceed", expected.join(", "))),
        None => return Err("cannot read which app is in front; pass --proceed to start anyway".into()),
    }
    if desktop_wanted && textedit_running {
        return Err(format!("{APP} is running. The kit works only in a scratch {APP} document it opens itself, and will not share {APP} with your own documents: \
                            save your work and quit {APP}, then start again (or run the browser checks alone with --no-desktop)"));
    }
    Ok(())
}

/// Write a file the kit keeps (evidence, summary, logs): never through a symbolic link, owner-only when it is new.
pub fn write_kept(p: &Path, data: &[u8], append: bool) -> std::io::Result<()> {
    if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(std::io::Error::other(format!("{} is a symbolic link: the kit does not write through one", p.display())));
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true);
    if append { o.append(true); } else { o.truncate(true); }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW: a link put there between the check above and this open is refused too
        o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    o.open(p)?.write_all(data)
}

/// A directory the kit keeps files in: made owner-only (0700) when it is new; never a symbolic link.
pub fn kept_dir(dir: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_symlink() => Err(format!("{} is a symbolic link: the kit writes its evidence only into a real directory (name the directory itself)", dir.display())),
        Ok(m) if !m.is_dir() => Err(format!("{} is not a directory", dir.display())),
        Ok(_) => Ok(()),
        Err(_) => {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            b.create(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))
        }
    }
}

/// Make sure the results directory is ours (empty or marked, and not a symbolic link), and read the results of earlier sittings.
pub fn prepare_results(dir: &Path) -> Result<Vec<CheckResult>, String> {
    let existed = std::fs::symlink_metadata(dir).is_ok();
    kept_dir(dir)?;
    if existed {
        let mut entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        if entries.next().is_some() && !dir.join(MARKER).exists() {
            return Err(format!("{} is not empty and is not a selftest results directory: name another with --results", dir.display()));
        }
    }
    write_kept(&dir.join(MARKER), b"deskhand selftest results\n", false).map_err(|e| format!("cannot write in {}: {e}", dir.display()))?;
    let mut out = vec![];
    for e in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "json") {
            if let Some(r) = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str(&t).ok()).and_then(|v| CheckResult::from_json(&v)) {
                out.push(r);
            }
        }
    }
    Ok(out)
}

/// The state a check runs in: its own session on the private daemon, the services, the scratch files, and what it did.
pub struct Ctx<'a> {
    pub svc: &'a mut dyn Services,
    pub desk: Option<Box<dyn Desk>>,
    pub scratch: Option<&'a Scratch>,
    pub calls: Vec<Value>,
    pub fg_steps: u32,
    /// Foreground steps the person said yes to in the checks before this one, this sitting.
    pub fg_total_before: u32,
    /// The front app when the check began (what a foreground step must hand back to).
    pub front: Option<String>,
    /// `--include-real-daemon`.
    pub include_real_daemon: bool,
}

const KEEP: usize = 1500;

fn cut(s: &str) -> String {
    if s.chars().count() <= KEEP { return s.to_string(); }
    let mut t: String = s.chars().take(KEEP).collect();
    t.push_str(" …(cut)");
    t
}

/// The record of one call, for the evidence file.
pub fn call_record(session: &str, name: &str, args: &Value, r: &Reply, ms: u128) -> Value {
    json!({"session": session, "tool": name, "args": args, "error": r.error, "images": r.images, "ms": ms as u64, "answer": cut(&r.text)})
}

impl<'a> Ctx<'a> {
    /// A tool call on this check's session, recorded.
    pub fn tool(&mut self, name: &str, args: Value) -> Reply {
        let t = Instant::now();
        let r = match self.desk.as_mut() {
            Some(d) => d.tool(name, args.clone()),
            None => Reply::err("no desktop session in this check"),
        };
        self.calls.push(call_record("main", name, &args, &r, t.elapsed().as_millis()));
        r
    }
    /// A tool call on another session, recorded under `label`.
    pub fn tool_on(&mut self, d: &mut dyn Desk, label: &str, name: &str, args: Value) -> Reply {
        let t = Instant::now();
        let r = d.tool(name, args.clone());
        self.calls.push(call_record(label, name, &args, &r, t.elapsed().as_millis()));
        r
    }
    pub fn scratch(&self) -> Result<&'a Scratch, Verdict> {
        self.scratch.ok_or_else(|| Verdict::skip("no scratch document (setup did not run)"))
    }
    /// A read of the scratch app.
    pub fn read(&mut self) -> String { self.tool("read_tree", json!({"app": APP})).text }
    /// The text area of the scratch document, from a fresh read (after `ensure_doc`, so a check that came after one that opened
    /// another window still finds it).
    pub fn doc_area(&mut self) -> Option<Line> {
        let token = self.scratch.map(|s| s.token.clone())?;
        self.ensure_doc();
        let t = self.read();
        desk::in_window(&desk::lines(&t), &token, "TextArea").cloned()
    }
    /// Make sure `list_windows` lists the scratch document's window; if it does not, open the document again (in the background,
    /// as setup did: TextEdit brings its window forward, it opens no second copy) and wait for it. Needed when TextEdit's windows
    /// are on another Space than the front app's (behind a full-screen terminal): accessibility then lists at most the window
    /// TextEdit brought forward last, so a window another check opened, or closing it, hides the document from every read.
    /// Whether it is listed now.
    pub fn ensure_doc(&mut self) -> bool {
        let Some(s) = self.scratch else { return false };
        let title = s.doc_title();
        let listed = |ctx: &mut Self| desk::windows(&ctx.tool("list_windows", json!({"app": APP})).text).iter().any(|w| w.title.contains(&title));
        if listed(self) { return true; }
        self.tool("open_resource", json!({"resource": s.doc.to_string_lossy(), "app": APP}));
        for _ in 0..10 {
            if listed(self) { return true; }
            self.svc.sleep(Duration::from_millis(500));
        }
        false
    }
    /// Whether the scratch document's window is on another Space than the one in front (the window server says so; `false` when
    /// it cannot tell). Behind a full-screen app, accessibility lists at most one TextEdit window, and panels and second windows
    /// are not seen: the checks that need them say so and skip.
    pub fn off_space(&mut self) -> bool {
        let Some(s) = self.scratch else { return false };
        self.svc.on_this_space(APP, &s.doc_title()) == Some(false)
    }
    /// The scratch document's text, from a fresh read.
    pub fn doc_text(&mut self) -> Option<String> { self.doc_area().and_then(|l| l.value) }
    /// Ask the person before a step that brings an app forward. Says what will happen; anything but yes skips the step.
    pub fn ask_foreground(&mut self, what: &str) -> bool {
        let back = self.front.clone().unwrap_or_else(|| "the app in front now".into());
        let yes = self.svc.ask(&format!(
            "FOREGROUND STEP: {what}\n  This brings {APP} to the front for this one action and MOVES THE POINTER over its scratch window, then hands the \
             front back to {back}. Keep your hands off the mouse and keyboard until it is done. Run it? [y/N] "));
        if yes { self.fg_steps += 1; }
        yes
    }
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Whether Ctrl-C (or SIGTERM, SIGHUP) arrived during the sitting. Checks and prompts look at it; the sitting stops at the next
/// check and cleans up.
pub fn interrupted() -> bool { INTERRUPTED.load(Ordering::SeqCst) }

#[cfg(unix)]
extern "C" fn on_signal(_: libc::c_int) { INTERRUPTED.store(true, Ordering::SeqCst); }

/// Ctrl-C, SIGTERM and SIGHUP stop the sitting between checks and answer no to a question; however many arrive, the cleanup
/// still runs (Ctrl-\ or SIGKILL end the process outright: then see "If the kit itself was killed" in docs/live-checks.md).
/// The daemons and scripts the kit starts are in their own process group, so a Ctrl-C at the terminal does not reach them.
fn catch_interrupt() {
    INTERRUPTED.store(false, Ordering::SeqCst);
    #[cfg(unix)]
    // SAFETY: the handler only stores an atomic bool; no SA_RESTART, so a blocked read returns EINTR and the prompt sees it.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_signal as *const () as usize;
        sa.sa_flags = 0;
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
}

/// A line the person typed is yes only when it says `y` or `yes` (any case, spaces around); end of input, an empty line or
/// anything else is no.
pub fn is_yes(n_read: usize, line: &str) -> bool {
    n_read > 0 && matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0) }

/// What one sitting did, for the summary and `runs.jsonl`.
#[derive(Debug, Clone, Default)]
pub struct Sitting {
    pub started_unix_ms: u64,
    pub front_start: Option<String>,
    pub front_end: Option<String>,
    pub results: Vec<(CheckResult, bool)>, // (result, from an earlier sitting)
    pub cleanup: Vec<CleanupLine>,
    pub stopped: Option<String>,
    pub build: String,
    /// Your own daemon's socket, when one was there at the start.
    pub real_daemon: Option<PathBuf>,
}

fn not_run(c: &Check, why: &str, build: &str) -> CheckResult {
    CheckResult {
        id: c.id.into(), rows: c.rows.iter().map(|r| r.to_string()).collect(), title: c.title.into(), status: Status::Skip,
        reason: why.into(), started_unix_ms: now_ms(), duration_ms: 0, front_before: None, front_after: None, foreground_steps: 0,
        evidence: Default::default(), calls: vec![], build: build.into(),
    }
}

/// Open the scratch document in TextEdit and the scratch folder in Finder, in the background, and wait for their windows.
pub fn setup(svc: &mut dyn Services, s: &Scratch) -> Verdict {
    let mut d = match svc.session("selftest-setup") {
        Ok(d) => d,
        Err(e) => return Verdict::fail(format!("cannot open a session on the private daemon: {e}")),
    };
    // TextEdit was not running when the sitting began (preflight), so the kit launched it: quit it at the end
    svc.on_cleanup(services::CleanupStep::QuitApp { app: APP.into() });
    let opened = d.tool("open_resource", json!({"resource": s.doc.to_string_lossy(), "app": APP}));
    if opened.error {
        return Verdict::fail(format!("cannot open the scratch document: {}", opened.text)).with("open_resource", opened.text);
    }
    let title = s.doc_title();
    let mut windows = String::new();
    for _ in 0..30 {
        windows = d.tool("list_windows", json!({"app": APP})).text;
        if windows.contains(&title) { break; }
        svc.sleep(Duration::from_millis(500));
    }
    if !windows.contains(&title) {
        return Verdict::fail(format!("the scratch document's window ({title}) did not appear in 15 s")).with("list_windows", windows);
    }
    svc.on_cleanup(services::CleanupStep::CloseWindow { app: "Finder".into(), title_has: s.token.clone() });
    let f = d.tool("open_resource", json!({"resource": s.folder.to_string_lossy(), "app": "Finder"}));
    let folder = s.folder_title();
    let mut fw = String::new();
    for _ in 0..20 {
        fw = d.tool("list_windows", json!({"app": "Finder"})).text;
        if fw.contains(&folder) { break; }
        svc.sleep(Duration::from_millis(500));
    }
    Verdict::pass(format!("{title} open in {APP}{}", if fw.contains(&folder) { format!(", {folder} open in Finder") } else { String::new() }))
        .with("textedit_windows", windows)
        .with("finder_open", f.text)
        .with("finder_window", fw.contains(&folder))
}

/// Run one sitting: preflight, setup, every check in order (or its reason not to), cleanup. Writes the evidence files.
/// Once anything has been created or started, the cleanup runs whatever happens after (an error, a panic in a check, a signal).
pub fn run_sitting(o: &Opts, svc: &mut dyn Services, registry: &[Check], macos: bool, out: &mut dyn Write) -> Result<Sitting, String> {
    let earlier = prepare_results(&o.results)?;
    // only a pass by this same build counts as passed
    let passed_before: Vec<String> = earlier.iter().filter(|r| r.status == Status::Pass && r.build == o.build).map(|r| r.id.clone()).collect();
    let gate = Gate {
        only: o.only.clone(), skip: o.skip.clone(), rerun: o.rerun, passed_before, interactive: svc.interactive(),
        no_foreground: o.no_foreground, no_browser: o.no_browser, no_desktop: o.no_desktop,
        have_repo: svc.repo().is_some_and(|r| r.join("extension/test").is_dir()), tools: None,
    };
    let desktop_wanted = registry.iter().any(|c| c.needs.desktop && skip_reason(c, &gate).is_none());
    let front_start = svc.front_app();
    let textedit = desktop_wanted && svc.app_running(APP);
    preflight(o, macos, front_start.as_deref(), textedit, desktop_wanted)?;

    let mut sitting = Sitting { started_unix_ms: now_ms(), front_start: front_start.clone(), build: o.build.clone(), ..Sitting::default() };
    let _ = writeln!(out, "deskhand selftest ({}): results in {}; front app {}", o.build, o.results.display(), front_start.as_deref().unwrap_or("unknown"));
    if let Some(real) = svc.real_daemon() {
        let _ = writeln!(out, "note: your own daemon runs at {}. The kit never connects to it{}, but every deskhand daemon watches the \
            Escape key itself: if the user-stop check runs, yours stops too until `deskhand resume --daemon`.", real.display(),
            if o.include_real_daemon { " except to read `top` (--include-real-daemon)" } else { "" });
        sitting.real_daemon = Some(real);
    }
    catch_interrupt();
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sitting_body(o, svc, registry, gate, &earlier, desktop_wanted, &mut sitting, out)));
    let err = match ran {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(e),
        Err(p) => Some(format!("the kit itself panicked: {}", p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default())),
    };
    if let Some(e) = &err {
        sitting.stopped = Some(e.clone());
        let _ = writeln!(out, "STOPPING: {e}");
    }
    finish(o, svc, &mut sitting, out);
    match err {
        Some(e) => Err(format!("{e} (cleaned up; see above)")),
        None => Ok(sitting),
    }
}

/// The cleanup, the summary and the run log: every sitting that started ends here.
fn finish(o: &Opts, svc: &mut dyn Services, sitting: &mut Sitting, out: &mut dyn Write) {
    sitting.cleanup = svc.cleanup();
    sitting.front_end = svc.front_app();
    let _ = writeln!(out, "\ncleanup:");
    for l in &sitting.cleanup {
        let _ = writeln!(out, "  {} {}: {}", if l.ok { "done" } else { "FAILED" }, l.step, l.detail);
    }
    if sitting.cleanup.is_empty() { let _ = writeln!(out, "  nothing to clean up (nothing was created or started)"); }
    if let Some(h) = resume_hint(sitting) { let _ = writeln!(out, "\n{h}"); }
    if let Err(e) = write_kept(&o.results.join("summary.md"), summary(sitting).as_bytes(), false) { let _ = writeln!(out, "cannot write summary.md: {e}"); }
    if let Err(e) = write_kept(&o.results.join("runs.jsonl"), format!("{}\n", sitting_json(sitting)).as_bytes(), true) { let _ = writeln!(out, "cannot write runs.jsonl: {e}"); }
    let _ = writeln!(out, "\nfront app: {} at the start, {} at the end{}", sitting.front_start.as_deref().unwrap_or("?"), sitting.front_end.as_deref().unwrap_or("?"),
        if sitting.front_start == sitting.front_end { "" } else { " (CHANGED)" });
    let _ = writeln!(out, "summary: {}", o.results.join("summary.md").display());
}

/// When the user-stop check ran while your own daemon was up, that daemon saw the Escapes too.
pub fn resume_hint(s: &Sitting) -> Option<String> {
    let real = s.real_daemon.as_ref()?;
    let ran = s.results.iter().any(|(r, old)| r.id == checks::USER_STOP_ID && !old && r.status != Status::Skip);
    ran.then(|| format!("your own daemon ({}) watched the Escape key too and is stopped: run `deskhand resume --daemon` when you want it back", real.display()))
}

#[allow(clippy::too_many_arguments)]
fn sitting_body(o: &Opts, svc: &mut dyn Services, registry: &[Check], mut gate: Gate, earlier: &[CheckResult], desktop_wanted: bool, sitting: &mut Sitting, out: &mut dyn Write) -> Result<(), String> {
    let mut scratch: Option<Scratch> = None;
    let mut setup_failed: Option<String> = None;
    if desktop_wanted {
        match svc.start_desktop() {
            Ok(s) => {
                let _ = writeln!(out, "scratch: {} (token {})", s.dir.display(), s.token);
                if let Ok(mut d) = svc.session("selftest-tools") { gate.tools = d.tool_names(); }
                let before = svc.front_app();
                let t0 = Instant::now();
                let v = setup(svc, &s);
                let after = svc.front_app();
                let mut r = CheckResult {
                    id: "setup".into(), rows: vec![], title: "Open the scratch document and folder in the background".into(), status: v.status,
                    reason: v.reason.clone(), started_unix_ms: now_ms(), duration_ms: t0.elapsed().as_millis() as u64,
                    front_before: before.clone(), front_after: after.clone(), foreground_steps: 0, evidence: v.evidence, calls: vec![], build: o.build.clone(),
                };
                if before != after {
                    r.status = Status::Fail;
                    r.reason = format!("the front app changed from {} to {} while opening the scratch files", before.as_deref().unwrap_or("?"), after.as_deref().unwrap_or("?"));
                    sitting.stopped = Some(r.reason.clone());
                }
                if r.status != Status::Pass { setup_failed = Some(r.reason.clone()); }
                let _ = writeln!(out, "{} setup: {}", r.status.label(), r.reason);
                scratch = Some(s);
                write_result(&o.results, &r)?;
            }
            Err(e) => {
                setup_failed = Some(format!("cannot start: {e}"));
                let _ = writeln!(out, "FAIL setup: cannot start: {e}");
            }
        }
    }

    for c in registry {
        if let Some(why) = sitting.stopped.as_ref().map(|s| format!("not run: the sitting stopped ({s})")).or_else(|| interrupted().then(|| "not run: interrupted (Ctrl-C or a signal)".to_string())) {
            let r = not_run(c, &why, &o.build);
            sitting.results.push((r.clone(), false));
            write_result(&o.results, &r)?;
            continue;
        }
        if let Some(why) = skip_reason(c, &gate) {
            // what an earlier sitting found stays (its file too): a check left out this time is not evidence against it
            if let Some(prev) = earlier.iter().find(|r| r.id == c.id && (r.status != Status::Skip || why.starts_with("passed on an earlier"))) {
                let _ = writeln!(out, "{} {} (earlier sitting, build {}; this time: {why})", prev.status.label(), c.id, prev.build);
                sitting.results.push((prev.clone(), true));
            } else {
                let _ = writeln!(out, "SKIP {}: {why}", c.id);
                let r = not_run(c, &why, &o.build);
                sitting.results.push((r.clone(), false));
                write_result(&o.results, &r)?;
            }
            continue;
        }
        if c.needs.desktop {
            if let Some(f) = &setup_failed {
                let r = not_run(c, &format!("setup failed: {f}"), &o.build);
                sitting.results.push((r.clone(), false));
                write_result(&o.results, &r)?;
                continue;
            }
        }
        let _ = writeln!(out, "---- {} [{}]: {}", c.id, c.rows.join(", "), c.title);
        let fg_so_far = sitting.results.iter().filter(|(_, old)| !old).map(|(r, _)| r.foreground_steps).sum();
        let r = run_one(c, svc, scratch.as_ref(), fg_so_far, o);
        let _ = writeln!(out, "{} {}: {}", r.status.label(), c.id, r.reason);
        if r.front_before != r.front_after {
            sitting.stopped = Some(format!("{} changed the front app from {} to {}", c.id, r.front_before.as_deref().unwrap_or("?"), r.front_after.as_deref().unwrap_or("?")));
            let _ = writeln!(out, "STOPPING: {}", sitting.stopped.as_deref().unwrap_or_default());
        }
        sitting.results.push((r.clone(), false));
        write_result(&o.results, &r)?;
    }
    Ok(())
}

/// Run one check in a fresh session, with the front app read before and after.
pub fn run_one(c: &Check, svc: &mut dyn Services, scratch: Option<&Scratch>, fg_total_before: u32, o: &Opts) -> CheckResult {
    let front_before = svc.front_app();
    let desk = if c.needs.desktop { svc.session(&format!("selftest-{}", c.id)).ok() } else { None };
    let started = now_ms();
    let t0 = Instant::now();
    let (v, calls, fg) = {
        let mut ctx = Ctx { svc: &mut *svc, desk, scratch, calls: vec![], fg_steps: 0, fg_total_before, front: front_before.clone(), include_real_daemon: o.include_real_daemon };
        let v = if c.needs.desktop && ctx.desk.is_none() {
            Verdict::fail("cannot open a session on the private daemon")
        } else {
            // a check that panics fails, and the sitting goes on (and cleans up)
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (c.run)(&mut ctx))).unwrap_or_else(|p| {
                Verdict::fail(format!("the check panicked: {}", p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()))
            })
        };
        (v, std::mem::take(&mut ctx.calls), ctx.fg_steps)
    };
    let front_after = svc.front_app();
    let mut r = CheckResult {
        id: c.id.into(), rows: c.rows.iter().map(|r| r.to_string()).collect(), title: c.title.into(), status: v.status, reason: v.reason,
        started_unix_ms: started, duration_ms: t0.elapsed().as_millis() as u64, front_before, front_after, foreground_steps: fg,
        evidence: v.evidence, calls, build: o.build.clone(),
    };
    if r.front_before != r.front_after {
        r.status = Status::Fail;
        r.reason = format!("the front app changed from {} to {} (and was not handed back): {}", r.front_before.as_deref().unwrap_or("?"), r.front_after.as_deref().unwrap_or("?"), r.reason);
    }
    r
}

pub fn write_result(dir: &Path, r: &CheckResult) -> Result<(), String> {
    let p = dir.join(format!("{}.json", r.id));
    write_kept(&p, serde_json::to_string_pretty(&r.to_json()).unwrap_or_default().as_bytes(), false).map_err(|e| format!("cannot write {}: {e}", p.display()))
}

fn sitting_json(s: &Sitting) -> Value {
    let count = |st: Status| s.results.iter().filter(|(r, _)| r.status == st).count();
    json!({
        "started_unix_ms": s.started_unix_ms, "ended_unix_ms": now_ms(), "front_start": s.front_start, "front_end": s.front_end,
        "pass": count(Status::Pass), "fail": count(Status::Fail), "skip": count(Status::Skip), "stopped": s.stopped,
        "foreground_steps": s.results.iter().filter(|(_, old)| !old).map(|(r, _)| r.foreground_steps).sum::<u32>(),
        "main_focus_steals": s.results.iter().find(|(r, old)| r.id == checks::FOCUS_ID && !old).and_then(|(r, _)| r.evidence.get("main_focus_steals").cloned()),
        "build": s.build,
        "cleanup": s.cleanup.iter().map(|l| json!({"step": l.step, "ok": l.ok, "detail": l.detail})).collect::<Vec<_>>(),
    })
}

fn md(s: &str) -> String { s.replace('|', "\\|").replace('\n', " ") }

/// The summary to paste back: one table row per check, its roadmap rows first.
pub fn summary(s: &Sitting) -> String {
    let mut o = String::new();
    o.push_str("# deskhand live check summary\n\n");
    o.push_str(&format!("- deskhand {} (build `{}`) · sitting started at unix ms {}\n", env!("CARGO_PKG_VERSION"), s.build, s.started_unix_ms));
    o.push_str(&format!("- front app at the start: {} · at the end: {}{}\n", s.front_start.as_deref().unwrap_or("?"), s.front_end.as_deref().unwrap_or("?"),
        if s.front_start == s.front_end { " (unchanged)" } else { " (**CHANGED**)" }));
    if let Some(st) = &s.stopped { o.push_str(&format!("- **the sitting stopped early**: {}\n", md(st))); }
    let count = |st: Status| s.results.iter().filter(|(r, _)| r.status == st).count();
    o.push_str(&format!("- {} pass, {} fail, {} skip\n\n", count(Status::Pass), count(Status::Fail), count(Status::Skip)));
    o.push_str("| Roadmap row | Check | Status | Why | Evidence |\n|---|---|---|---|---|\n");
    for (r, old) in &s.results {
        o.push_str(&format!("| {} | `{}` {} | {}{} | {} | `{}.json` |\n", r.rows.join(", "), r.id, md(&r.title), r.status.label(),
            if *old { format!(" (earlier sitting{})", if r.build == s.build { String::new() } else { format!(", build `{}`", r.build) }) } else { String::new() }, md(&r.reason), r.id));
    }
    if let Some(h) = resume_hint(s) { o.push_str(&format!("\n**Note:** {h}\n")); }
    o.push_str("\n## Cleanup\n\n");
    if s.cleanup.is_empty() { o.push_str("- nothing was created or started\n"); }
    for l in &s.cleanup {
        o.push_str(&format!("- {} {}: {}\n", if l.ok { "done:" } else { "**FAILED**:" }, md(&l.step), md(&l.detail)));
    }
    o
}

/// `deskhand selftest --list`.
pub fn list(out: &mut dyn Write) {
    for c in checks::registry() {
        let mut tags = vec![];
        if c.needs.foreground { tags.push("asks before taking the front"); }
        if c.needs.person { tags.push("needs you"); }
        if c.needs.browser { tags.push("Chrome for Testing, headless"); }
        if let Some(t) = c.needs.tool { tags.push(t); }
        let _ = writeln!(out, "{:<22} {:<16} {}{}", c.id, c.rows.join(","), c.title, if tags.is_empty() { String::new() } else { format!("  [{}]", tags.join("; ")) });
    }
}

/// The command: `deskhand selftest ...`. Exit 0 when nothing failed, 1 when a check failed, 2 when it refused to start.
pub fn main(args: &[String]) -> u8 {
    let o = match parse(args) {
        Ok(o) => Opts { build: build_id(), ..o },
        Err(e) => { eprintln!("{e}"); return 2; }
    };
    if o.list {
        list(&mut std::io::stdout());
        return 0;
    }
    #[cfg(target_os = "macos")]
    {
        let mut svc = live::LiveServices::new(&o);
        match run_sitting(&o, &mut svc, &checks::registry(), true, &mut std::io::stdout()) {
            Ok(s) => u8::from(s.results.iter().any(|(r, _)| r.status == Status::Fail) || s.cleanup.iter().any(|l| !l.ok) || s.front_start != s.front_end),
            Err(e) => { eprintln!("selftest stopped: {e}"); 2 }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        eprintln!("selftest refused to start: {}", preflight(&o, false, None, false, false).unwrap_err());
        2
    }
}
