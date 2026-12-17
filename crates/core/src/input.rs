//! Rules for sending input that every backend shares, written as pure functions so they are tested with
//! made-up time and made-up numbers instead of a real keyboard.
//!
//! - **Yield to the human.** Input from us must never be mixed into the person's own keystrokes (it would
//!   land in the wrong place or turn their shortcut into something else). Before synthetic input goes out
//!   the person must have been idle for at least `YIELD_IDLE_SECS`; we wait up to `YIELD_MAX_WAIT_MS` for
//!   that, then give up and send nothing (`user_active`).
//! - **Wait, then check, then send.** Whatever was read before a wait (it can be seconds) is not trusted
//!   after it: `yield_then_gate_then_send` runs the checks only once the person is idle, and sends what the
//!   checks handed over.
//! - **Stepping a value** (`increment` and `decrement` on a slider or stepper) by its smallest change,
//!   never past its limits.
use crate::{Chord, ErrorCode, Key, Named};
use std::time::{Duration, Instant};

/// How recently the person must have been idle before we send input.
pub const YIELD_IDLE_SECS: f64 = 0.35;
/// How long we wait for that before giving up with `user_active`.
pub const YIELD_MAX_WAIT_MS: u64 = 5000;
/// How often the idle time is looked at while waiting.
const YIELD_POLL: Duration = Duration::from_millis(50);

/// Whether input may go out now given how long the person has been idle. If the idle time cannot be read
/// we go ahead (nothing to compare with); the focus guard has the same rule.
pub fn idle_enough(idle: Option<f64>) -> bool {
    idle.is_none_or(|s| s >= YIELD_IDLE_SECS)
}

/// The waiting loop with its clock and its sleep handed in, so a test can run five seconds in no time.
/// `elapsed` is the time since the wait began.
pub fn yield_to_human_with(
    mut idle_secs: impl FnMut() -> Option<f64>,
    mut elapsed: impl FnMut() -> Duration,
    mut sleep: impl FnMut(Duration),
) -> Result<(), ErrorCode> {
    loop {
        if idle_enough(idle_secs()) { return Ok(()); }
        if elapsed() >= Duration::from_millis(YIELD_MAX_WAIT_MS) { return Err(ErrorCode::UserActive); }
        sleep(YIELD_POLL);
    }
}

/// Hold until the person has stopped using the keyboard and mouse (`idle_secs` reads how long that has
/// been), for at most `YIELD_MAX_WAIT_MS`; then `UserActive` and nothing is sent.
pub fn yield_to_human(idle_secs: impl FnMut() -> Option<f64>) -> Result<(), ErrorCode> {
    let start = Instant::now();
    yield_to_human_with(idle_secs, || start.elapsed(), std::thread::sleep)
}

/// The order every synthetic input keeps: wait for the person to be idle, then (only then) check that the
/// app is where input may go, then send. A refusal at any stage sends nothing and the later stages are not
/// run. What the gate hands over is what is sent.
pub fn yield_then_gate_then_send<R, T>(
    wait_for_idle: impl FnOnce() -> Result<(), ErrorCode>,
    gate: impl FnOnce() -> Result<R, ErrorCode>,
    send: impl FnOnce(R) -> Result<T, ErrorCode>,
) -> Result<T, ErrorCode> {
    wait_for_idle()?;
    let checked = gate()?;
    send(checked)
}

/// Chords that are not an app's own keys but the system's: they switch windows or open the Start menu, so
/// the keystrokes after them would go somewhere else. `cmd` (the Windows key, the Super key) is refused for
/// the same reason: it is the system's modifier (Win+R opens Run, Win+L locks the screen), never an app's
/// shortcut. Backends whose input has no target but the foreground window (Windows, X11) refuse these;
/// use `ctrl` for what macOS calls `cmd`.
pub fn is_system_chord(c: &Chord) -> bool {
    c.mods.cmd
        || (c.mods.alt && matches!(c.key, Key::Named(Named::Tab | Named::Escape)))
        || (c.mods.ctrl && matches!(c.key, Key::Named(Named::Escape)))
}

/// What may be pressed while a password field has the focus: only the keys that move or submit (Tab, Return,
/// Escape, the arrows, Home, End), with whatever modifiers. Everything else either puts something into the
/// field (a character, space, Backspace, Delete) or takes something out of it or puts it back (`ctrl+v`,
/// `ctrl+x`, `ctrl+z`, `ctrl+y`, `shift+Insert`): an agent must not edit a password, not even to blank it.
/// Every backend asks this before it sends a chord with a password in the focus.
pub fn password_safe_chord(c: &Chord) -> bool {
    matches!(c.key, Key::Named(Named::Return | Named::Tab | Named::Escape | Named::Left | Named::Right | Named::Up | Named::Down | Named::Home | Named::End))
}

