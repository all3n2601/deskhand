//! Text from a window's pixels on Linux with the `tesseract` program, when it is installed (R2.6). Optional: nothing
//! here is linked or bundled, and with no `tesseract` on `PATH` the answer is `unavailable` with the install command.
//!
//! How it runs: the picture goes to the program's standard input as a PNG (`tesseract stdin stdout --psm 11 tsv`),
//! the tab-separated answer comes back on its standard output and is parsed here (`parse_tsv`, pure). The program is
//! found by walking `PATH` for an absolute directory that holds an executable file called `tesseract`, and is then
//! started by that full path with an argument list: never through a shell, never from the current directory, and
//! nothing from the picture or the app reaches the command line. The run is bounded: it is killed after
//! `RUN_LIMIT`, its answer is read up to `MAX_OUTPUT` bytes (more kills it) and its error text up to `MAX_STDERR`.
//!
//! The picture is the one `screenshot` takes on X11 (`shot`, R2.5); a Wayland session has none and says so. The recogniser
//! is checked first, so an install hint is given before any picture is taken. The recognition is exercised for real in CI
//! (`tests` below, `--ignored`, on a picture with known text), end to end through the MCP `ocr` tool in the `docker-sandbox`
//! job (docker/smoke.sh, text the fixture app draws on Xvfb), and everything around it on fakes.
use deskhand_core::ocr::shot::{Failure, Recognizer, Shot};
#[cfg(test)]
use deskhand_core::ocr::shot::WindowPicture;
use deskhand_core::ocr::Observation;
use deskhand_core::ErrorCode;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What to tell the person when the program is not there.
pub const INSTALL_HINT: &str = "tesseract is not installed (or not on PATH), so text cannot be read from pixels: install it with `sudo apt install tesseract-ocr` (Debian, Ubuntu), `sudo dnf install tesseract` (Fedora) or `sudo pacman -S tesseract tesseract-data-eng` (Arch)";
/// How long one run may take before it is killed.
pub const RUN_LIMIT: Duration = Duration::from_secs(15);
/// The most the program's answer may hold (a full screen of small text is a few hundred KiB).
pub const MAX_OUTPUT: usize = 4 * 1024 * 1024;
/// The most of its error text that is read, and the most that is shown.
const MAX_STDERR: usize = 8 * 1024;
const SHOWN_STDERR: usize = 300;
/// The most rows of the answer that are looked at.
const MAX_ROWS: usize = 50_000;
/// `stdin stdout`: read the picture from standard input, write the answer to standard output. `--psm 11`: sparse text,
/// as much as can be found, in no layout (what a window of controls is). `tsv`: the answer as tab-separated rows.
const ARGS: [&str; 5] = ["stdin", "stdout", "--psm", "11", "tsv"];

/// The first executable file called `name` in an absolute directory of `path` (a `PATH` value), in order. An empty or
/// relative entry (which means the current directory) is never used.
pub fn find_in_path(name: &str, path: &OsStr) -> Option<PathBuf> {
    search_dirs(path).into_iter().map(|d| d.join(name)).find(|p| is_executable(p))
}

/// The directories of a `PATH` value that may be searched: the absolute ones, in order.
fn search_dirs(path: &OsStr) -> Vec<PathBuf> { std::env::split_paths(path).filter(|d| d.is_absolute()).collect() }

fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else { return false };
    #[cfg(unix)]
    { use std::os::unix::fs::PermissionsExt; meta.is_file() && meta.permissions().mode() & 0o111 != 0 }
    #[cfg(not(unix))]
    { meta.is_file() }
}

