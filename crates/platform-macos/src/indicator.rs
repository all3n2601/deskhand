//! The sign that an app is being used: a small pill at the bottom right of the main display, "deskhand is using TextEdit · press Esc
//! twice to stop", shown while the engine works on an app and for a moment after.
//!
//! It is drawn by a helper process, `deskhand indicator-helper`, not by the engine's own process: a window needs a Cocoa run loop on
//! the main thread, which a stdio server does not have, and a helper that crashes or hangs takes nothing else with it. The engine
//! writes one short line per event to the helper's standard input (`B <app>` a call begins, `E ok` or `E no` it ended); the helper
//! closes itself when that pipe closes, so it never outlives the engine.
//!
//! The pill never takes focus (an accessory process, a non-activating panel), never receives a click (the mouse passes through it),
//! shows only the app's name and never any text from the app, and is not counted as a window covering the app the pointer tools aim
//! at (`is_pill`). The pure parts, the line format, the name cleaning and the show/hide timing, are tested without a screen.
use deskhand_core::Activity;

/// The argument that makes `deskhand` run as the helper (not listed in the usage text: it is not for people to call).
pub const HELPER_ARG: &str = "indicator-helper";

/// How long the pill stays after the last call ended well.
const LINGER_MS: u64 = 2_500;
/// A call must still be running after this long before the pill goes up for it, so a call that is refused at once (an app the policy
/// blocks, a name that is not running) never shows a sign that says the app is being used.
const SHOW_AFTER_MS: u64 = 150;
/// A call that never reports its end (a crash, a lost message) cannot keep the pill up longer than this.
const WATCHDOG_MS: u64 = 45_000;
/// The longest app name shown, in characters.
const NAME_MAX: usize = 32;

/// The app's name as the caller gave it, made safe to draw: no control, format or bidirectional characters, no newlines, trimmed and
/// cut to `NAME_MAX` characters. The name is untrusted (a model chose it), so it is also drawn on its own after a fixed phrase.
pub fn clean_name(app: &str) -> String {
    let kept: String = app.chars().filter(|c| !c.is_control() && !is_invisible_format(*c)).collect();
    let kept = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = kept.chars().take(NAME_MAX).collect();
    if cut.is_empty() { "an app".to_string() } else { cut }
}

/// Characters that draw nothing or reorder what is drawn: zero-width, joiners, bidirectional marks and overrides, and the BOM.
fn is_invisible_format(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}' | '\u{00AD}' | '\u{061C}')
}

/// One event from the engine, as a line for the helper (the app name cleaned, so a line is always one line).
pub fn encode(a: Activity<'_>) -> String {
    match a {
        Activity::Begin(app) => format!("B {}\n", clean_name(app)),
        Activity::End(_, None) => "E ok\n".to_string(),
        Activity::End(_, Some(_)) => "E no\n".to_string(),
    }
}

/// What the helper reads.
#[derive(Debug, PartialEq, Eq)]
pub enum Msg { Begin(String), End { ok: bool } }

/// One line from the engine. Anything else (the helper's input is not trusted either) is ignored.
pub fn decode(line: &str) -> Option<Msg> {
    let line = line.trim_end_matches(['\n', '\r']);
    if let Some(name) = line.strip_prefix("B ") { return Some(Msg::Begin(clean_name(name))); }
    match line { "E ok" => Some(Msg::End { ok: true }), "E no" => Some(Msg::End { ok: false }), _ => None }
}

/// The words in the pill.
pub fn message(name: &str) -> String { format!("\u{25CF}  deskhand is using {name}   \u{00B7}   press Esc twice to stop") }

/// When the pill is up. Times are milliseconds on any clock that only goes forward; the caller passes it in, so this is a table of
/// cases in a test.
#[derive(Debug, Default)]
pub struct Pill {
    active: u32,
    name: String,
    /// When the oldest call still running began.
    began: u64,
    hide_at: u64,
    last_event: u64,
}

impl Pill {
    pub fn apply(&mut self, m: Msg, now: u64) {
        self.last_event = now;
        match m {
            Msg::Begin(name) => { if self.active == 0 { self.began = now; } self.active += 1; self.name = name; }
            Msg::End { ok } => {
                self.active = self.active.saturating_sub(1);
                // only a call that went through keeps the pill up; a refused one neither shows it nor extends it
                if ok { self.hide_at = now + LINGER_MS; }
            }
        }
    }

