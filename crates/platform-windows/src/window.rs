//! Window management on Windows (R3.6): the top-level windows of an app and one write at a time to one of them. The
//! sequence around the write (wait for the person, check which window, read back, compare) is
//! `deskhand_core::apply_window`, shared with macOS and the fake and tested there; this file reads and writes through the
//! `Uia` trait, so it runs over the in-memory mock in tests and the conformance suite.
//!
//! What each operation is, and where UI Automation is not enough:
//! - `minimize`, `restore`: `WindowPattern.SetWindowVisualState`.
//! - `move`, `resize`: `TransformPattern.Move` and `Resize` (refused as `unsupported` where `CanMove` or `CanResize` is
//!   false, e.g. a maximized window).
//! - `close`: `WindowPattern.Close`, the same as the window's close button: never a key.
//! - `raise`: UI Automation has no raise, so it is `SetWindowPos(HWND_TOP, SWP_NOACTIVATE)` in `bus.rs` (z-order only: the
//!   window is not activated and no input is sent). It puts the window above other apps' windows too, which changes what
//!   the person sees, so it follows the foreground rule like a key chord does: the app must be in front, or
//!   `--foreground allow|ask` brings it forward for this one action (the engine does that, before this code runs).
//! - `fullscreen`, `exit_fullscreen`: Windows has no operating-system full-screen state (an app draws its own, usually on
//!   F11), and a maximize is not one, so both are `unsupported` rather than approximated.
//!
//! Restoring a window can make Windows give it the foreground. Nothing here asks for that, but if it happens the focus
//! watch (R5.2) counts it as a steal and says so in the result.
//!
//! Window ids are positions in `Uia::windows`, the same ones `read_tree` uses for the windows below the app, so closing or
//! raising a window can renumber the others; the engine tells windows apart by title before it acts.
use crate::model::{El, Uia, UiaPlatform};
use deskhand_core::{apply_window, child_id, parse_path, ErrorCode, Outcome, WindowInfo, WindowOp, WindowSystem};
use std::cell::Cell;
use std::time::Duration;

struct Win<'a, B: Uia> { uia: &'a B, app: &'a str }

impl<B: Uia> Win<'_, B> {
    /// The window at `id`: a position directly below the app, nothing deeper, so a window write can never be a write to
    /// some other element.
    fn element(&self, id: &str) -> Result<El, ErrorCode> {
        let path = parse_path(id).filter(|p| p.len() == 1).ok_or(ErrorCode::InvalidInput)?;
        self.uia.windows(self.app)?.into_iter().nth(path[0]).ok_or(ErrorCode::NotFound)
    }
}

impl<B: Uia> WindowSystem for Win<'_, B> {
    fn windows(&self) -> Result<Vec<WindowInfo>, ErrorCode> {
        // An app with no window left is an empty list here, not an error: a close of its last window must read back as done.
        // (`list_windows` below says `not_found` for an app that is not running at all.)
        let els = self.uia.windows(self.app)?;
        let mut out = Vec::with_capacity(els.len());
        for (i, el) in els.iter().enumerate() {
            let facts = self.uia.window_facts(el).unwrap_or_default();
            let mut w = WindowInfo::new(child_id("", i), self.uia.name(el).unwrap_or_default());
            // Windows parks a minimized window far off screen: a position that says nothing is left out
            w.bounds = if facts.minimized { None } else { self.uia.bounds(el) };
            w.minimized = facts.minimized;
            // the element key is the window's runtime id (its HWND): it stays with the window while the list reorders
            w.handle = Some(el.clone());
            w.main = facts.top && !facts.minimized;
            w.focused = facts.foreground;
            w.on_screen = !facts.minimized && self.uia.is_offscreen(el) != Some(true);
            out.push(w);
        }
        Ok(out)
    }

    fn write(&self, id: &str, op: &WindowOp) -> Result<(), ErrorCode> {
        // Fullscreen is refused before anything is looked up: there is no such thing to ask for.
        if matches!(op, WindowOp::Fullscreen | WindowOp::ExitFullscreen) { return Err(ErrorCode::Unsupported); }
        let el = self.element(id)?;
        let facts = self.uia.window_facts(&el).ok_or(ErrorCode::Unsupported)?;
        match op {
            // checked here, after the wait for the person and the window checks and right before the write, and not
            // trusted from before the wait: the foreground can change while deskhand waits
            WindowOp::Raise if self.uia.foreground().as_deref() != Some(self.app) => return Err(ErrorCode::ForegroundRequired),
            WindowOp::Move { .. } if !facts.can_move => return Err(ErrorCode::Unsupported),
            WindowOp::Resize { .. } if !facts.can_resize => return Err(ErrorCode::Unsupported),
            WindowOp::Minimize if !facts.can_minimize => return Err(ErrorCode::Unsupported),
            _ => {}
        }
        self.uia.window_write(&el, op)
    }

    fn pause(&self, ms: u64) { self.uia.sleep(Duration::from_millis(ms)); }
}

