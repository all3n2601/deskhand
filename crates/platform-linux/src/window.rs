//! Window management on Linux X11 (R3.6): the windows of an app and one write at a time to one of them. The sequence
//! around the write (wait for the person, check which window, read back, compare) is `deskhand_core::apply_window`,
//! shared with macOS and the fake and tested there; this file reads and writes through the `A11y` trait, so it runs over
//! the in-memory mock in tests and the conformance suite, and over the real X server in `bus.rs`.
//!
//! The windows come from the window manager, not the accessibility tree: the X windows (`_NET_CLIENT_LIST`) whose
//! `_NET_WM_PID` is the process behind the app's accessibility connection, ordered by X window id. An X window has no link to
//! its accessible frame that AT-SPI gives, so each is matched to the app's top-level accessible by title (R7.6): a title that
//! one X window and one top-level accessible carry gives the window that accessible's id, the id it has in `read_tree`, so a
//! window lease judges an element by the window it is really in. A window that cannot be matched so (no accessible with its
//! title, or two windows or two accessibles with it) is listed as `xN` (N its place in the window manager's list): an id no
//! element id lies under, so a window lease on it covers no element, and a window operation still reaches it. An app whose
//! windows belong to another process than its accessibility connection (some sandboxed or launcher-started apps) lists none.
//!
//! Every operation is the EWMH request an application sends the window manager, which decides (see `x11.rs`):
//! `_NET_MOVERESIZE_WINDOW` (move, resize), `WM_CHANGE_STATE` (minimize), a map of the window (restore),
//! `_NET_CLOSE_WINDOW` (close, the same as the window's close button: never a key), `_NET_WM_STATE` (full screen) and
//! `_NET_RESTACK_WINDOW` (raise). None is `_NET_ACTIVE_WINDOW`, so none asks for the keyboard focus.
//!
//! A raise puts the window above other apps' windows too, which changes what the person sees, so it follows the foreground
//! rule like a key chord does: the app must be in front, or `--foreground allow|ask` brings it forward for this one action
//! (the engine does that before this code runs). Restoring a window can make the window manager focus it; if it does, the
//! focus watch (R5.2) counts it as a steal and says so in the result.
//!
//! Wayland: `unsupported`, on purpose, with the reason in the error detail (`session_refusal_detail`): a Wayland client can
//! neither list nor move other clients' windows, so there is nothing to attempt.
use crate::input::Session;
use crate::model::{A11y, AtspiPlatform, XWindow};
use deskhand_core::{apply_window, child_id, ErrorCode, Outcome, WindowInfo, WindowOp, WindowSystem};
use std::time::Duration;

/// `seen`: the X window each id named, with its title, in the last `windows()` (the listing `apply` checks the window against), so the
/// write goes to that X window and not to whichever one is at the same place in the list by the time of the write.
struct XWin<'a, B: A11y + 'static> { p: &'a AtspiPlatform<B>, app: &'a str, pid: u32, seen: std::cell::RefCell<Vec<(String, u32, String)>> }

impl<B: A11y + 'static> XWin<'_, B> {
    fn x_windows(&self) -> Result<Vec<XWindow>, ErrorCode> { self.p.a11y.x_windows(self.pid) }

    /// The window manager's windows of the app, each with the id it is listed under (see the module note).
    fn listed(&self) -> Result<Vec<(String, XWindow)>, ErrorCode> {
        let xs = self.x_windows()?;
        // the names of the app's top-level accessibles, by position: what `read_tree` numbers `0`, `1`, ...
        let tops: Vec<Option<String>> = match self.p.app_root(self.app) {
            Ok(root) => self.p.a11y.children(&root).unwrap_or_default().iter().map(|c| self.p.a11y.name(c)).collect(),
            Err(_) => vec![],
        };
        Ok(xs.iter().enumerate().map(|(i, x)| (tree_id(&x.title, &xs, &tops).unwrap_or_else(|| format!("x{i}")), x.clone())).collect())
    }
}

/// The `read_tree` id of the one top-level accessible that carries `title`, when exactly one X window and exactly one accessible
/// carry it (an empty title never matches).
fn tree_id(title: &str, xs: &[XWindow], tops: &[Option<String>]) -> Option<String> {
    if title.is_empty() || xs.iter().filter(|x| x.title == title).count() != 1 { return None; }
    let mut at = tops.iter().enumerate().filter(|(_, n)| n.as_deref() == Some(title)).map(|(i, _)| i);
    match (at.next(), at.next()) { (Some(i), None) => Some(child_id("", i)), _ => None }
}

