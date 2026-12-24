//! The sign that an app is being used: a small pill at the bottom right of the main display, "deskhand is using TextEdit · press Esc
//! twice to stop", shown while the engine works on an app and for a moment after.
//!
//! It is drawn by a helper process, `deskhand indicator-helper`, not by the engine's own process: a window needs a Cocoa run loop on
//! the main thread, which a stdio server does not have, and a helper that crashes or hangs takes nothing else with it. The engine
//! writes one short line per event to the helper's standard input (`B <app>` a call begins, `E ok` or `E no` it ended, `P <x> <y>
//! <kind>` a pointer action went out at that screen point); the helper closes itself when that pipe closes, so it never outlives the
//! engine.
//!
//! The same helper draws the agent's pointer: a small arrow in its own click-through, non-activating panel that glides to where a
//! pointer action (`click_at`, `hover`, `drag`, a scroll at a point) landed, flashes a ring on a click, and fades a second after the
//! last one. It is never drawn for an accessibility action (`press`, `set_value`) or a refused call (the engine sends no `P` line
//! for those), and draws no text at all.
//!
//! The pill never takes focus (a background-only process, a non-activating panel), never receives a click (the mouse passes through it),
//! shows only the app's name and never any text from the app, and is not counted as a window covering the app the pointer tools aim
//! at (`is_pill`). The pure parts, the line format, the name cleaning and the show/hide timing, are tested without a screen.
use deskhand_core::{Activity, PointerKind};

/// The argument that makes `deskhand` run as the helper (not listed in the usage text: it is not for people to call).
pub const HELPER_ARG: &str = "indicator-helper";

/// The helper's `NSApplicationActivationPolicy`: prohibited (2, Launch Services' "BackgroundOnly"), never accessory (1, "UIElement").
/// Measured on macOS: an accessory helper spawned by the daemon was made the active, frontmost app as its first panel was ordered on
/// screen (an AppKit-defined event arrived and `isActive` turned true within about 40 ms), and kept the front, and the keyboard, until
/// it hid. A background-only process can never be activated, and its click-through panels are still drawn at their level.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const HELPER_ACTIVATION_POLICY: isize = 2;

/// Whether the helper may draw, from what `setActivationPolicy:` answered and the `activationPolicy` read back after it: `None` to go
/// on, or the exit code to stop with before any panel exists. No pill is better than a pill whose process could take the front. The
/// read-back decides: measured on macOS, `setActivationPolicy:` answers NO for prohibited even though the policy is then prohibited
/// (read back 2, Launch Services type "BackgroundOnly"), so its answer is only reported.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn policy_refusal(_accepted: bool, read_back: isize) -> Option<i32> {
    if read_back == HELPER_ACTIVATION_POLICY { None } else { Some(3) }
}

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
        // the app is not named: the pointer says where, never what
        Activity::Pointer { x, y, kind, .. } => format!("P {x} {y} {}\n", kind_word(kind)),
    }
}

fn kind_word(k: PointerKind) -> &'static str {
    match k { PointerKind::Move => "move", PointerKind::Click => "click", PointerKind::DoubleClick => "double_click", PointerKind::Drag => "drag", PointerKind::Scroll => "scroll" }
}

/// What the helper reads.
#[derive(Debug, PartialEq, Eq)]
pub enum Msg { Begin(String), End { ok: bool }, Pointer { x: i32, y: i32, kind: PointerKind } }

/// No display is this far from the main one: a coordinate beyond it in a `P` line is a malformed line.
const COORD_MAX: i32 = 100_000;

/// One line from the engine. Anything else (the helper's input is not trusted either) is ignored.
pub fn decode(line: &str) -> Option<Msg> {
    let line = line.trim_end_matches(['\n', '\r']);
    if let Some(name) = line.strip_prefix("B ") { return Some(Msg::Begin(clean_name(name))); }
    if let Some(rest) = line.strip_prefix("P ") { return decode_pointer(rest); }
    match line { "E ok" => Some(Msg::End { ok: true }), "E no" => Some(Msg::End { ok: false }), _ => None }
}