/// The rule that makes synthetic key events safe where they have no target but the focused window (`SendInput`
/// on Windows, XTEST on X11): they go to whoever is in front, so the app must be the front app. If it is not,
/// or the front cannot be told, nothing is sent (`foreground_required`).
pub fn foreground_gate(app: &str, foreground: Option<&str>) -> Result<(), ErrorCode> {
    if foreground == Some(app) { Ok(()) } else { Err(ErrorCode::ForegroundRequired) }
}

/// What stepping a value came to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    /// Set the value to this.
    To(f64),
    /// Already at the limit in that direction: nothing to do.
    AtLimit,
    /// The control gave numbers that cannot be stepped (no positive step, NaN, limits the wrong way round).
    Unsteppable,
}

/// The value one smallest step up (`up`) or down from `value`, kept inside `min..=max`.
pub fn step_value(value: f64, min: f64, max: f64, step: f64, up: bool) -> Step {
    if [value, min, max, step].iter().any(|n| !n.is_finite()) || step <= 0.0 || min > max { return Step::Unsteppable; }
    let next = if up { (value + step).min(max) } else { (value - step).max(min) };
    // a value outside its own limits is pulled to the nearest one by the step, which is still a change
    if (next - value).abs() <= f64::EPSILON * value.abs().max(1.0) { Step::AtLimit } else { Step::To(next) }
}