/// The lines of tesseract's TSV answer as observations, boxes in the picture's pixels (`pic_w` by `pic_h`). A row of
/// level 5 is a word; words that share page, block, paragraph and line are one text (joined by single spaces, the box the
/// union of theirs, the confidence their mean, which tesseract gives from 0 to 100). Header, empty words, rows with a
/// confidence below 0 (tesseract's mark for a structural row), rows with a box that has no size and rows that are not
/// well formed are skipped; at most `MAX_ROWS` rows are looked at.
pub fn parse_tsv(tsv: &str, pic_w: u32, pic_h: u32) -> Vec<Observation> {
    struct Line { key: [u32; 4], words: Vec<String>, left: f64, top: f64, right: f64, bottom: f64, conf: f64 }
    let mut lines: Vec<Line> = vec![];
    for row in tsv.lines().take(MAX_ROWS) {
        let f: Vec<&str> = row.splitn(12, '\t').collect();
        if f.len() < 12 || f[0] != "5" { continue; }
        let num = |i: usize| f[i].trim().parse::<u32>().ok();
        let (Some(page), Some(block), Some(par), Some(line)) = (num(1), num(2), num(3), num(4)) else { continue };
        let fl = |i: usize| f[i].trim().parse::<f64>().ok().filter(|v| v.is_finite());
        let (Some(left), Some(top), Some(w), Some(h), Some(conf)) = (fl(6), fl(7), fl(8), fl(9), fl(10)) else { continue };
        let text = f[11].trim();
        if text.is_empty() || conf < 0.0 || w <= 0.0 || h <= 0.0 { continue; }
        let key = [page, block, par, line];
        match lines.last_mut().filter(|l| l.key == key) {
            Some(l) => {
                l.words.push(text.to_string());
                l.left = l.left.min(left);
                l.top = l.top.min(top);
                l.right = l.right.max(left + w);
                l.bottom = l.bottom.max(top + h);
                l.conf += conf;
            }
            None => lines.push(Line { key, words: vec![text.to_string()], left, top, right: left + w, bottom: top + h, conf }),
        }
    }
    lines.into_iter().filter_map(|l| {
        let mean = (l.conf / l.words.len() as f64 / 100.0).clamp(0.0, 1.0);
        Observation::from_pixels(l.words.join(" "), mean as f32, [l.left, l.top, l.right - l.left, l.bottom - l.top], (pic_w, pic_h))
    }).collect()
}

/// A line of the program's error text that is safe and short to show: printable characters only, one line.
fn shown(stderr: &[u8]) -> String {
    let text: String = String::from_utf8_lossy(stderr).chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().take(SHOWN_STDERR).collect()
}

/// Everything `pipe` gives, up to `cap` bytes. Past the cap, with a `flag`, it sets the flag and stops (the caller kills the
/// program); without one, the rest is read and dropped, so the program is never stuck writing it.
fn drain<R: Read>(pipe: Option<R>, cap: usize, flag: Option<&AtomicBool>) -> Vec<u8> {
    let mut buf = Vec::new();
    let Some(mut p) = pipe else { return buf };
    let mut chunk = [0u8; 16 * 1024];
    while let Ok(n) = p.read(&mut chunk) {
        if n == 0 { break; }
        if buf.len() + n > cap {
            buf.extend_from_slice(&chunk[..cap.saturating_sub(buf.len())]);
            if let Some(f) = flag { f.store(true, Ordering::SeqCst); break; }
            continue;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    buf
}

/// Run `program` with `ARGS`, `png` on its standard input, and give its standard output. Bounded in time and in output.
fn run(program: &Path, png: &[u8], limit: Duration, max_output: usize) -> Result<Vec<u8>, Failure> {
    let mut child = Command::new(program)
        .args(ARGS)
        // one thread: the program's own advice when several run at once, and it is faster on small pictures
        .env("OMP_THREAD_LIMIT", "1")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { Failure::new(ErrorCode::Unavailable, INSTALL_HINT) } else { Failure::new(ErrorCode::Unavailable, format!("tesseract could not be started: {}", e.kind())) })?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let too_much = Arc::new(AtomicBool::new(false));
    let deadline = Instant::now() + limit;
    // Each pipe has a thread of its own, so a full one never stops the others. They are not joined: a program that
    // was killed may have left a child holding a pipe open, and the answer is then not waited for beyond a moment.
    let png = png.to_vec();
    std::thread::spawn(move || { if let Some(mut i) = stdin { let _ = i.write_all(&png); } /* dropped: end of input */ });
    let (out_tx, out_rx) = std::sync::mpsc::channel();
    let flag = Arc::clone(&too_much);
    std::thread::spawn(move || { let _ = out_tx.send(drain(stdout, max_output, Some(&flag))); });
    let (err_tx, err_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let _ = err_tx.send(drain(stderr, MAX_STDERR, None)); });
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) if too_much.load(Ordering::SeqCst) => { let _ = child.kill(); let _ = child.wait(); break Err(Failure::new(ErrorCode::Unavailable, "tesseract's answer was larger than the limit, so it was stopped")); }
            Ok(None) if Instant::now() >= deadline => { let _ = child.kill(); let _ = child.wait(); break Err(Failure::new(ErrorCode::Timeout, format!("tesseract took longer than {} s and was stopped", limit.as_secs().max(1)))); }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => { let _ = child.kill(); break Err(Failure::new(ErrorCode::Unavailable, format!("tesseract could not be waited for: {}", e.kind()))); }
        }
    };
    // a program that ended by itself closed its pipes, so its answer is complete as soon as the readers have run (a busy
    // machine may keep them waiting a moment); one that was killed may have left a child holding a pipe, and is not waited for
    let until = Instant::now() + if status.is_ok() { Duration::from_secs(5) } else { Duration::from_millis(300) };
    let (out, err) = (out_rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap_or_default(), err_rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap_or_default());
    let status = status?;
    if too_much.load(Ordering::SeqCst) { return Err(Failure::new(ErrorCode::Unavailable, "tesseract's answer was larger than the limit, so it was dropped")); }
    if !status.success() {
        return Err(Failure::new(ErrorCode::Unavailable, format!("tesseract failed ({}): {} (a missing language file is fixed by installing `tesseract-ocr-eng`)", status.code().map_or("killed".to_string(), |c| format!("exit {c}")), shown(&err))));
    }
    Ok(out)
}