/// `<x> <y> <kind>`, exactly: whole numbers within `COORD_MAX` and one of the kind words.
fn decode_pointer(rest: &str) -> Option<Msg> {
    let mut it = rest.split(' ');
    let coord = |s: Option<&str>| s.and_then(|v| v.parse::<i32>().ok()).filter(|v| v.abs() <= COORD_MAX);
    let (x, y) = (coord(it.next())?, coord(it.next())?);
    let kind = match it.next()? {
        "move" => PointerKind::Move, "click" => PointerKind::Click, "double_click" => PointerKind::DoubleClick,
        "drag" => PointerKind::Drag, "scroll" => PointerKind::Scroll, _ => return None,
    };
    if it.next().is_some() { return None; }
    Some(Msg::Pointer { x, y, kind })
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
            Msg::Pointer { .. } => {} // drawn by `AgentPointer`; it only says the call is still alive

        }
    }

    /// The text to show now, or `None` when the pill should be gone.
    pub fn shown(&mut self, now: u64) -> Option<String> {
        if self.active > 0 && now.saturating_sub(self.last_event) > WATCHDOG_MS { self.active = 0; self.hide_at = now; }
        let running = self.active > 0 && now.saturating_sub(self.began) >= SHOW_AFTER_MS;
        if running || now < self.hide_at { Some(message(&self.name)) } else { None }
    }
}


// ---------------------------------------------------------------- the agent's pointer

/// How long the pointer takes to glide from where it was to the next point.
const GLIDE_MS: u64 = 150;
/// How long it stays, fully drawn, after it reached the last point.
const POINTER_LINGER_MS: u64 = 1_000;
/// How long it then takes to fade out.
const POINTER_FADE_MS: u64 = 250;
/// How long the ring a click flashes lasts.
const RING_MS: u64 = 400;
/// The pointer's panel: a square centred on the point, big enough for the arrow (its tip on the point) and the ring.
pub const OVERLAY_SIZE: f64 = 56.0;

/// A screen point (points, top-left origin of the main display, y down: what the pointer tools take) in Cocoa's global
/// coordinates (bottom-left origin of the main display, y up). `x` is the same in both; displays left of the main one have
/// negative `x` in both, and displays above it negative screen `y`, which comes out above `main_height`.
pub fn to_cocoa(x: i32, y: i32, main_height: f64) -> (f64, f64) { (f64::from(x), main_height - f64::from(y)) }

/// Ease in and out, 0.0 to 1.0, for a fraction of the glide.
fn ease(t: f64) -> f64 { let t = t.clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t) }

/// One leg of the pointer's path: from where it was to a point, starting at `start`.
#[derive(Debug, Clone, Copy)]
struct Leg { from: (f64, f64), to: (f64, f64), start: u64, kind: PointerKind }

/// What to draw at one moment: where the tip is (screen points), how opaque the pointer is, and how far a click's ring has
/// grown (0.0 to 1.0) if one is showing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerFrame { pub x: f64, pub y: f64, pub alpha: f64, pub ring: Option<f64> }

/// Where the agent's pointer is. Times are milliseconds on a clock that only goes forward, passed in, as for `Pill`. Legs queue:
/// a drag's end starts gliding when its start has been reached, so the start is seen.
#[derive(Debug, Default)]
pub struct AgentPointer { legs: Vec<Leg> }

impl AgentPointer {
    pub fn apply(&mut self, x: i32, y: i32, kind: PointerKind, now: u64) {
        let to = (f64::from(x), f64::from(y));
        let leg = match self.frame(now).and(self.legs.last()) {
            // still showing: from the end of the last leg, once that leg is done
            Some(last) => Leg { from: last.to, to, start: now.max(last.start + GLIDE_MS), kind },
            // gone (or never shown): it appears at the point, it does not glide in from a stale place
            None => Leg { from: to, to, start: now, kind },
        };
        // only the leg being drawn and those after it are needed
        let current = self.legs.iter().rposition(|l| l.start <= now).unwrap_or(0);
        self.legs.drain(..current);
        self.legs.push(leg);
    }