impl<B: Uia + 'static> UiaPlatform<B> {
    /// The windows of `app`, as `list_windows` reports them.
    pub(crate) fn list_windows(&self, app: &str) -> Result<Vec<WindowInfo>, ErrorCode> {
        let list = Win { uia: &*self.uia, app }.windows()?;
        // an app that is not running has no windows either; an app that is running with none hidden away lists as empty
        if list.is_empty() && !self.uia.app_names()?.iter().any(|n| n == app) { return Err(ErrorCode::NotFound); }
        Ok(list)
    }

    /// One window operation. The person's keyboard and mouse come first: every operation changes what is on their screen.
    pub(crate) fn manage_window(&self, app: &str, id: &str, title: Option<&str>, op: &WindowOp) -> Result<Outcome, ErrorCode> {
        let waited = Cell::new(Duration::ZERO);
        let wait = || deskhand_core::yield_to_human_with(|| self.uia.idle_secs(), || waited.get(), |d| { self.uia.sleep(d); waited.set(waited.get() + d); });
        apply_window(&Win { uia: &*self.uia, app }, id, title, op, wait)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::mock::{Item, Mock};
    use crate::roles::{BUTTON, WINDOW};
    use deskhand_core::{Action, Bounds, CapResult, Capability, Foreground, Platform};

    fn win(name: &str, x: i32, y: i32) -> Item { Item { name: name.into(), control: WINDOW, rect: Some(Bounds::new(x, y, 800, 600)), children: vec![], ..Item::default() } }

    /// Notepad with two windows (items 0 and 1, 0 on top) and Calc with one (item 3), Notepad in front, the person away.
    fn desk() -> UiaPlatform<Mock> {
        let items = vec![
            win("Draft", 10, 20), win("Notes", 100, 120),
            Item { name: "OK".into(), control: BUTTON, ..Item::default() },
            win("Sum", 0, 0),
        ];
        let m = Mock::new(items, vec![("notepad".into(), vec![0, 1]), ("calc".into(), vec![3])]);
        *m.foreground.lock().unwrap() = Some("notepad".into());
        m.windows_by_app.lock().unwrap().extend([("notepad".to_string(), 1), ("calc".to_string(), 2)]);
        UiaPlatform::new(m)
    }

    fn listed(p: &UiaPlatform<Mock>, app: &str) -> Vec<WindowInfo> {
        match p.capability(&Capability::Windows { app: app.into() }).unwrap() { CapResult::Windows { windows } => windows, other => panic!("{other:?}") }
    }
    fn op(p: &UiaPlatform<Mock>, app: &str, id: &str, op: WindowOp) -> Result<Outcome, ErrorCode> { p.act(app, &Action::Window { id: id.into(), title: None, op }) }
    fn writes(p: &UiaPlatform<Mock>) -> usize { p.uia.window_writes.lock().unwrap().len() }

    #[test]
    fn windows_are_listed_with_their_place_and_state_and_an_unknown_app_is_not_found() {
        let p = desk();
        let w = listed(&p, "notepad");
        assert_eq!(w.iter().map(|w| (w.id.as_str(), w.title.as_str())).collect::<Vec<_>>(), [("0", "Draft"), ("1", "Notes")]);
        assert_eq!(w[0].bounds, Some(Bounds::new(10, 20, 800, 600)));
        assert!(w[0].main && w[0].focused && !w[0].minimized && !w[0].fullscreen && w[0].on_screen, "the top window of the app in front: {:?}", w[0]);
        assert!(!w[1].main && !w[1].focused, "{:?}", w[1]);
        assert_eq!(p.capability(&Capability::Windows { app: "nosuchapp".into() }).unwrap_err(), ErrorCode::NotFound);
        assert!(listed(&p, "calc")[0].main && !listed(&p, "calc")[0].focused, "calc has a top window but is not in front");
    }

    #[test]
    fn move_resize_minimize_restore_and_close_are_written_and_read_back() {
        let p = desk();
        let o = op(&p, "notepad", "1", WindowOp::Move { x: 40, y: 60 }).unwrap();
        assert!(o.verified, "{}", o.summary);
        assert_eq!(listed(&p, "notepad")[1].bounds.map(|b| (b.x, b.y)), Some((40, 60)));
        assert!(op(&p, "notepad", "1", WindowOp::Resize { w: 300, h: 200 }).unwrap().verified);
        assert_eq!(listed(&p, "notepad")[1].bounds.map(|b| (b.w, b.h)), Some((300, 200)));
        assert!(op(&p, "notepad", "1", WindowOp::Minimize).unwrap().verified);
        let w = &listed(&p, "notepad")[1];
        assert!(w.minimized && !w.on_screen && w.bounds.is_none() && !w.main, "a minimized window has no place and is not on screen: {w:?}");
        assert_eq!(op(&p, "notepad", "1", WindowOp::Move { x: 1, y: 1 }).unwrap_err(), ErrorCode::Conflict, "a move of a minimized window is refused before anything is written");
        assert!(op(&p, "notepad", "1", WindowOp::Restore).unwrap().verified);
        assert!(!listed(&p, "notepad")[1].minimized);
        assert!(op(&p, "notepad", "1", WindowOp::Close).unwrap().verified);
        assert_eq!(listed(&p, "notepad").len(), 1, "the closed window is gone");
        assert_eq!(listed(&p, "calc").len(), 1, "another app's windows are untouched");
    }

    /// Two windows of one app that carry the same title (two untitled documents), in a list that is in z-order like Windows'.
    fn twins() -> UiaPlatform<Mock> {
        let items = vec![win("Untitled", 10, 20), win("Untitled", 100, 120), win("Other", 200, 220)];
        let m = Mock::new(items, vec![("editor".into(), vec![0, 1, 2])]);
        *m.foreground.lock().unwrap() = Some("editor".into());
        m.z_moves.store(true, std::sync::atomic::Ordering::SeqCst);
        UiaPlatform::new(m)
    }
    /// The item index behind the window listed at `id`: the order of writes says which window a write reached.
    fn written_to(p: &UiaPlatform<Mock>) -> Vec<usize> { p.uia.window_writes.lock().unwrap().iter().map(|(i, _)| *i).collect() }

    #[test]
    fn minimize_and_restore_are_read_back_from_the_same_window_when_the_z_order_moves_the_others() {
        let p = twins();
        // minimizing the top window sends it to the bottom: position 0 is now the other "Untitled", which is not minimized
        let o = op(&p, "editor", "0", WindowOp::Minimize).unwrap_or_else(|e| panic!("minimize read back from another window: {e:?}"));
        assert!(o.verified, "{}", o.summary);
        let w = listed(&p, "editor");
        assert_eq!(w.iter().filter(|w| w.minimized).count(), 1, "{w:?}");
        let at = w.iter().position(|w| w.minimized).unwrap().to_string();
        // restoring brings it back to the top, so the window that was at position 0 moves down
        let o = op(&p, "editor", &at, WindowOp::Restore).unwrap_or_else(|e| panic!("restore read back from another window: {e:?}"));
        assert!(o.verified, "{}", o.summary);
        assert!(listed(&p, "editor").iter().all(|w| !w.minimized));
        assert_eq!(written_to(&p), [0, 0], "both writes reached the window that was meant, and no other");
    }

    #[test]
    fn a_minimize_that_the_app_ignores_is_still_verify_failed_even_with_twins() {
        let p = twins();
        p.uia.ignore_window_writes.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(op(&p, "editor", "0", WindowOp::Minimize).unwrap_err(), ErrorCode::VerifyFailed);
        // and an un-minimized twin must not stand in for a window that did not minimize: nothing is minimized anywhere
        assert!(listed(&p, "editor").iter().all(|w| !w.minimized));
    }

    #[test]
    fn move_and_resize_still_verify_after_the_z_order_has_moved() {
        let p = twins();
        assert!(op(&p, "editor", "0", WindowOp::Minimize).unwrap().verified);
        // the other twin is now at the top of the list; it is the one moved and resized
        let top = listed(&p, "editor")[0].clone();
        assert!(!top.minimized && top.title == "Untitled");
        let o = op(&p, "editor", "0", WindowOp::Move { x: 40, y: 60 }).unwrap();
        assert!(o.verified, "{}", o.summary);
        let o = op(&p, "editor", "0", WindowOp::Resize { w: 300, h: 200 }).unwrap();
        assert!(o.verified, "{}", o.summary);
        let w = &listed(&p, "editor")[0];
        assert_eq!((w.bounds.map(|b| (b.x, b.y, b.w, b.h)), w.minimized), (Some((40, 60, 300, 200)), false));
    }

    #[test]
    fn a_close_that_leaves_the_window_open_behind_a_save_prompt_is_not_verified() {
        let p = twins();
        p.uia.close_prompts.store(true, std::sync::atomic::Ordering::SeqCst);
        // the window is still there, but its title and place are not what they were when it was listed
        let e = op(&p, "editor", "2", WindowOp::Close).unwrap_err();
        assert_eq!(e, ErrorCode::VerifyFailed, "a window that is still open is not closed");
        let w = listed(&p, "editor");
        assert_eq!(w.len(), 3, "nothing was closed: {w:?}");
    }

    #[test]
    fn a_close_of_one_twin_is_verified_when_that_window_is_gone_and_not_when_only_a_look_alike_is() {
        let p = twins();
        let o = op(&p, "editor", "0", WindowOp::Close).unwrap();
        assert!(o.verified, "{}", o.summary);
        assert_eq!(listed(&p, "editor").len(), 2);
        // a look-alike that is still open does not count for the window that was asked to close
        let p = twins();
        p.uia.ignore_window_writes.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(op(&p, "editor", "1", WindowOp::Close).unwrap_err(), ErrorCode::VerifyFailed);
    }

    #[test]
    fn a_raise_needs_the_app_in_front_and_writes_nothing_when_it_is_not() {
        let p = desk();
        // calc is not in front: nothing is written, and the dry run's own question says why
        assert_eq!(p.foreground("calc", &Action::Window { id: "0".into(), title: None, op: WindowOp::Raise }), Foreground::NotInFront);
        assert_eq!(op(&p, "calc", "0", WindowOp::Raise).unwrap_err(), ErrorCode::ForegroundRequired);
        assert_eq!(writes(&p), 0);
        // notepad is in front: its second window comes to the top of its z-order, read back
        assert_eq!(p.foreground("notepad", &Action::Window { id: "1".into(), title: None, op: WindowOp::Raise }), Foreground::InFront);
        let o = op(&p, "notepad", "1", WindowOp::Raise).unwrap();
        assert!(o.verified, "{}", o.summary);
        assert_eq!(p.uia.top_window.lock().unwrap().get("notepad"), Some(&1));
        // every other operation needs no front
        assert_eq!(p.foreground("calc", &Action::Window { id: "0".into(), title: None, op: WindowOp::Move { x: 1, y: 1 } }), Foreground::NotNeeded);
        assert!(op(&p, "calc", "0", WindowOp::Move { x: 5, y: 5 }).unwrap().verified);
    }

    #[test]
    fn closing_the_last_window_of_an_app_reads_back_as_done() {
        let p = desk();
        assert!(op(&p, "calc", "0", WindowOp::Close).unwrap().verified, "an app with no window left lists as empty, not as an error");
        assert!(listed(&p, "calc").is_empty());
    }

    #[test]
    fn full_screen_is_unsupported_and_nothing_is_written() {
        let p = desk();
        assert_eq!(op(&p, "notepad", "0", WindowOp::Fullscreen).unwrap_err(), ErrorCode::Unsupported);
        // a window that is not in full screen has nothing to exit: no write either
        assert!(op(&p, "notepad", "0", WindowOp::ExitFullscreen).unwrap().summary.contains("not in full screen"));
        assert_eq!(writes(&p), 0, "no write reached UI Automation");
    }

    #[test]
    fn a_window_that_cannot_be_moved_or_resized_is_unsupported_with_nothing_written() {
        let p = desk();
        p.uia.items.lock().unwrap()[0].fixed = true; // maximized: CanMove and CanResize are false
        assert_eq!(op(&p, "notepad", "0", WindowOp::Move { x: 1, y: 1 }).unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(op(&p, "notepad", "0", WindowOp::Resize { w: 100, h: 100 }).unwrap_err(), ErrorCode::Unsupported);
        assert_eq!(writes(&p), 0);
    }

    #[test]
    fn a_change_the_app_ignores_is_verify_failed_not_success() {
        let p = desk();
        p.uia.ignore_window_writes.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(op(&p, "notepad", "1", WindowOp::Resize { w: 300, h: 200 }).unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(op(&p, "notepad", "1", WindowOp::Close).unwrap_err(), ErrorCode::VerifyFailed, "a window that stays open did not close");
        assert_eq!(listed(&p, "notepad").len(), 2);
    }

    #[test]
    fn nothing_is_written_while_the_person_uses_the_keyboard_or_mouse() {
        let p = desk();
        *p.uia.idle.lock().unwrap() = Some(0.0);
        assert_eq!(op(&p, "notepad", "0", WindowOp::Minimize).unwrap_err(), ErrorCode::UserActive);
        assert_eq!(writes(&p), 0);
    }

    #[test]
    fn an_id_below_the_app_root_or_beyond_the_list_is_never_written_to() {
        let p = desk();
        assert_eq!(op(&p, "notepad", "0.0", WindowOp::Minimize).unwrap_err(), ErrorCode::NotFound, "a nested id is not a window id: the list has no such window");
        assert_eq!(op(&p, "notepad", "9", WindowOp::Minimize).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(op(&p, "notepad", "x", WindowOp::Minimize).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(writes(&p), 0);
    }
}