/// The recogniser over the `tesseract` program.
#[derive(Debug, Clone)]
pub struct Tesseract {
    /// The `PATH` to search; the process's own when `None`.
    path: Option<std::ffi::OsString>,
    limit: Duration,
}

impl Tesseract {
    /// Looks for the program on the process's `PATH` each time it is asked, so installing it needs no restart.
    pub fn on_path() -> Self { Self { path: None, limit: RUN_LIMIT } }

    /// Looks in this `PATH` value instead (a test's own directory).
    pub fn in_path(path: impl Into<std::ffi::OsString>) -> Self { Self { path: Some(path.into()), limit: RUN_LIMIT } }

    pub fn with_limit(mut self, limit: Duration) -> Self { self.limit = limit; self }

    fn program(&self) -> Result<PathBuf, Failure> {
        let path = match &self.path { Some(p) => p.clone(), None => std::env::var_os("PATH").unwrap_or_default() };
        find_in_path("tesseract", &path).ok_or_else(|| Failure::new(ErrorCode::Unavailable, INSTALL_HINT))
    }
}

impl Recognizer for Tesseract {
    fn check(&self) -> Result<(), Failure> { self.program().map(|_| ()) }

    fn recognize(&self, shot: &Shot) -> Result<Vec<Observation>, Failure> {
        let program = self.program()?;
        let out = run(&program, &shot.to_png(), self.limit, MAX_OUTPUT)?;
        Ok(parse_tsv(&String::from_utf8_lossy(&out), shot.width, shot.height))
    }
}

/// A window picture that cannot be taken (what a Wayland session gives), for the tests of the order of the checks.
#[cfg(test)]
pub struct NoWindowCapture;