impl<B: A11y + 'static> WindowSystem for XWin<'_, B> {
    fn windows(&self) -> Result<Vec<WindowInfo>, ErrorCode> {
        let listed = self.listed()?;
        *self.seen.borrow_mut() = listed.iter().map(|(id, x)| (id.clone(), x.id, x.title.clone())).collect();
        Ok(listed.into_iter().map(|(id, x)| {
            let mut w = WindowInfo::new(id, x.title);
            w.bounds = x.bounds;
            w.minimized = x.minimized;
            w.fullscreen = x.fullscreen;
            w.main = x.on_top && !x.minimized;
            w.focused = x.active;
            w.on_screen = !x.minimized;
            w
        }).collect())
    }

    fn write(&self, id: &str, op: &WindowOp) -> Result<(), ErrorCode> { self.write_to(id, None, op) }

    fn write_checked(&self, id: &str, title: &str, op: &WindowOp) -> Result<(), ErrorCode> { self.write_to(id, Some(title), op) }

    fn pause(&self, ms: u64) { self.p.a11y.sleep(Duration::from_millis(ms)); }
}

/// The X window to write to. `apply` read the windows and checked the title, then this reads them again: an `xN` id is a place in the
/// window manager's list, so a window that closed in between moves the others up, and the write would land on a neighbour (one with the
/// same title too: duplicate titles are exactly what makes a window `xN`). So with a title given, the write goes to the X window that
/// listing (`seen`) named under `id`, provided it carried `title` then and is still one of the app's windows now, with that title;
/// `NotFound` when it is gone, `Conflict` when its title changed. With no earlier listing (a bare `write`), the window listed under `id`
/// now, which must carry `title` when one is given.
fn pick(listed: Vec<(String, XWindow)>, seen: &[(String, u32, String)], id: &str, title: Option<&str>) -> Result<u32, ErrorCode> {
    if let Some(t) = title {
        if let Some((_, xid, was)) = seen.iter().find(|(s, _, _)| s == id) {
            if was != t { return Err(ErrorCode::Conflict); }
            let (_, now) = listed.into_iter().find(|(_, x)| x.id == *xid).ok_or(ErrorCode::NotFound)?;
            return if now.title == t { Ok(*xid) } else { Err(ErrorCode::Conflict) };
        }
    }
    let (_, x) = listed.into_iter().find(|(listed, _)| listed == id).ok_or(ErrorCode::NotFound)?;
    if title.is_some_and(|t| t != x.title) { return Err(ErrorCode::Conflict); }
    Ok(x.id)
}

impl<B: A11y + 'static> XWin<'_, B> {
    fn write_to(&self, id: &str, title: Option<&str>, op: &WindowOp) -> Result<(), ErrorCode> {
        // only a window the app's list names: a window write can never be a write to anything else
        let window = pick(self.listed()?, &self.seen.borrow(), id, title)?;
        // checked here, after the wait for the person and the window checks and right before the write, and not trusted from
        // before the wait: the front can change while deskhand waits
        if matches!(op, WindowOp::Raise) && self.p.front_app().as_deref() != Some(self.app) { return Err(ErrorCode::ForegroundRequired); }
        self.p.a11y.x_window_write(window, op)
    }
}