/// Whether a value read back is the one asked for, allowing for the rounding a control may do to a float.
pub fn same_number(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn the_person_must_be_idle_before_we_send_input() {
        assert!(!idle_enough(Some(0.0)));
        assert!(!idle_enough(Some(0.34)));
        assert!(idle_enough(Some(0.35)));
        assert!(idle_enough(Some(30.0)));
        assert!(idle_enough(None), "unreadable idle time: nothing to compare with");
    }

    #[test]
    fn an_idle_person_is_not_waited_for() {
        let slept = Cell::new(0);
        assert_eq!(yield_to_human_with(|| Some(5.0), || Duration::ZERO, |_| slept.set(slept.get() + 1)), Ok(()));
        assert_eq!(slept.get(), 0);
    }

    #[test]
    fn a_busy_person_is_waited_for_and_then_input_may_go() {
        let now = Cell::new(Duration::ZERO);
        let reads = Cell::new(0);
        // busy for the first 6 looks (300 ms), idle on the 7th
        let r = yield_to_human_with(
            || { reads.set(reads.get() + 1); Some(if reads.get() <= 6 { 0.01 } else { 0.5 }) },
            || now.get(),
            |d| now.set(now.get() + d),
        );
        assert_eq!(r, Ok(()));
        assert_eq!(now.get(), Duration::from_millis(300));
    }

    #[test]
    fn a_person_who_never_stops_gets_user_active_after_the_whole_wait_and_not_before() {
        let now = Cell::new(Duration::ZERO);
        let r = yield_to_human_with(|| Some(0.0), || now.get(), |d| now.set(now.get() + d));
        assert_eq!(r, Err(ErrorCode::UserActive));
        assert_eq!(now.get(), Duration::from_millis(YIELD_MAX_WAIT_MS), "waited the full five seconds");
        // a person who stops with half a second left is not refused
        let now = Cell::new(Duration::ZERO);
        let r = yield_to_human_with(|| Some(if now.get() >= Duration::from_millis(4500) { 1.0 } else { 0.0 }), || now.get(), |d| now.set(now.get() + d));
        assert_eq!(r, Ok(()));
    }

    #[test]
    fn the_person_is_waited_for_before_anything_is_checked_or_sent() {
        let log = RefCell::new(vec![]);
        let run = |idle: Result<(), ErrorCode>, gate: Result<u8, ErrorCode>| {
            log.borrow_mut().clear();
            let r = yield_then_gate_then_send(
                || { log.borrow_mut().push("idle"); idle },
                || { log.borrow_mut().push("gate"); gate },
                |n| { log.borrow_mut().push("send"); Ok(n) },
            );
            (r, log.borrow().clone())
        };
        assert_eq!(run(Ok(()), Ok(7)), (Ok(7), vec!["idle", "gate", "send"]), "the order is wait, check, send");
        assert_eq!(run(Err(ErrorCode::UserActive), Ok(7)), (Err(ErrorCode::UserActive), vec!["idle"]), "a busy person: nothing is even checked");
        assert_eq!(run(Ok(()), Err(ErrorCode::ForegroundRequired)), (Err(ErrorCode::ForegroundRequired), vec!["idle", "gate"]), "a refused gate sends nothing");
    }

    #[test]
    fn only_moving_and_submitting_keys_may_be_pressed_with_a_password_in_the_focus() {
        let c = |s: &str| crate::parse_chord(s).unwrap();
        for ok in ["Tab", "shift+Tab", "Return", "Escape", "Left", "Right", "Up", "Down", "Home", "End", "ctrl+Left", "shift+End", "ctrl+Home", "cmd+Return"] {
            assert!(password_safe_chord(&c(ok)), "{ok}");
        }
        for bad in [
            "a", "A", "5", "space", "shift+a", "Backspace", "Delete", "ctrl+Backspace", "ctrl+Delete", "ctrl+v", "ctrl+x", "ctrl+c", "ctrl+z", "ctrl+y", "ctrl+shift+z",
            "cmd+v", "cmd+x", "cmd+z", "cmd+shift+z", "ctrl+a", "alt+a", "F2", "F5", "PageUp", "PageDown", "plus", "-", "é",
        ] {
            assert!(!password_safe_chord(&c(bad)), "{bad}");
        }
    }

    #[test]
    fn input_goes_to_the_foreground_app_or_nowhere() {
        assert_eq!(foreground_gate("notepad", Some("notepad")), Ok(()));
        assert_eq!(foreground_gate("notepad", Some("chrome")), Err(ErrorCode::ForegroundRequired));
        assert_eq!(foreground_gate("notepad", Some("Notepad")), Err(ErrorCode::ForegroundRequired), "names are exact");
        assert_eq!(foreground_gate("notepad", None), Err(ErrorCode::ForegroundRequired), "cannot tell who is in front: refuse");
        assert_eq!(foreground_gate("", None), Err(ErrorCode::ForegroundRequired));
    }

    #[test]
    fn the_system_key_and_window_switchers_are_system_chords() {
        let c = |s: &str| crate::parse_chord(s).unwrap();
        for s in ["cmd+a", "meta+r", "super+l", "cmd+shift+s", "alt+Tab", "alt+shift+Tab", "alt+Escape", "ctrl+Escape", "ctrl+shift+Escape", "cmd+Return"] {
            assert!(is_system_chord(&c(s)), "{s}");
        }
        for s in ["ctrl+a", "alt+F4", "alt+Left", "Escape", "Tab", "shift+Tab", "ctrl+Tab", "alt+space", "F5", "a"] {
            assert!(!is_system_chord(&c(s)), "{s}");
        }
    }

    #[test]
    fn a_step_moves_by_the_smallest_change_and_stops_at_the_limits() {
        assert_eq!(step_value(5.0, 0.0, 10.0, 1.0, true), Step::To(6.0));
        assert_eq!(step_value(5.0, 0.0, 10.0, 1.0, false), Step::To(4.0));
        assert_eq!(step_value(9.5, 0.0, 10.0, 1.0, true), Step::To(10.0), "clamped, still a change");
        assert_eq!(step_value(10.0, 0.0, 10.0, 1.0, true), Step::AtLimit);
        assert_eq!(step_value(0.0, 0.0, 10.0, 1.0, false), Step::AtLimit);
        assert_eq!(step_value(-5.0, 0.0, 10.0, 1.0, false), Step::To(0.0), "a value below its minimum is pulled to it");
        assert_eq!(step_value(0.1, 0.0, 1.0, 0.1, true), Step::To(0.2));
    }

    #[test]
    fn numbers_that_cannot_be_stepped_are_not_stepped() {
        for (v, lo, hi, s) in [(1.0, 0.0, 10.0, 0.0), (1.0, 0.0, 10.0, -1.0), (1.0, 10.0, 0.0, 1.0), (f64::NAN, 0.0, 10.0, 1.0), (1.0, 0.0, f64::INFINITY, 1.0), (1.0, 0.0, 10.0, f64::NAN)] {
            assert_eq!(step_value(v, lo, hi, s, true), Step::Unsteppable, "{v} {lo} {hi} {s}");
        }
    }

    #[test]
    fn read_back_numbers_compare_with_float_slack() {
        assert!(same_number(0.30000000000000004, 0.3));
        assert!(same_number(7.0, 7.0));
        assert!(!same_number(7.0, 7.001));
    }
}