    /// The text to show now, or `None` when the pill should be gone.
    pub fn shown(&mut self, now: u64) -> Option<String> {
        if self.active > 0 && now.saturating_sub(self.last_event) > WATCHDOG_MS { self.active = 0; self.hide_at = now; }
        let running = self.active > 0 && now.saturating_sub(self.began) >= SHOW_AFTER_MS;
        if running || now < self.hide_at { Some(message(&self.name)) } else { None }
    }
}

use std::sync::atomic::{AtomicI32, Ordering};

/// The helper's process id, once one has been started, so that the pointer tools' check for a window in front of a point can leave the
/// pill out (it takes no clicks, so it cannot be what a click lands on).
static HELPER_PID: AtomicI32 = AtomicI32::new(0);

/// The pill's window level, and the most it can measure: a window is taken for the pill only if it is the helper's *and* has this level
/// and is no bigger. A process id alone is not enough: if the helper died unnoticed and its id was given to another process, that
/// process's windows must still count as being in front, so only a small window at the pill's own level is let through.
const PILL_LEVEL: i32 = 101;
const PILL_MAX_W: f64 = 640.0;
const PILL_MAX_H: f64 = 40.0;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn is_pill(pid: i32, layer: i32, w: f64, h: f64) -> bool {
    pid != 0 && HELPER_PID.load(Ordering::Relaxed) == pid && layer == PILL_LEVEL && w <= PILL_MAX_W && h <= PILL_MAX_H
}

#[cfg(target_os = "macos")]
pub use mac::{run_helper, Indicator};