    /// What to draw at `now`, or `None` when the pointer is gone.
    pub fn frame(&self, now: u64) -> Option<PointerFrame> {
        let last = self.legs.last()?;
        let done = last.start + GLIDE_MS;
        let alpha = if now <= done + POINTER_LINGER_MS { 1.0 } else {
            let into = now - done - POINTER_LINGER_MS;
            if into >= POINTER_FADE_MS { return None; }
            1.0 - into as f64 / POINTER_FADE_MS as f64
        };
        let leg = self.legs.iter().rev().find(|l| l.start <= now).or(self.legs.first())?;
        let t = if now <= leg.start { 0.0 } else { (now - leg.start) as f64 / GLIDE_MS as f64 };
        let e = ease(t);
        let (x, y) = (leg.from.0 + (leg.to.0 - leg.from.0) * e, leg.from.1 + (leg.to.1 - leg.from.1) * e);
        // a click's ring grows once its leg arrives
        let ring = self.legs.iter().rev()
            .filter(|l| matches!(l.kind, PointerKind::Click | PointerKind::DoubleClick))
            .map(|l| l.start + if l.from == l.to { 0 } else { GLIDE_MS })
            .find(|&at| now >= at && now < at + RING_MS)
            .map(|at| (now - at) as f64 / RING_MS as f64);
        Some(PointerFrame { x, y, alpha, ring })
    }

