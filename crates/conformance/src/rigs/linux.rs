//! The Linux model over its AT-SPI mock, twice: `Linux` in a Wayland session (accessibility actions and typing
//! work; keys and activation are unsupported, because Wayland has no safe synthetic input) and `LinuxX11` in
//! an X11 session (keys through XTEST, `_NET_ACTIVE_WINDOW`). The mock is wrapped so that "do action" on a
//! check box flips its checked state, which is what a GTK check box does when the action is invoked.
use super::{engine, Rig};
use crate::{Backend, Caps, Ocr, Opts, Subject, APP};
use deskhand_core::{Bounds, Check, ErrorCode, WindowOp};
use deskhand_platform_linux::input::Session;
use deskhand_platform_linux::model::mock::{bits, Item, Mock};
use deskhand_platform_linux::model::{A11y, AtspiPlatform, CachedItem, El, RawSink, ValueRange, XWindow};
use deskhand_platform_linux::roles::{STATE_ACTIVE, STATE_CHECKED, STATE_EDITABLE, STATE_FOCUSED, STATE_MODAL, STATE_MULTI_LINE, STATE_SHOWING};
use std::time::Duration;

pub struct Linux;

/// The X windows of the two apps.
const X_FIXTURE: u32 = 0x10;
const X_OTHER: u32 = 0x20;
/// The fixture's dialog, once `open_dialog` opened it.
const X_DIALOG: u32 = 0x08;

/// The same fixture in an X11 session.
pub struct LinuxX11;

/// The mock bus, with a toolkit's behaviour for toggles added.
pub struct Toggling(pub Mock);

impl A11y for Toggling {
    fn applications(&self) -> Result<Vec<El>, ErrorCode> { self.0.applications() }
    fn cache_items(&self, root: &El) -> Result<Vec<CachedItem>, ErrorCode> { self.0.cache_items(root) }
    fn name(&self, el: &El) -> Option<String> { self.0.name(el) }
    fn role_name(&self, el: &El) -> Option<String> { self.0.role_name(el) }
    fn states(&self, el: &El) -> Vec<u32> { self.0.states(el) }
    fn interfaces(&self, el: &El) -> Vec<String> { self.0.interfaces(el) }
    fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode> { self.0.children(el) }
    fn text(&self, el: &El) -> Option<String> { self.0.text(el) }
    fn char_count(&self, el: &El) -> Option<i32> { self.0.char_count(el) }
    fn insert_text(&self, el: &El, at: i32, text: &str) -> Result<bool, ErrorCode> { self.0.insert_text(el, at, text) }
    fn do_action(&self, el: &El, index: i32) -> Result<bool, ErrorCode> {
        let done = self.0.do_action(el, index)?;
        let i: usize = el.1.trim_start_matches('/').parse().unwrap_or(usize::MAX);
        let mut items = self.0.items.lock().unwrap();
        if let Some(it) = items.get_mut(i).filter(|it| it.role == "check box") {
            it.states[(STATE_CHECKED / 32) as usize] ^= 1 << (STATE_CHECKED % 32);
        }
        Ok(done)
    }
    fn bounds(&self, el: &El) -> Option<Bounds> { self.0.bounds(el) }
    fn diagnostics(&self) -> Vec<Check> { self.0.diagnostics() }
    fn watch(&self, app: &El, sink: RawSink) -> Result<Box<dyn FnOnce() + Send>, ErrorCode> { self.0.watch(app, sink) }
    fn grab_focus(&self, el: &El) -> Result<bool, ErrorCode> { self.0.grab_focus(el) }
    fn scroll_to(&self, el: &El) -> Result<bool, ErrorCode> { self.0.scroll_to(el) }
    fn action_names(&self, el: &El) -> Vec<String> { self.0.action_names(el) }
    fn value_range(&self, el: &El) -> Option<ValueRange> { self.0.value_range(el) }
    fn set_current_value(&self, el: &El, v: f64) -> Result<bool, ErrorCode> { self.0.set_current_value(el, v) }
    fn caret(&self, el: &El) -> Option<i32> { self.0.caret(el) }
    fn set_caret(&self, el: &El, o: i32) -> Result<bool, ErrorCode> { self.0.set_caret(el, o) }
    fn selection(&self, el: &El) -> Option<(i32, i32)> { self.0.selection(el) }
    fn select_range(&self, el: &El, s: i32, e: i32) -> Result<bool, ErrorCode> { self.0.select_range(el, s, e) }
    fn text_range(&self, el: &El, s: i32, e: i32) -> Option<String> { self.0.text_range(el, s, e) }
    fn session(&self) -> Session { self.0.session() }
    fn active_window(&self) -> Option<u32> { self.0.active_window() }
    fn focus_idle(&self) -> Option<Duration> { self.0.focus_idle() }
    fn request_active_window(&self, window: u32) -> Result<(), ErrorCode> { self.0.request_active_window(window) }
    fn window_viewable(&self, window: u32) -> bool { self.0.window_viewable(window) }
    fn x_windows(&self, pid: u32) -> Result<Vec<XWindow>, ErrorCode> { self.0.x_windows(pid) }
    fn x_window_write(&self, window: u32, op: &WindowOp) -> Result<(), ErrorCode> { self.0.x_window_write(window, op) }
    fn idle_secs(&self) -> Option<f64> { self.0.idle_secs() }
    fn send_chord(&self, spec: &str) -> Result<(), ErrorCode> { self.0.send_chord(spec) }
    fn app_pid(&self, app: &El) -> Option<u32> { self.0.app_pid(app) }
    fn activate_pid(&self, pid: u32) -> Result<(), ErrorCode> { self.0.activate_pid(pid) }
    fn launch_entry(&self, id: &str) -> Result<(), ErrorCode> { self.0.launch_entry(id) }
    fn x_capture(&self, window: u32, area: deskhand_core::Bounds) -> Result<deskhand_platform_linux::model::Picture, ErrorCode> { self.0.x_capture(window, area) }
    fn capture_detail(&self) -> Option<String> { self.0.capture_detail() }
    fn ocr_recognizer(&self) -> Option<std::sync::Arc<dyn deskhand_core::ocr::shot::Recognizer>> { self.0.ocr_recognizer() }
    fn sleep(&self, d: Duration) { self.0.sleep(d) }
}