impl<B: A11y + 'static> AtspiPlatform<B> {
    /// The app in front, by the same question `frontmost` asks, without the focus watch's bookkeeping.
    fn front_app(&self) -> Option<String> { deskhand_core::Platform::frontmost(self) }

    /// The app's process, found through its accessibility connection. `NotFound`: no such app; `Unsupported`: nothing can be
    /// asked of the windows of any app in this session (Wayland, or no display session), whichever app it is.
    pub(crate) fn window_pid(&self, app: &str) -> Result<u32, ErrorCode> {
        if self.a11y.session() != Session::X11 { return Err(ErrorCode::Unsupported); }
        let root = self.app_root(app)?;
        self.a11y.app_pid(&root).ok_or(ErrorCode::Unavailable)
    }

    /// The windows of `app`, as `list_windows` reports them.
    pub(crate) fn list_windows(&self, app: &str) -> Result<Vec<WindowInfo>, ErrorCode> {
        XWin { p: self, app, pid: self.window_pid(app)?, seen: Default::default() }.windows()
    }

    /// One window operation. The person's keyboard and mouse come first: every operation changes what is on their screen.
    pub(crate) fn manage_window(&self, app: &str, id: &str, title: Option<&str>, op: &WindowOp) -> Result<Outcome, ErrorCode> {
        let sys = XWin { p: self, app, pid: self.window_pid(app)?, seen: Default::default() };
        apply_window(&sys, id, title, op, || self.wait_for_human())
    }

    /// Whether `action` is a raise, which needs its app in front (X11 only: elsewhere nothing is attempted at all).
    pub(crate) fn window_foreground(&self, app: &str, action: &deskhand_core::Action) -> Option<deskhand_core::Foreground> {
        use deskhand_core::{Action, Foreground};
        if !matches!(action, Action::Window { op: WindowOp::Raise, .. }) { return None; }
        Some(match self.front_app() {
            Some(f) if f == app => Foreground::InFront,
            Some(_) => Foreground::NotInFront,
            None => Foreground::Unknown,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::mock::{bits, Item, Mock};
    use crate::roles::{STATE_ACTIVE, STATE_SHOWING};
    use deskhand_core::{Action, Bounds, CapResult, Capability, Foreground, Platform};

    const GEDIT: u32 = 0x10;
    const GEDIT2: u32 = 0x11;
    const CALC: u32 = 0x20;

    fn app(name: &str, pid: u32, kid: usize) -> Item { Item { name: name.into(), role: "application".into(), children: vec![kid], pid: Some(pid), ..Default::default() } }
    fn frame(name: &str, x_window: u32) -> Item { Item { name: name.into(), role: "frame".into(), states: bits(&[STATE_SHOWING, STATE_ACTIVE]), x_window: Some(x_window), ..Default::default() } }

    /// Gedit (pid 7, two windows) and Calc (pid 8, one), Gedit in front, the person away, on the given session.
    fn desk(session: Session) -> AtspiPlatform<Mock> {
        let mut items = vec![app("Gedit", 7, 1), frame("Draft", GEDIT), app("Calc", 8, 3), frame("Sum", CALC), frame("Notes", GEDIT2)];
        items[0].children.push(4);
        let mut m = Mock::new(items, vec![0, 2]);
        m.session = session;
        m.x.name_window(GEDIT, "Gedit");
        m.x.name_window(CALC, "Calc");
        m.x.set_active(GEDIT);
        m.x.add_window(CALC, 8, "Sum", Bounds::new(300, 300, 400, 300));
        m.x.add_window(GEDIT, 7, "Draft", Bounds::new(10, 20, 800, 600));
        m.x.add_window(GEDIT2, 7, "Notes", Bounds::new(100, 120, 640, 480));
        AtspiPlatform::new(m)
    }

    fn listed(p: &AtspiPlatform<Mock>, app: &str) -> Vec<WindowInfo> {
        match p.capability(&Capability::Windows { app: app.into() }).unwrap() { CapResult::Windows { windows } => windows, other => panic!("{other:?}") }
    }
    fn op(p: &AtspiPlatform<Mock>, app: &str, id: &str, op: WindowOp) -> Result<Outcome, ErrorCode> { p.act(app, &Action::Window { id: id.into(), title: None, op }) }
    fn writes(p: &AtspiPlatform<Mock>) -> usize { p.a11y.x.window_writes.lock().unwrap().len() }

    #[test]
    fn windows_come_from_the_window_manager_by_the_apps_process_in_a_stable_order() {
        let p = desk(Session::X11);
        let w = listed(&p, "Gedit");
        assert_eq!(w.iter().map(|w| (w.id.as_str(), w.title.as_str())).collect::<Vec<_>>(), [("0", "Draft"), ("1", "Notes")], "ordered by X window id, only Gedit's");
        assert_eq!(w[0].bounds, Some(Bounds::new(10, 20, 800, 600)));
        assert!(w[0].focused && !w[1].focused, "the active window is the one named by _NET_ACTIVE_WINDOW");
        assert!(!w[0].main && w[1].main, "the last of the app's windows in the stacking order is the top one (Notes was added last)");
        assert_eq!(listed(&p, "Calc").len(), 1);
        assert_eq!(p.capability(&Capability::Windows { app: "Nope".into() }).unwrap_err(), ErrorCode::NotFound);
    }

    /// The bytes of standard base64 text (no padding expected inside), for reading a PNG header in a test.
    fn unbase64(t: &str) -> Vec<u8> {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let v: Vec<u32> = t.bytes().take_while(|b| *b != b'=').map(|b| T.iter().position(|c| *c == b).unwrap() as u32).collect();
        v.chunks(4).flat_map(|c| { let n = c.iter().enumerate().fold(0u32, |a, (i, x)| a | (x << (18 - 6 * i))); [(n >> 16) as u8, (n >> 8) as u8, n as u8].into_iter().take(c.len() - 1) }).collect()
    }

    /// R2.5: `screenshot` pictures the app's active window (by its X window id, so `capture` can paint over what lies above
    /// it), else its top one, at the window's place, one pixel to a point; nothing is written to any window. Wayland and an
    /// unknown app are refused before anything is read.
    #[test]
    fn a_screenshot_is_of_the_apps_own_window_by_its_x_id_at_its_place() {
        let p = desk(Session::X11);
        let CapResult::Image(i) = p.capability(&Capability::Screenshot { app: "Gedit".into(), max_side: None }).unwrap() else { panic!("an image") };
        assert_eq!((i.width_px, i.height_px, i.origin_x, i.origin_y, i.width_pt, i.height_pt, i.scale), (800, 600, 10.0, 20.0, 800.0, 600.0, 1.0));
        assert_eq!(i.title, "Draft", "the active window");
        assert_eq!(*p.a11y.captured.lock().unwrap(), vec![(GEDIT, Bounds::new(10, 20, 800, 600))]);
        // Calc is not active: its only window is its top one
        let CapResult::Image(i) = p.capability(&Capability::Screenshot { app: "Calc".into(), max_side: Some(200) }).unwrap() else { panic!("an image") };
        assert_eq!((i.width_px, i.height_px, i.title.as_str()), (200, 150, "Sum"), "shrunk to max_side, proportions kept");
        assert!((i.scale - 0.5).abs() < 1e-9, "pixels per point after the shrink: {}", i.scale);
        assert_eq!(p.a11y.captured.lock().unwrap().last(), Some(&(CALC, Bounds::new(300, 300, 400, 300))));
        // the picture is a PNG of that size
        let png = unbase64(&i.png_b64[..32]);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!((u32::from_be_bytes(png[16..20].try_into().unwrap()), u32::from_be_bytes(png[20..24].try_into().unwrap())), (200, 150));
        assert_eq!(writes(&p), 0, "nothing was sent to any window");
        assert_eq!(p.capability(&Capability::Screenshot { app: "Nope".into(), max_side: None }).unwrap_err(), ErrorCode::NotFound);
        let w = desk(Session::Wayland);
        assert_eq!(w.capability(&Capability::Screenshot { app: "Gedit".into(), max_side: None }).unwrap_err(), ErrorCode::Unsupported);
        assert!(w.a11y.captured.lock().unwrap().is_empty());
    }

    /// An X11 refusal (here: a compositing manager) reaches `ocr` with its reason, and nothing is pictured.
    #[test]
    fn an_x11_capture_refusal_says_why_in_ocr() {
        let p = desk(Session::X11);
        *p.a11y.capture_refusal.lock().unwrap() = Some(crate::x11::COMPOSITING.to_string());
        let ocr = deskhand_core::Platform::pixel_provider(&p).expect("a reader");
        assert_eq!(ocr.read_region("Gedit").unwrap_err(), ErrorCode::Unsupported);
        assert!(ocr.failure_detail().is_some_and(|d| d.contains("compositing manager")), "{:?}", ocr.failure_detail());
        assert_eq!(p.capability(&Capability::Screenshot { app: "Gedit".into(), max_side: None }).unwrap_err(), ErrorCode::Unsupported);
        assert!(p.a11y.captured.lock().unwrap().is_empty());
    }

    #[test]
    fn every_operation_is_one_ewmh_request_and_is_read_back() {
        let p = desk(Session::X11);
        assert!(op(&p, "Gedit", "1", WindowOp::Move { x: 40, y: 60 }).unwrap().verified);
        assert!(op(&p, "Gedit", "1", WindowOp::Resize { w: 300, h: 200 }).unwrap().verified);
        assert_eq!(listed(&p, "Gedit")[1].bounds, Some(Bounds::new(40, 60, 300, 200)));
        assert!(op(&p, "Gedit", "1", WindowOp::Minimize).unwrap().verified);
        let w = &listed(&p, "Gedit")[1];
        assert!(w.minimized && !w.on_screen && w.bounds.is_none() && !w.main, "{w:?}");
        assert!(op(&p, "Gedit", "1", WindowOp::Restore).unwrap().verified);
        assert!(op(&p, "Gedit", "1", WindowOp::Fullscreen).unwrap().verified);
        assert!(listed(&p, "Gedit")[1].fullscreen);
        assert!(op(&p, "Gedit", "1", WindowOp::ExitFullscreen).unwrap().verified);
        assert!(op(&p, "Gedit", "0", WindowOp::Raise).unwrap().verified, "after a raise the window is the app's top one");
        assert!(listed(&p, "Gedit")[0].main);
        assert!(op(&p, "Gedit", "1", WindowOp::Close).unwrap().verified);
        assert_eq!(listed(&p, "Gedit").len(), 1);
        assert_eq!(listed(&p, "Calc")[0].bounds, Some(Bounds::new(300, 300, 400, 300)), "another app's window was never written to");
        let sent: Vec<u32> = p.a11y.x.window_writes.lock().unwrap().iter().map(|(w, _)| *w).collect();
        assert!(sent.iter().all(|w| *w == GEDIT || *w == GEDIT2), "only the app's own windows: {sent:?}");
    }

    #[test]
    fn a_raise_needs_the_app_in_front_and_sends_nothing_when_it_is_not() {
        let p = desk(Session::X11);
        let raise = |id: &str| Action::Window { id: id.into(), title: None, op: WindowOp::Raise };
        assert_eq!(p.foreground("Calc", &raise("0")), Foreground::NotInFront);
        assert_eq!(p.foreground("Gedit", &raise("0")), Foreground::InFront);
        assert_eq!(op(&p, "Calc", "0", WindowOp::Raise).unwrap_err(), ErrorCode::ForegroundRequired);
        assert_eq!(writes(&p), 0, "nothing reached the window manager");
        assert_eq!(p.foreground("Calc", &Action::Window { id: "0".into(), title: None, op: WindowOp::Minimize }), Foreground::NotNeeded);
        assert!(op(&p, "Calc", "0", WindowOp::Minimize).unwrap().verified, "every other operation works from the background");
    }

    #[test]
    fn no_operation_asks_for_the_keyboard_focus() {
        let p = desk(Session::X11);
        for o in [WindowOp::Move { x: 1, y: 2 }, WindowOp::Resize { w: 90, h: 90 }, WindowOp::Minimize, WindowOp::Restore, WindowOp::Fullscreen, WindowOp::ExitFullscreen, WindowOp::Raise, WindowOp::Close] {
            let _ = op(&p, "Gedit", "1", o);
        }
        assert!(p.a11y.x.requests.lock().unwrap().is_empty(), "no _NET_ACTIVE_WINDOW request: {:?}", p.a11y.x.requests.lock().unwrap());
        assert!(p.a11y.activated.lock().unwrap().is_empty());
        assert_eq!(p.a11y.x.active(), GEDIT, "the active window is the one it was");
    }

    #[test]
    fn a_window_manager_that_ignores_a_request_is_verify_failed_not_success() {
        let p = desk(Session::X11);
        p.a11y.x.ignore_window_writes.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(op(&p, "Gedit", "1", WindowOp::Resize { w: 300, h: 200 }).unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(op(&p, "Gedit", "1", WindowOp::Close).unwrap_err(), ErrorCode::VerifyFailed);
        assert_eq!(listed(&p, "Gedit").len(), 2);
    }

    #[test]
    fn nothing_is_sent_while_the_person_uses_the_keyboard_or_mouse() {
        let p = desk(Session::X11);
        *p.a11y.idle.lock().unwrap() = Some(0.0);
        assert_eq!(op(&p, "Gedit", "0", WindowOp::Minimize).unwrap_err(), ErrorCode::UserActive);
        assert_eq!(writes(&p), 0);
    }

    /// R7.6: a listed id is the id the same window has in `read_tree`, whatever order the window manager and the accessibility tree
    /// keep, so a window lease covers the elements really in that window; a window with no accessible of its own title is `xN`,
    /// under which no element lies, and can still be changed.
    #[test]
    fn a_listed_window_has_the_id_its_frame_has_in_the_tree_and_one_with_no_frame_cannot_cover_an_element() {
        // the accessibility tree keeps Notes first, the window manager Draft first; Scratch has no accessible frame at all
        let mut items = vec![app("Gedit", 7, 1), frame("Notes", GEDIT2), frame("Draft", GEDIT)];
        items[0].children.push(2);
        let mut m = Mock::new(items, vec![0]);
        m.session = Session::X11;
        m.x.name_window(GEDIT, "Gedit");
        m.x.set_active(GEDIT);
        m.x.add_window(GEDIT, 7, "Draft", Bounds::new(10, 20, 800, 600));
        m.x.add_window(GEDIT2, 7, "Notes", Bounds::new(100, 120, 640, 480));
        m.x.add_window(0x12, 7, "Scratch", Bounds::new(200, 220, 300, 200));
        let p = AtspiPlatform::new(m);
        let w = listed(&p, "Gedit");
        assert_eq!(w.iter().map(|w| (w.id.as_str(), w.title.as_str())).collect::<Vec<_>>(), [("1", "Draft"), ("0", "Notes"), ("x2", "Scratch")]);
        let tree = p.tree("Gedit").unwrap();
        for w in &w[..2] { assert_eq!(tree.find_by_id(&w.id).map(|n| n.title.as_str()), Some(w.title.as_str()), "{}", tree.render()); }
        assert!(!deskhand_core::element_in_window("1", "x2") && !deskhand_core::element_in_window("0.0", "x2"));
        // each id reaches its own window and no other
        assert!(op(&p, "Gedit", "1", WindowOp::Move { x: 5, y: 6 }).unwrap().verified);
        assert!(op(&p, "Gedit", "x2", WindowOp::Move { x: 7, y: 8 }).unwrap().verified);
        assert_eq!(*p.a11y.x.window_writes.lock().unwrap().iter().map(|(w, _)| w).collect::<Vec<_>>(), [&GEDIT, &0x12]);
        // two windows with one title cannot be told apart by it: neither takes a frame's id
        p.a11y.x.add_window(0x13, 7, "Draft", Bounds::new(0, 0, 100, 100));
        let w = listed(&p, "Gedit");
        assert!(w.iter().filter(|w| w.title == "Draft").all(|w| w.id.starts_with('x')), "{w:?}");
    }

    /// Audit (C): `apply` lists the windows and checks the title, then `write` lists them again to find the X window. An `xN` id is a place
    /// in the window manager's list, so a window that closes in between moves the others up and the write would land on a neighbour, one
    /// of the same title too (duplicate titles are what make a window `xN`). The write goes to the X window the checked listing named.
    /// Mutation checks: make `pick` ignore `seen` (the same-title case fails), or ignore `title` (the bare-listing case fails).
    #[test]
    fn a_window_that_closed_between_the_check_and_the_write_never_turns_the_write_onto_a_neighbour() {
        let x = |t: &str, id: u32| (format!("x{id}"), XWindow { id, title: t.into(), bounds: None, minimized: false, fullscreen: false, active: false, on_top: false });
        let at = |slot: usize, t: &str, id: u32| (format!("x{slot}"), x(t, id).1);
        // no earlier listing: the window at the place, which must carry the title
        assert_eq!(pick(vec![x("A", 0), x("B", 1)], &[], "x1", Some("B")), Ok(1));
        assert_eq!(pick(vec![x("A", 0), x("C", 1)], &[], "x1", Some("B")), Err(ErrorCode::Conflict), "another title at the place: refused");
        assert_eq!(pick(vec![x("A", 0)], &[], "x1", Some("B")), Err(ErrorCode::NotFound));
        assert_eq!(pick(vec![x("C", 1)], &[], "x1", None), Ok(1), "no title to check (a bare write)");
        // three windows titled "Doc" (all `xN`); the checked listing named 0x31 under x1. x0 closes: x1 is now 0x32, also "Doc"
        let seen = vec![("x0".to_string(), 0x30, "Doc".to_string()), ("x1".to_string(), 0x31, "Doc".to_string()), ("x2".to_string(), 0x32, "Doc".to_string())];
        let now = vec![at(0, "Doc", 0x31), at(1, "Doc", 0x32)];
        assert_eq!(pick(now.clone(), &seen, "x1", Some("Doc")), Ok(0x31), "the window checked, not the same-title neighbour now at its place");
        assert_eq!(pick(now.clone(), &seen, "x0", Some("Doc")), Err(ErrorCode::NotFound), "the window checked closed");
        assert_eq!(pick(vec![at(0, "Other", 0x31)], &seen, "x1", Some("Doc")), Err(ErrorCode::Conflict), "its title changed");
        assert_eq!(pick(now, &seen, "x1", Some("Else")), Err(ErrorCode::Conflict), "not the title it was listed with");
        // through the X window list: three "Doc" windows with no accessible frame (x0, x1, x2); the person closes x0 after the check
        let items = vec![app("Gedit", 7, 1), frame("Other", GEDIT)];
        let mut m = Mock::new(items, vec![0]);
        m.session = Session::X11;
        for id in [0x30, 0x31, 0x32] { m.x.add_window(id, 7, "Doc", Bounds::new(0, 0, 100, 100)); }
        let p = AtspiPlatform::new(m);
        let sys = XWin { p: &p, app: "Gedit", pid: 7, seen: Default::default() };
        let before = sys.windows().unwrap();
        assert_eq!(before.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["x0", "x1", "x2"]);
        p.a11y.x.wins.lock().unwrap().retain(|w| w.id != 0x30);
        assert_eq!(sys.write_checked("x0", "Doc", &WindowOp::Close), Err(ErrorCode::NotFound), "x0 was the window that closed");
        assert_eq!(writes(&p), 0, "nothing reached the window manager");
        assert_eq!(sys.write_checked("x1", "Doc", &WindowOp::Close), Ok(()));
        assert_eq!(*p.a11y.x.window_writes.lock().unwrap().iter().map(|(w, _)| w).collect::<Vec<_>>(), [&0x31], "the window checked, not 0x32");
    }

    #[test]
    fn an_id_that_is_not_a_window_below_the_app_is_never_written_to() {
        let p = desk(Session::X11);
        assert_eq!(op(&p, "Gedit", "0.1", WindowOp::Minimize).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(op(&p, "Gedit", "7", WindowOp::Minimize).unwrap_err(), ErrorCode::NotFound);
        assert_eq!(op(&p, "Gedit", "0", WindowOp::Fullscreen).map(|o| o.verified), Ok(true));
        assert_eq!(writes(&p), 1, "only the one valid request went out");
    }

    #[test]
    fn wayland_and_a_display_less_session_are_unsupported_with_the_reason() {
        for session in [Session::Wayland, Session::Unknown] {
            let p = desk(session);
            assert_eq!(p.capability(&Capability::Windows { app: "Gedit".into() }).unwrap_err(), ErrorCode::Unsupported, "{session:?}");
            assert_eq!(op(&p, "Gedit", "0", WindowOp::Move { x: 1, y: 1 }).unwrap_err(), ErrorCode::Unsupported, "{session:?}");
            assert_eq!(writes(&p), 0);
            let why = p.unsupported_detail(&Action::Window { id: "0".into(), title: None, op: WindowOp::Raise }).expect("a reason");
            assert!(why.contains("list_windows and manage_window") && why.contains(if session == Session::Wayland { "Wayland" } else { "no display session" }), "{why}");
            assert_eq!(p.foreground("Gedit", &Action::Window { id: "0".into(), title: None, op: WindowOp::Raise }), Foreground::NotNeeded);
        }
    }

    #[test]
    fn no_window_manager_list_is_unavailable_not_an_empty_list() {
        let p = desk(Session::X11);
        p.a11y.x.no_client_list.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(p.capability(&Capability::Windows { app: "Gedit".into() }).unwrap_err(), ErrorCode::Unavailable);
    }
}