#[cfg(not(target_os = "macos"))]
pub fn run_helper() -> i32 { eprintln!("the activity indicator is only drawn on macOS"); 2 }

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::io::{BufRead, Write};
    use std::os::fd::AsRawFd;
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;

    extern "C" { fn fcntl(fd: i32, cmd: i32, ...) -> i32; }
    const F_GETFL: i32 = 3;
    const F_SETFL: i32 = 4;
    const O_NONBLOCK: i32 = 4;

    /// The engine's end: starts the helper at the first call about an app, writes it a line per event, and drops it with the engine.
    pub struct Indicator { helper: Mutex<Helper> }

    struct Helper { child: Option<Child>, starts_left: u32 }

    impl Indicator {
        pub fn new() -> Self { Self { helper: Mutex::new(Helper { child: None, starts_left: 3 }) } }

        /// Tell the helper. Never blocks and never fails the call: a helper that cannot start, has died or is stuck just means no pill.
        pub fn report(&self, a: Activity<'_>) {
            let mut h = self.helper.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            // a helper that has exited is forgotten at once, and its process id with it
            if h.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(Some(_)) | Err(_))) { h.child = None; HELPER_PID.store(0, Ordering::Relaxed); }
            if h.child.is_none() {
                if !matches!(a, Activity::Begin(_)) || h.starts_left == 0 { return; }
                h.starts_left -= 1;
                h.child = start();
            }
            let Some(child) = h.child.as_mut() else { return };
            let Some(stdin) = child.stdin.as_mut() else { return };
            match stdin.write_all(encode(a).as_bytes()).and_then(|()| stdin.flush()) {
                Ok(()) => {}
                // a full pipe means the helper is stuck: this line is dropped; a closed one means it is gone
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => { if let Some(mut c) = h.child.take() { let _ = c.kill(); let _ = c.wait(); } HELPER_PID.store(0, Ordering::Relaxed); }
            }
        }
    }

    impl Default for Indicator { fn default() -> Self { Self::new() } }

    impl Drop for Helper {
        fn drop(&mut self) {
            if let Some(mut c) = self.child.take() { drop(c.stdin.take()); let _ = c.kill(); let _ = c.wait(); }
            HELPER_PID.store(0, Ordering::Relaxed);
        }
    }

    fn start() -> Option<Child> {
        let exe = std::env::current_exe().ok()?;
        let child = Command::new(exe).arg(HELPER_ARG).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
        // writes must never wait for a helper that is not reading
        if let Some(i) = child.stdin.as_ref() {
            let fd = i.as_raw_fd();
            // SAFETY: fcntl on a descriptor this process owns, with the flags it reported.
            unsafe { let fl = fcntl(fd, F_GETFL); if fl >= 0 { fcntl(fd, F_SETFL, fl | O_NONBLOCK); } }
        }
        HELPER_PID.store(i32::try_from(child.id()).unwrap_or(0), Ordering::Relaxed);
        Some(child)
    }

    // ---------------------------------------------------------------- the helper process

    use std::ffi::{c_char, c_void};
    use std::sync::mpsc::{channel, TryRecvError};
    use std::time::Instant;

    type Id = *mut c_void;

    #[repr(C)] #[derive(Clone, Copy)] struct Rect { x: f64, y: f64, w: f64, h: f64 }
    #[repr(C)] #[derive(Clone, Copy)] struct Size { w: f64, h: f64 }

    #[link(name = "AppKit", kind = "framework")] extern "C" {}
    #[link(name = "Foundation", kind = "framework")] extern "C" {}
    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Id;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorCreateGenericRGB(r: f64, g: f64, b: f64, a: f64) -> *mut c_void;
        fn CGColorRelease(c: *mut c_void);
    }

    macro_rules! class { ($n:literal) => { objc_getClass(concat!($n, "\0").as_ptr().cast()) }; }
    /// `objc_msgSend` with the argument and return types the selector has.
    macro_rules! send {
        ($ret:ty; $o:expr, $sel:literal $(, $a:expr => $t:ty)*) => {{
            let f: extern "C" fn(Id, Id $(, $t)*) -> $ret = std::mem::transmute(objc_msgSend as *const ());
            f($o, sel_registerName(concat!($sel, "\0").as_ptr().cast()) $(, $a)*)
        }};
    }

    /// The helper's main: build the panel, then loop: take the engine's lines, decide what to show, fade the panel, pump events.
    /// Returns the process exit code (0 when the engine closed the pipe).
    pub fn run_helper() -> i32 {
        let (tx, rx) = channel::<String>();
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() { match line { Ok(l) => { if tx.send(l).is_err() { return; } } Err(_) => return } }
        });
        let start = Instant::now();
        let mut pill = Pill::default();
        // SAFETY: Cocoa through the Objective-C runtime with the types each selector has; every object made here lives as long as the
        // loop (the process ends with it), and each pass of the loop has its own autorelease pool.
        unsafe {
            let outer = objc_autoreleasePoolPush();
            let app = send!(Id; class!("NSApplication"), "sharedApplication");
            send!(bool; app, "setActivationPolicy:", 1isize => isize); // accessory: no Dock icon, no menu bar, never the active app
            send!((); app, "finishLaunching");
            let (sx, _sy, sw, _sh) = crate::displays::main_bounds();
            let initial = Rect { x: 0.0, y: 0.0, w: 320.0, h: 28.0 };
            let panel = send!(Id; send!(Id; class!("NSPanel"), "alloc"), "initWithContentRect:styleMask:backing:defer:", initial => Rect, 128usize => usize, 2usize => usize, false => bool); // borderless, non-activating
            send!((); panel, "setLevel:", 101isize => isize); // above menus, below the cursor
            send!((); panel, "setCollectionBehavior:", 1usize | 16 | 64 | 256 => usize); // every Space, over full screen apps, not in Cmd-Tab
            send!((); panel, "setIgnoresMouseEvents:", true => bool);
            send!((); panel, "setOpaque:", false => bool);
            send!((); panel, "setHasShadow:", false => bool);
            send!((); panel, "setHidesOnDeactivate:", false => bool);
            send!((); panel, "setReleasedWhenClosed:", false => bool);
            send!((); panel, "setBackgroundColor:", send!(Id; class!("NSColor"), "clearColor") => Id);
            send!((); panel, "setAlphaValue:", 0.0f64 => f64);
            let view = send!(Id; panel, "contentView");
            send!((); view, "setWantsLayer:", true => bool);
            let layer = send!(Id; view, "layer");
            send!((); layer, "setCornerRadius:", 14.0f64 => f64);
            let fill = CGColorCreateGenericRGB(0.08, 0.08, 0.09, 0.88);
            send!((); layer, "setBackgroundColor:", fill => *mut c_void);
            CGColorRelease(fill);
            let label = send!(Id; send!(Id; class!("NSTextField"), "alloc"), "initWithFrame:", initial => Rect);
            send!((); label, "setEditable:", false => bool);
            send!((); label, "setSelectable:", false => bool);
            send!((); label, "setBezeled:", false => bool);
            send!((); label, "setDrawsBackground:", false => bool);
            send!((); label, "setTextColor:", send!(Id; class!("NSColor"), "whiteColor") => Id);
            send!((); label, "setFont:", send!(Id; class!("NSFont"), "systemFontOfSize:", 12.0f64 => f64) => Id);
            send!((); view, "addSubview:", label => Id);

            let (mut shown_text, mut alpha, mut on_screen) = (String::new(), 0.0f64, false);
            let mut closed = false;
            loop {
                let pool = objc_autoreleasePoolPush();
                let now = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                loop {
                    match rx.try_recv() {
                        Ok(line) => { if let Some(m) = decode(&line) { pill.apply(m, now); } }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => { closed = true; break; }
                    }
                }
                let want = pill.shown(now);
                if let Some(text) = &want {
                    if *text != shown_text {
                        let c = std::ffi::CString::new(text.as_str()).unwrap_or_default();
                        let ns = send!(Id; class!("NSString"), "stringWithUTF8String:", c.as_ptr() => *const c_char);
                        send!((); label, "setStringValue:", ns => Id);
                        let fit: Size = send!(Size; label, "intrinsicContentSize");
                        // the measured width is of the text on one line in the label's font; the bullet and the wide spaces are drawn a little wider
                        let (text_w, h) = (fit.w.ceil() + 24.0, 28.0);
                        let w = text_w + 36.0;
                        send!((); label, "setFrame:", Rect { x: 18.0, y: ((h - fit.h) / 2.0).floor(), w: text_w, h: fit.h.ceil() } => Rect);
                        // bottom right of the main display, 16 points in (Cocoa's origin is the bottom left)
                        let frame = Rect { x: sx + sw - w - 16.0, y: 16.0, w, h };
                        send!((); panel, "setFrame:display:", frame => Rect, true => bool);
                        shown_text.clone_from(text);
                    }
                }
                let target = if want.is_some() { 1.0 } else { 0.0 };
                if (alpha - target).abs() > f64::EPSILON {
                    alpha = if alpha < target { (alpha + 0.2).min(target) } else { (alpha - 0.1).max(target) };
                    if (alpha - target).abs() < 0.01 { alpha = target; } // steps of a tenth never land exactly: a leftover of 1e-16 would never be taken off screen
                    send!((); panel, "setAlphaValue:", alpha => f64);
                    if alpha > 0.0 && !on_screen { send!((); panel, "orderFrontRegardless"); on_screen = true; }
                    if alpha <= 0.0 && on_screen { send!((); panel, "orderOut:", std::ptr::null_mut::<c_void>() => Id); on_screen = false; }
                }
                // the run loop: events for the panel, and the wait until the next pass (short while fading, longer while hidden)
                let wait = if (alpha - target).abs() > f64::EPSILON { 0.03f64 } else if on_screen { 0.1 } else { 0.15 };
                let until = send!(Id; class!("NSDate"), "dateWithTimeIntervalSinceNow:", wait => f64);
                let mode = core_foundation::runloop::kCFRunLoopDefaultMode;
                let ev = send!(Id; app, "nextEventMatchingMask:untilDate:inMode:dequeue:", usize::MAX => usize, until => Id, mode as *const c_void as Id => Id, true => bool);
                if !ev.is_null() { send!((); app, "sendEvent:", ev => Id); }
                send!((); app, "updateWindows");
                objc_autoreleasePoolPop(pool);
                if closed { break; }
            }
            objc_autoreleasePoolPop(outer);
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_made_safe_to_draw() {
        assert_eq!(clean_name("TextEdit"), "TextEdit");
        assert_eq!(clean_name("  Text \n Edit\t"), "Text Edit");
        assert_eq!(clean_name("a\u{202E}b\u{200B}c\u{0}d"), "abcd", "bidi override, zero-width and NUL are dropped");
        assert_eq!(clean_name(""), "an app");
        assert_eq!(clean_name("\u{202E}\u{200B}"), "an app");
        assert_eq!(clean_name(&"x".repeat(100)).chars().count(), 32);
        assert_eq!(clean_name(&"é".repeat(100)).chars().count(), 32, "cut on characters, never inside one");
    }

    #[test]
    fn lines_round_trip_and_garbage_is_ignored() {
        assert_eq!(decode(&encode(Activity::Begin("Notes"))), Some(Msg::Begin("Notes".into())));
        assert_eq!(decode(&encode(Activity::End("Notes", None))), Some(Msg::End { ok: true }));
        assert_eq!(decode(&encode(Activity::End("Notes", Some(deskhand_core::ErrorCode::NotFound)))), Some(Msg::End { ok: false }));
        for junk in ["", "B", "E", "E maybe", "X Notes", "b notes", "quit"] { assert_eq!(decode(junk), None, "{junk:?}"); }
        // one line is one event whatever the app is called
        assert_eq!(encode(Activity::Begin("a\nE ok")).matches('\n').count(), 1);
        assert_eq!(decode("B a\u{202E}b"), Some(Msg::Begin("ab".into())), "the helper cleans what it reads too");
    }

    #[test]
    fn the_pill_is_up_during_a_call_and_a_moment_after() {
        let mut p = Pill::default();
        assert_eq!(p.shown(0), None);
        p.apply(Msg::Begin("TextEdit".into()), 100);
        assert_eq!(p.shown(100), None, "not for a call that has only just begun");
        assert!(p.shown(250).unwrap().contains("TextEdit") && p.shown(250).unwrap().contains("Esc twice"));
        assert!(p.shown(30_000).is_some(), "a long call keeps it up");
        p.apply(Msg::End { ok: true }, 30_100);
        assert!(p.shown(32_000).is_some(), "it lingers after a good call");
        assert_eq!(p.shown(30_100 + LINGER_MS), None);
    }

    #[test]
    fn a_call_refused_at_once_never_shows_it() {
        let mut p = Pill::default();
        p.apply(Msg::Begin("Secret".into()), 0);
        assert_eq!(p.shown(10), None);
        p.apply(Msg::End { ok: false }, 20);
        for t in [20, 100, 400, 3_000] { assert_eq!(p.shown(t), None, "at {t}"); }
    }

    #[test]
    fn a_refused_call_does_not_extend_what_a_good_one_showed() {
        let mut p = Pill::default();
        p.apply(Msg::Begin("A".into()), 0);
        p.apply(Msg::End { ok: true }, 10);
        p.apply(Msg::Begin("B".into()), 1_000);
        p.apply(Msg::End { ok: false }, 1_010);
        assert!(p.shown(1_020).is_some(), "still within the first call's linger");
        assert_eq!(p.shown(10 + LINGER_MS), None, "and gone when that ends, not later");
    }

    #[test]
    fn overlapping_calls_keep_it_up_until_the_last_ends() {
        let mut p = Pill::default();
        p.apply(Msg::Begin("A".into()), 0);
        p.apply(Msg::Begin("B".into()), 10);
        p.apply(Msg::End { ok: true }, 20);
        assert!(p.shown(10_000).is_some(), "one call is still running");
        p.apply(Msg::End { ok: true }, 10_000);
        assert_eq!(p.shown(10_000 + LINGER_MS), None);
        p.apply(Msg::End { ok: true }, 20_000); // an end with no begin changes nothing and underflows nothing
        assert!(p.shown(20_000).is_some());
    }

    #[test]
    fn a_call_that_never_ends_cannot_keep_it_up_forever() {
        let mut p = Pill::default();
        p.apply(Msg::Begin("TextEdit".into()), 0);
        assert!(p.shown(WATCHDOG_MS).is_some());
        assert_eq!(p.shown(WATCHDOG_MS + 1), None);
    }

    #[test]
    fn only_a_small_window_at_the_pills_level_of_the_started_helper_is_left_out() {
        assert!(!is_pill(0, PILL_LEVEL, 384.0, 28.0), "no helper started");
        assert!(!is_pill(12345, PILL_LEVEL, 384.0, 28.0), "not the helper's id");
        HELPER_PID.store(777, Ordering::Relaxed);
        assert!(is_pill(777, PILL_LEVEL, 384.0, 28.0));
        assert!(!is_pill(777, 0, 384.0, 28.0), "an ordinary window of a reused id still counts");
        assert!(!is_pill(777, PILL_LEVEL, 1200.0, 800.0), "so does a big one at that level");
        assert!(!is_pill(777, PILL_LEVEL, 384.0, 300.0));
        HELPER_PID.store(0, Ordering::Relaxed);
    }
}