    /// Whether something is moving or fading now (the helper redraws often then).
    pub fn animating(&self, now: u64) -> bool {
        match (self.legs.last(), self.frame(now)) {
            (Some(last), Some(f)) => now < last.start + GLIDE_MS || f.ring.is_some() || f.alpha < 1.0,
            _ => false,
        }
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

/// The helper's windows: the pill, or the agent's pointer (a square of `OVERLAY_SIZE` at the same level). Neither takes a click, so
/// neither is ever a window in the way of a pointer action, even when the pointer is drawn right over the next point.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn is_pill(pid: i32, layer: i32, w: f64, h: f64) -> bool {
    let fits = (w <= PILL_MAX_W && h <= PILL_MAX_H) || (w <= OVERLAY_SIZE && h <= OVERLAY_SIZE);
    pid != 0 && HELPER_PID.load(Ordering::Relaxed) == pid && layer == PILL_LEVEL && fits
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

    #[cfg(test)]
    mod helper_tests {
        use super::*;

        /// An indicator whose helper is a stand-in that has already exited (its pipe is closed), so nothing is drawn.
        fn with_dead_helper() -> Indicator {
            let mut c = Command::new("/usr/bin/true").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("true runs");
            let _ = c.wait();
            Indicator { helper: Mutex::new(Helper { child: Some(c), starts_left: 0 }) }
        }

        #[test]
        fn a_dead_helper_or_a_closed_pipe_never_breaks_a_pointer_action() {
            let _g = crate::indicator::tests::PID_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let sign = with_dead_helper();
            // a pointer line to a helper that is gone returns at once, and starts no new helper (only a `Begin` may, within
            // `starts_left`)
            for _ in 0..3 { sign.report(Activity::Pointer { app: "TextEdit", x: 1, y: 2, kind: PointerKind::Click }); }
            let h = sign.helper.lock().unwrap();
            assert!(h.child.is_none(), "the dead helper is forgotten");
            assert_eq!(h.starts_left, 0, "and no restart was spent on it");
            drop(h);
            // with restarts left, a pointer line on its own still starts nothing (the helper only ever starts for a call's begin)
            let fresh = Indicator::new();
            fresh.report(Activity::Pointer { app: "TextEdit", x: 1, y: 2, kind: PointerKind::Move });
            let h = fresh.helper.lock().unwrap();
            assert!(h.child.is_none());
            assert_eq!(h.starts_left, 3);
            assert_eq!(HELPER_PID.load(Ordering::Relaxed), 0);
        }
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

    #[link(name = "QuartzCore", kind = "framework")] extern "C" {}
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPathCreateMutable() -> *mut c_void;
        fn CGPathMoveToPoint(p: *mut c_void, m: *const c_void, x: f64, y: f64);
        fn CGPathAddLineToPoint(p: *mut c_void, m: *const c_void, x: f64, y: f64);
        fn CGPathCloseSubpath(p: *mut c_void);
        fn CGPathAddEllipseInRect(p: *mut c_void, m: *const c_void, r: Rect);
        fn CGPathRelease(p: *mut c_void);
    }

    /// The classic arrow, tip at (0, 0), x right and y down, about 20 units tall before scaling.
    const ARROW: [(f64, f64); 7] = [(0.0, 0.0), (0.0, 17.0), (4.0, 13.0), (7.0, 20.0), (9.5, 19.0), (6.5, 12.0), (12.0, 12.0)];
    /// The arrow's scale: about 22 points tall.
    const ARROW_SCALE: f64 = 1.1;
    /// The ring's largest radius, in points (it fits in the panel).
    const RING_MAX: f64 = 22.0;

    /// The pointer's two layers in the panel's content layer: the ring (under) and the arrow (over), both shape layers; returns the
    /// ring, the one that changes (the arrow is kept by its superlayer). The panel's centre is the point; the view is not flipped,
    /// so y goes up and the arrow is drawn down and to the right of its tip.
    unsafe fn pointer_layers(root: Id) -> Id {
        let c = OVERLAY_SIZE / 2.0;
        let ring = send!(Id; class!("CAShapeLayer"), "layer");
        send!((); ring, "setFrame:", Rect { x: 0.0, y: 0.0, w: OVERLAY_SIZE, h: OVERLAY_SIZE } => Rect);
        let clear = CGColorCreateGenericRGB(0.0, 0.0, 0.0, 0.0);
        send!((); ring, "setFillColor:", clear => *mut c_void);
        let accent = CGColorCreateGenericRGB(0.20, 0.55, 1.0, 1.0);
        send!((); ring, "setStrokeColor:", accent => *mut c_void);
        send!((); ring, "setLineWidth:", 2.5f64 => f64);
        send!((); ring, "setHidden:", true => bool);
        send!((); root, "addSublayer:", ring => Id);

        let arrow = send!(Id; class!("CAShapeLayer"), "layer");
        send!((); arrow, "setFrame:", Rect { x: 0.0, y: 0.0, w: OVERLAY_SIZE, h: OVERLAY_SIZE } => Rect);
        let path = CGPathCreateMutable();
        for (i, (u, v)) in ARROW.iter().enumerate() {
            let (x, y) = (c + u * ARROW_SCALE, c - v * ARROW_SCALE);
            if i == 0 { CGPathMoveToPoint(path, std::ptr::null(), x, y); } else { CGPathAddLineToPoint(path, std::ptr::null(), x, y); }
        }
        CGPathCloseSubpath(path);
        send!((); arrow, "setPath:", path => *mut c_void);
        CGPathRelease(path);
        send!((); arrow, "setFillColor:", accent => *mut c_void);
        let edge = CGColorCreateGenericRGB(1.0, 1.0, 1.0, 1.0);
        send!((); arrow, "setStrokeColor:", edge => *mut c_void);
        send!((); arrow, "setLineWidth:", 1.5f64 => f64);
        send!((); root, "addSublayer:", arrow => Id);
        CGColorRelease(clear);
        CGColorRelease(accent);
        CGColorRelease(edge);
        ring
    }

    /// The click's ring at `progress` (0.0 to 1.0: it grows and fades), or hidden. Implicit animations are off: the helper's own
    /// loop is the clock.
    unsafe fn draw_ring(ring: Id, progress: Option<f64>) {
        send!((); class!("CATransaction"), "begin");
        send!((); class!("CATransaction"), "setDisableActions:", true => bool);
        match progress {
            Some(t) => {
                let (c, r) = (OVERLAY_SIZE / 2.0, 6.0 + (RING_MAX - 6.0) * t);
                let path = CGPathCreateMutable();
                CGPathAddEllipseInRect(path, std::ptr::null(), Rect { x: c - r, y: c - r, w: 2.0 * r, h: 2.0 * r });
                send!((); ring, "setPath:", path => *mut c_void);
                CGPathRelease(path);
                send!((); ring, "setOpacity:", (1.0 - t) as f32 => f32);
                send!((); ring, "setHidden:", false => bool);
            }
            None => send!((); ring, "setHidden:", true => bool),
        }
        send!((); class!("CATransaction"), "commit");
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
            // before any window exists: background only, so no Dock icon, no menu bar, and never the active app (see the constant)
            let accepted = send!(bool; app, "setActivationPolicy:", HELPER_ACTIVATION_POLICY => isize);
            let read_back = send!(isize; app, "activationPolicy");
            if let Some(code) = policy_refusal(accepted, read_back) {
                eprintln!("deskhand indicator-helper: the activation policy is {read_back} (the set answered {accepted}), not background only ({HELPER_ACTIVATION_POLICY}): no pill is drawn");
                objc_autoreleasePoolPop(outer);
                return code;
            }
            send!((); app, "finishLaunching");
            let (sx, _sy, sw, main_h) = crate::displays::main_bounds();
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

            // the agent's pointer: its own panel, made the same way as the pill's (borderless, non-activating, click-through, on
            // every Space, never in Cmd-Tab), a square of OVERLAY_SIZE centred on the point it shows
            let osize = Rect { x: 0.0, y: 0.0, w: OVERLAY_SIZE, h: OVERLAY_SIZE };
            let overlay = send!(Id; send!(Id; class!("NSPanel"), "alloc"), "initWithContentRect:styleMask:backing:defer:", osize => Rect, 128usize => usize, 2usize => usize, false => bool);
            send!((); overlay, "setLevel:", 101isize => isize); // the pill's level: `is_pill` leaves it out of the hit test
            send!((); overlay, "setCollectionBehavior:", 1usize | 16 | 64 | 256 => usize);
            send!((); overlay, "setIgnoresMouseEvents:", true => bool);
            send!((); overlay, "setOpaque:", false => bool);
            send!((); overlay, "setHasShadow:", false => bool);
            send!((); overlay, "setHidesOnDeactivate:", false => bool);
            send!((); overlay, "setReleasedWhenClosed:", false => bool);
            send!((); overlay, "setBackgroundColor:", send!(Id; class!("NSColor"), "clearColor") => Id);
            send!((); overlay, "setAlphaValue:", 0.0f64 => f64);
            let oview = send!(Id; overlay, "contentView");
            send!((); oview, "setWantsLayer:", true => bool);
            let olayer = send!(Id; oview, "layer");
            let ring = pointer_layers(olayer);

            let mut agent = AgentPointer::default();
            let mut overlay_on = false;

            let (mut shown_text, mut alpha, mut on_screen) = (String::new(), 0.0f64, false);
            let mut closed = false;
            loop {
                let pool = objc_autoreleasePoolPush();
                let now = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
                loop {
                    match rx.try_recv() {
                        Ok(line) => match decode(&line) {
                            Some(Msg::Pointer { x, y, kind }) => agent.apply(x, y, kind, now),
                            Some(m) => pill.apply(m, now),
                            None => {}
                        },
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
                // the agent's pointer: where it is now, how opaque, and the click's ring
                match agent.frame(now) {
                    Some(f) => {
                        let (cx, cy) = to_cocoa(f.x.round() as i32, f.y.round() as i32, main_h);
                        let half = OVERLAY_SIZE / 2.0;
                        send!((); overlay, "setFrame:display:", Rect { x: cx - half, y: cy - half, w: OVERLAY_SIZE, h: OVERLAY_SIZE } => Rect, true => bool);
                        send!((); overlay, "setAlphaValue:", f.alpha => f64);
                        draw_ring(ring, f.ring);
                        if !overlay_on { send!((); overlay, "orderFrontRegardless"); overlay_on = true; }
                    }
                    None => if overlay_on { send!((); overlay, "orderOut:", std::ptr::null_mut::<c_void>() => Id); overlay_on = false; },
                }
                // the run loop: events for the panel, and the wait until the next pass (short while fading or gliding, longer while hidden)
                let wait = if agent.animating(now) { 0.016f64 } else if (alpha - target).abs() > f64::EPSILON { 0.03 } else if on_screen || overlay_on { 0.1 } else { 0.15 };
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
    fn the_helper_draws_only_when_it_is_background_only() {
        // NSApplicationActivationPolicyProhibited; accessory (1) let the system activate the helper when its first panel went up
        assert_eq!(HELPER_ACTIVATION_POLICY, 2);
        assert_eq!(policy_refusal(true, 2), None, "set and read back as prohibited: draw");
        assert_eq!(policy_refusal(false, 2), None, "macOS answers NO for prohibited yet applies it: the read-back decides");
        assert_eq!(policy_refusal(true, 1), Some(3), "accessory read back: could be activated");
        assert_eq!(policy_refusal(true, 0), Some(3), "regular read back");
        assert_eq!(policy_refusal(false, 0), Some(3));
    }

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

    /// Tests that set the helper's process id take turns (it is one global).
    pub(crate) static PID_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn pointer_lines_round_trip_through_encode_and_decode() {
        for kind in [PointerKind::Move, PointerKind::Click, PointerKind::DoubleClick, PointerKind::Drag, PointerKind::Scroll] {
            for (x, y) in [(0, 0), (10, 20), (-1440, 300), (500, -900)] {
                let line = encode(Activity::Pointer { app: "Notes", x, y, kind });
                assert_eq!(decode(&line), Some(Msg::Pointer { x, y, kind }), "{line:?}");
                assert!(!line.contains("Notes"), "the pointer line names no app: {line:?}");
                assert_eq!(line.matches('\n').count(), 1);
            }
        }
        assert_eq!(encode(Activity::Pointer { app: "a\nE ok", x: 1, y: 2, kind: PointerKind::Click }), "P 1 2 click\n");
    }

    #[test]
    fn a_malformed_pointer_line_is_ignored() {
        for junk in ["P", "P ", "P 1", "P 1 2", "P 1 2 tap", "P x 2 click", "P 1 y click", "P 1 2 click extra", "P  1 2 click",
            "P 1.5 2 click", "P 100001 2 click", "P 1 -100001 click", "P 99999999999 2 click", "p 1 2 click", "P 1 2 CLICK"] {
            assert_eq!(decode(junk), None, "{junk:?}");
        }
        assert_eq!(decode("P -100000 100000 move\r\n"), Some(Msg::Pointer { x: -100_000, y: 100_000, kind: PointerKind::Move }));
    }

    #[test]
    fn screen_points_convert_to_cocoa_coordinates_on_the_main_display() {
        // a 1440 x 900 main display: the top-left corner is Cocoa's (0, 900), the bottom-left Cocoa's origin
        assert_eq!(to_cocoa(0, 0, 900.0), (0.0, 900.0));
        assert_eq!(to_cocoa(0, 900, 900.0), (0.0, 0.0));
        assert_eq!(to_cocoa(100, 200, 900.0), (100.0, 700.0));
        // a display left of the main one: negative x in both; one above it: negative screen y is above the main display
        assert_eq!(to_cocoa(-1920, 100, 900.0), (-1920.0, 800.0));
        assert_eq!(to_cocoa(200, -300, 900.0), (200.0, 1200.0));
        // one below it
        assert_eq!(to_cocoa(10, 1000, 900.0), (10.0, -100.0));
    }

    #[test]
    fn the_pointer_fades_after_its_linger_and_glides_between_two_points() {
        let mut p = AgentPointer::default();
        assert_eq!(p.frame(0), None, "nothing before the first pointer action");
        p.apply(100, 100, PointerKind::Move, 1_000);
        let f = p.frame(1_000).unwrap();
        assert_eq!((f.x, f.y, f.alpha, f.ring), (100.0, 100.0, 1.0, None), "the first one appears at its point, it does not glide in");
        // the next one glides there from the last point, eased, and arrives after GLIDE_MS
        p.apply(300, 100, PointerKind::Click, 2_000);
        assert_eq!(p.frame(2_000).unwrap().x, 100.0);
        let mid = p.frame(2_000 + GLIDE_MS / 2).unwrap();
        assert!((mid.x - 200.0).abs() < 1e-9, "half way in time is half way along: {mid:?}");
        assert!(p.frame(2_000 + GLIDE_MS / 4).unwrap().x < 150.0, "eased: slow at first");
        assert_eq!(p.frame(2_000 + GLIDE_MS / 2).unwrap().ring, None, "the click's ring waits for the arrival");
        let arrived = p.frame(2_000 + GLIDE_MS).unwrap();
        assert_eq!((arrived.x, arrived.y), (300.0, 100.0));
        assert_eq!(arrived.ring, Some(0.0));
        assert!(p.frame(2_000 + GLIDE_MS + RING_MS / 2).unwrap().ring.is_some_and(|r| (r - 0.5).abs() < 1e-9));
        assert_eq!(p.frame(2_000 + GLIDE_MS + RING_MS).unwrap().ring, None, "the ring is a flash");
        // it stays for a second after it arrived, then fades
        let done = 2_000 + GLIDE_MS;
        assert_eq!(p.frame(done + POINTER_LINGER_MS).unwrap().alpha, 1.0);
        let fading = p.frame(done + POINTER_LINGER_MS + POINTER_FADE_MS / 2).unwrap().alpha;
        assert!(fading > 0.0 && fading < 1.0, "{fading}");
        assert!(p.animating(done + POINTER_LINGER_MS + 1));
        assert_eq!(p.frame(done + POINTER_LINGER_MS + POINTER_FADE_MS), None, "gone");
        assert!(!p.animating(done + POINTER_LINGER_MS + POINTER_FADE_MS));
        // once gone, the next one appears at its point again
        p.apply(5, 6, PointerKind::Scroll, 10_000);
        assert_eq!(p.frame(10_000).map(|f| (f.x, f.y)), Some((5.0, 6.0)));
    }

    #[test]
    fn a_drags_end_glides_only_once_its_start_is_reached() {
        let mut p = AgentPointer::default();
        p.apply(0, 0, PointerKind::Move, 0);
        // a drag's start and end arrive together
        p.apply(100, 0, PointerKind::Drag, 500);
        p.apply(100, 200, PointerKind::Drag, 500);
        assert_eq!(p.frame(500 + GLIDE_MS).map(|f| (f.x, f.y)), Some((100.0, 0.0)), "the start is reached first");
        assert_eq!(p.frame(500 + 2 * GLIDE_MS).map(|f| (f.x, f.y)), Some((100.0, 200.0)), "then the end");
        assert!(p.frame(500 + 2 * GLIDE_MS + POINTER_LINGER_MS).is_some(), "the linger counts from the last arrival");
        assert_eq!(p.frame(500 + 2 * GLIDE_MS + POINTER_LINGER_MS + POINTER_FADE_MS), None);
    }

    #[test]
    fn the_overlay_window_is_recognised_by_is_pill_and_is_not_a_window_in_the_way() {
        let _g = PID_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(!is_pill(0, PILL_LEVEL, OVERLAY_SIZE, OVERLAY_SIZE), "no helper started");
        HELPER_PID.store(778, Ordering::Relaxed);
        assert!(is_pill(778, PILL_LEVEL, OVERLAY_SIZE, OVERLAY_SIZE), "the pointer's panel is left out of the hit test");
        assert!(!is_pill(778, 0, OVERLAY_SIZE, OVERLAY_SIZE), "not at another level");
        assert!(!is_pill(778, PILL_LEVEL, OVERLAY_SIZE + 1.0, OVERLAY_SIZE + 1.0), "nor bigger");
        assert!(!is_pill(778, PILL_LEVEL, 200.0, 200.0));
        assert!(!is_pill(12345, PILL_LEVEL, OVERLAY_SIZE, OVERLAY_SIZE), "nor another process's");
        HELPER_PID.store(0, Ordering::Relaxed);
    }

    #[test]
    fn only_a_small_window_at_the_pills_level_of_the_started_helper_is_left_out() {
        let _g = PID_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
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