#[cfg(test)]
impl WindowPicture for NoWindowCapture {
    fn capture(&self, _app: &str) -> Result<Shot, Failure> {
        Err(Failure::new(ErrorCode::Unsupported, crate::shot::WAYLAND_NO_PICTURE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::ocr::shot::{sample_caps, ShotOcr};
    use deskhand_core::PixelProvider;
    use std::sync::Arc;

    fn tsv(rows: &[&str]) -> String {
        let mut s = String::from("level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n");
        for r in rows { s.push_str(r); s.push('\n'); }
        s
    }

    #[test]
    fn words_of_one_line_are_one_text_with_the_union_box_and_mean_confidence() {
        let t = tsv(&[
            "1\t1\t0\t0\t0\t0\t0\t0\t200\t100\t-1\t",
            "4\t1\t1\t1\t1\t0\t10\t20\t100\t12\t-1\t",
            "5\t1\t1\t1\t1\t1\t10\t20\t40\t12\t90.5\tHello",
            "5\t1\t1\t1\t1\t2\t60\t22\t50\t10\t70.5\tWorld",
            "5\t1\t1\t1\t2\t1\t10\t60\t30\t10\t80\tNext",
        ]);
        let o = parse_tsv(&t, 200, 100);
        assert_eq!(o.len(), 2, "{o:?}");
        assert_eq!(o[0].text, "Hello World");
        // pixels (10,20) to (110,32) in a 200x100 picture, origin bottom left
        assert_eq!((o[0].x, o[0].y, o[0].w, o[0].h), (0.05, 1.0 - 32.0 / 100.0, 0.5, 0.12));
        assert!((o[0].confidence - 0.805).abs() < 1e-6, "{}", o[0].confidence);
        assert_eq!(o[1].text, "Next");
    }

    #[test]
    fn rows_that_are_not_readable_words_are_skipped_not_fatal() {
        let t = tsv(&[
            "5\t1\t1\t1\t1\t1\t10\t20\t40\t12\t-1\tstructural",
            "5\t1\t1\t1\t1\t2\t10\t20\t40\t12\t90\t   ",
            "5\t1\t1\t1\t1\t3\t10\t20\t0\t12\t90\tflat",
            "5\tx\t1\t1\t1\t4\t10\t20\t40\t12\t90\tbadpage",
            "5\t1\t1\t1\t1\t5\tNaN\t20\t40\t12\t90\tbadleft",
            "5\t1\t1\t1\t1",
            "garbage",
            "",
            "5\t1\t1\t1\t2\t1\t10\t40\t40\t12\t95\tgood\twith a tab",
        ]);
        let o = parse_tsv(&t, 200, 100);
        assert_eq!(o.iter().map(|o| o.text.as_str()).collect::<Vec<_>>(), vec!["good\twith a tab"]);
        assert!(parse_tsv("", 200, 100).is_empty());
        assert!(parse_tsv(&t, 0, 100).is_empty(), "a picture with no size has no boxes");
    }

    #[test]
    fn a_huge_answer_is_cut_at_the_row_cap() {
        let mut t = String::new();
        for i in 0..MAX_ROWS + 100 { t.push_str(&format!("5\t1\t1\t1\t{i}\t1\t10\t20\t40\t12\t90\tw{i}\n")); }
        assert_eq!(parse_tsv(&t, 200, 100).len(), MAX_ROWS);
    }

    #[test]
    fn the_program_is_found_only_in_absolute_directories_and_only_if_executable() {
        let dir = std::env::temp_dir().join(format!("dh-tess-{}", std::process::id()));
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let plain = a.join("tesseract");
        std::fs::write(&plain, "x").unwrap();
        let real = b.join("tesseract");
        std::fs::write(&real, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        { use std::os::unix::fs::PermissionsExt; std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap(); std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap(); }
        let path = std::env::join_paths([a.as_path(), b.as_path()]).unwrap();
        #[cfg(unix)]
        assert_eq!(find_in_path("tesseract", &path), Some(real.clone()), "a file that is not executable is passed over");
        // a relative entry or an empty one is the current directory: never searched
        #[cfg(unix)]
        assert_eq!(search_dirs(OsStr::new(".:bin::/usr/bin:../x")), vec![PathBuf::from("/usr/bin")]);
        assert_eq!(find_in_path("tesseract", OsStr::new("")), None);
        assert_eq!(find_in_path("no-such-program", &path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn with_no_tesseract_the_answer_is_unavailable_with_the_install_hint() {
        let t = Tesseract::in_path("/nonexistent-dir-for-deskhand-tests");
        let f = t.check().unwrap_err();
        assert_eq!(f.code, ErrorCode::Unavailable);
        let d = f.detail.unwrap();
        assert!(d.contains("sudo apt install tesseract-ocr") && d.contains("dnf") && d.contains("pacman"), "{d}");
        assert_eq!(t.recognize(&sample_caps("HELLO", 2)).unwrap_err().code, ErrorCode::Unavailable);
    }

    #[test]
    fn the_hint_comes_before_the_missing_capture_and_the_capture_reason_after() {
        // not installed: the hint, though no window can be pictured either
        let p = ShotOcr::new(Arc::new(NoWindowCapture), Arc::new(Tesseract::in_path("/nonexistent-dir-for-deskhand-tests")));
        assert_eq!(p.read_region("App").unwrap_err(), ErrorCode::Unavailable);
        assert!(p.failure_detail().unwrap().contains("apt install tesseract-ocr"));
        // installed (any executable called tesseract will do for `check`): unsupported, with the precise reason
        #[cfg(unix)]
        {
            let dir = std::env::temp_dir().join(format!("dh-tess-cap-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let fake = dir.join("tesseract");
            std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
            { use std::os::unix::fs::PermissionsExt; std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap(); }
            let p = ShotOcr::new(Arc::new(NoWindowCapture), Arc::new(Tesseract::in_path(dir.clone())));
            assert_eq!(p.read_region("App").unwrap_err(), ErrorCode::Unsupported);
            let d = p.failure_detail().unwrap();
            assert!(d.contains("picture of another program's window"), "{d}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A shell script that stands in for tesseract, to test how the program is run and bounded.
    #[cfg(unix)]
    fn script(body: &str) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("dh-tess-run-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("tesseract");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, p)
    }

    #[cfg(unix)]
    #[test]
    fn the_program_gets_the_picture_on_stdin_and_exactly_these_arguments() {
        // echoes its arguments and the size of its input as a TSV word, so the test sees both
        let (dir, p) = script("n=$(wc -c | tr -d ' ')\nprintf '5\\t1\\t1\\t1\\t1\\t1\\t1\\t1\\t10\\t10\\t90\\t%s_%s_%s_%s_%s_n%s\\n' \"$1\" \"$2\" \"$3\" \"$4\" \"$5\" \"$n\"");
        let shot = sample_caps("HELLO", 2);
        let out = run(&p, &shot.to_png(), Duration::from_secs(10), MAX_OUTPUT).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(&format!("stdin_stdout_--psm_11_tsv_n{}", shot.to_png().len())), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_runs_too_long_is_killed() {
        // it would leave a marker after a second if it were left to run
        let marker = std::env::temp_dir().join(format!("dh-tess-marker-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let (dir, p) = script(&format!("sleep 1\ntouch '{}'", marker.display()));
        let t = Instant::now();
        let f = run(&p, b"x", Duration::from_millis(300), MAX_OUTPUT).unwrap_err();
        assert_eq!(f.code, ErrorCode::Timeout);
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!marker.exists(), "the program was killed, not left to finish");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&marker);
    }

    #[cfg(unix)]
    #[test]
    fn an_answer_over_the_limit_stops_the_program_and_is_refused() {
        let (dir, p) = script("yes 'a long line of output that never ends'");
        let t = Instant::now();
        let f = run(&p, b"x", Duration::from_secs(10), 64 * 1024).unwrap_err();
        assert_eq!(f.code, ErrorCode::Unavailable);
        assert!(f.detail.unwrap().contains("larger than the limit"));
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_program_reports_its_exit_and_a_bounded_one_line_error() {
        let (dir, p) = script("printf 'Error opening data file\\n/usr/share/tessdata/eng.traineddata\\n\\033[31mcolour\\033[0m' >&2\nyes 'noise on stderr' | head -c 100000 >&2\nexit 1");
        let f = run(&p, b"x", Duration::from_secs(10), MAX_OUTPUT).unwrap_err();
        assert_eq!(f.code, ErrorCode::Unavailable);
        let d = f.detail.unwrap();
        assert!(d.contains("exit 1") && d.contains("Error opening data file") && d.contains("tesseract-ocr-eng"), "{d}");
        assert!(!d.contains('\n') && !d.contains('\u{1b}'), "{d:?}");
        assert!(d.len() < 700, "{} bytes", d.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn nothing_from_the_picture_or_the_app_reaches_the_command_line() {
        // the arguments are the constant list whatever the app is called
        let (dir, p) = script("printf '%s ' \"$@\" >&2\nexit 3");
        let f = run(&p, b"x", Duration::from_secs(10), MAX_OUTPUT).unwrap_err();
        assert!(f.detail.unwrap().contains("stdin stdout --psm 11 tsv"));
        assert_eq!(ARGS, ["stdin", "stdout", "--psm", "11", "tsv"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real program on a picture of known text. Needs `tesseract` on `PATH` (CI installs it; a Mac with Homebrew has it).
    /// `cargo test -p deskhand-platform-linux -- --ignored tesseract_reads`
    #[test]
    #[ignore = "runs the real tesseract program"]
    fn tesseract_reads_a_drawn_word_and_places_it() {
        let shot = sample_caps("HELLO WORLD", 8);
        let obs = Tesseract::on_path().recognize(&shot).expect("tesseract runs");
        let joined: Vec<String> = obs.iter().map(|o| o.text.to_uppercase()).collect();
        eprintln!("tesseract: {obs:?}");
        assert!(joined.iter().any(|t| t.contains("HELLO")) && joined.iter().any(|t| t.contains("WORLD")), "{joined:?}");
        // through the shared build, the text sits in the top left of the window it was drawn for
        let b = deskhand_core::ocr::build(obs, &shot.win);
        let hello = b.nodes.iter().find(|n| n.title.to_uppercase().contains("HELLO")).expect("HELLO is a node");
        let r = hello.bounds.unwrap();
        assert!(f64::from(r.x) < shot.win.w / 2.0 && f64::from(r.y) < shot.win.h / 2.0, "{r:?} in {:?}", shot.win);
    }
}