fn item(name: &str, role: &str, kids: &[usize]) -> Item {
    Item { name: name.into(), role: role.into(), states: bits(&[STATE_SHOWING]), children: kids.to_vec(), ..Default::default() }
}
fn action(mut it: Item) -> Item { it.ifaces = vec!["Action".into()]; it }
fn at(mut it: Item, x: i32, y: i32, w: i32, h: i32) -> Item { it.extents = Some(Bounds::new(x, y, w, h)); it }
fn field(mut it: Item, text: &str, multi_line: bool) -> Item {
    it.states = if multi_line { bits(&[STATE_SHOWING, STATE_EDITABLE, STATE_MULTI_LINE]) } else { bits(&[STATE_SHOWING, STATE_EDITABLE]) };
    it.ifaces = vec!["Text".into(), "EditableText".into()];
    it.text = Some(text.into());
    it.focusable = true;
    it.caret = text.chars().count() as i32;
    it
}

fn fixture(lossy: bool, session: Session, tesseract: bool) -> AtspiPlatform<Toggling> {
    let items = vec![
        Item { name: APP.into(), role: "application".into(), children: vec![1], pid: Some(1), ..Default::default() }, // 0
        Item { states: bits(&[STATE_SHOWING, STATE_ACTIVE]), x_window: Some(X_FIXTURE), ..at(item("Main", "frame", &[2, 3, 4, 5, 6, 7, 8, 12]), 0, 0, 800, 600) }, // 1
        action(item("Save", "push button", &[])),                                                       // 2
        action(item("Enable", "check box", &[])),                                                       // 3
        Item { states: bits(&[STATE_SHOWING, STATE_EDITABLE, STATE_FOCUSED]), ..field(item("Name", "entry", &[]), "", false) }, // 4
        field(item("Notes", "text", &[]), "héllo", true),                                               // 5
        field(item("Password", "password text", &[]), "s3cret", false),                                 // 6
        item("Status", "label", &[]),                                                                   // 7
        item("", "menu bar", &[9]),                                                                     // 8
        item("File", "menu item", &[10]),                                                               // 9
        item("", "menu", &[11]),                                                                        // 10
        item("Open", "menu item", &[]),                                                                 // 11
        at(item("Files", "scroll pane", &[13, 14]), 0, 100, 400, 200),                                  // 12
        at(item("Row visible", "label", &[]), 10, 110, 100, 20),                                        // 13
        at(item("Row scrolled away", "label", &[]), 10, 900, 100, 20),                                  // 14
        // another app on the desktop, with a window of its own the front can be in
        Item { name: "Other".into(), role: "application".into(), children: vec![16], pid: Some(2), ..Default::default() }, // 15
        Item { states: bits(&[STATE_SHOWING]), x_window: Some(X_OTHER), ..at(item("Other window", "frame", &[]), 0, 0, 800, 600) }, // 16
    ];
    let mut m = Mock::new(items, vec![0, 15]);
    m.x.name_window(X_FIXTURE, APP);
    m.x.name_window(X_OTHER, "Other");
    m.x.set_active(X_FIXTURE);
    // the window manager's own list of the two windows, by the process behind each app's connection
    m.x.add_window(X_OTHER, 2, "Other window", Bounds::new(0, 0, 800, 600));
    m.x.add_window(X_FIXTURE, 1, "Main", Bounds::new(0, 0, 800, 600));
    m.swallow_inserts = lossy;
    m.session = session;
    m.tesseract_installed = tesseract;
    AtspiPlatform::new(Toggling(m))
}

/// Either session's caps; what differs is only what Wayland cannot do.
fn caps(x11: bool) -> Caps {
    Caps {
        checkbox_state: true,
        press_verified: false,
        refuses_inert_press: true,
        append_text: true,
        set_value: false,
        type_text: true,
        key: x11,
        perform: true,
        key_needs_front: x11,
        system_chords_refused: x11,
        launch: true,
        activate: x11,
        secure_fields: true,
        bounds: true,
        offscreen_pruning: true,
        dialog_scoping: true, // R2.2: a MODAL dialog, alert or file chooser narrows the compact read to itself
        window_management: x11, // R3.6: EWMH requests on X11; Wayland has no way to list or move other apps' windows
        window_fullscreen: x11,
        window_raise_needs_front: x11,
        focus_watch: x11, // an X11 session reads _NET_ACTIVE_WINDOW; Wayland has no focus watch, on purpose
        // tesseract over a GetImage picture of the window on X11 (R2.5); Wayland lets no program picture another's window
        ocr: if x11 { Ocr::Reads } else { Ocr::NeedsWindowCapture },
    }
}

fn subject(opts: Opts, session: Session) -> Box<dyn Subject> {
    Rig::boxed_with_screen(
        engine(fixture(opts.lossy_writes, session, !opts.ocr_engine_missing), &opts),
        |p| {
            let mut items = p.a11y.0.items.lock().unwrap();
            items.push(item("Banner", "label", &[]));
            let new = items.len() - 1;
            items[1].children.insert(0, new);
        },
        |p| {
            let mut items = p.a11y.0.items.lock().unwrap();
            items.push(action(item("OK", "push button", &[])));
            let ok = items.len() - 1;
            // a modal dialog is a window of its own under the application, marked MODAL (R2.2)
            items.push(Item { states: bits(&[STATE_SHOWING, STATE_MODAL]), ..item("Confirm", "dialog", &[ok]) });
            let dialog = items.len() - 1;
            items[0].children.push(dialog);
            drop(items);
            // a dialog is an X window of its own, here one the window manager lists before the main window (a lower X id), so a
            // window id taken from the window manager's order would not be the id `read_tree` gives it (R7.6)
            p.a11y.0.x.add_window(X_DIALOG, 1, "Confirm", Bounds::new(200, 150, 300, 120));
        },
        // another window is now the active one
        |p| p.a11y.0.x.set_active(X_OTHER),
        // the fixture's window comes to the front by itself after a while; the person's keyboard may have been touched then
        |p, after_ms, by_person| {
            if p.a11y.0.session() != Session::X11 { return false; } // nothing is watched under Wayland: there is nothing to stage
            let m = std::sync::Arc::clone(&p.a11y);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(after_ms));
                if by_person { m.0.x.set_idle(Some(Duration::from_millis(30))); }
                m.0.x.set_active(X_FIXTURE);
            });
            true
        },
        // what the recogniser finds in the picture of the window (at the screen's corner, so a pixel there is a screen point)
        |p, words| *p.a11y.0.screen.lock().unwrap() = words.iter().map(|(t, c, x, y, w, h)| ((*t).to_string(), *c, *x, *y, *w, *h)).collect(),
    )
}

impl Backend for Linux {
    fn name(&self) -> &'static str { "linux" }
    fn caps(&self) -> Caps { caps(false) }
    fn subject(&self, opts: Opts) -> Box<dyn Subject> { subject(opts, Session::Wayland) }
}

impl Backend for LinuxX11 {
    fn name(&self) -> &'static str { "linux-x11" }
    fn caps(&self) -> Caps { caps(true) }
    fn subject(&self, opts: Opts) -> Box<dyn Subject> { subject(opts, Session::X11) }
}
