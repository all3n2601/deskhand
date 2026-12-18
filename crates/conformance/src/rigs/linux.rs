//! The Linux model over its AT-SPI mock, twice: `Linux` in a Wayland session (accessibility actions and typing
//! work; keys and activation are unsupported, because Wayland has no safe synthetic input) and `LinuxX11` in
//! an X11 session (keys through XTEST, `_NET_ACTIVE_WINDOW`). The mock is wrapped so that "do action" on a
//! check box flips its checked state, which is what a GTK check box does when the action is invoked.
use super::{engine, Rig};
use crate::{Backend, Caps, Opts, Subject, APP};
use deskhand_core::{Bounds, Check, ErrorCode};
use deskhand_platform_linux::input::Session;
use deskhand_platform_linux::model::mock::{bits, clear_bit, Item, Mock};
use deskhand_platform_linux::model::{A11y, AtspiPlatform, CachedItem, El, RawSink, ValueRange};
use deskhand_platform_linux::roles::{STATE_ACTIVE, STATE_CHECKED, STATE_EDITABLE, STATE_FOCUSED, STATE_MULTI_LINE, STATE_SHOWING};
use std::time::Duration;

pub struct Linux;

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
    fn idle_secs(&self) -> Option<f64> { self.0.idle_secs() }
    fn send_chord(&self, spec: &str) -> Result<(), ErrorCode> { self.0.send_chord(spec) }
    fn app_pid(&self, app: &El) -> Option<u32> { self.0.app_pid(app) }
    fn activate_pid(&self, pid: u32) -> Result<(), ErrorCode> { self.0.activate_pid(pid) }
    fn launch_entry(&self, id: &str) -> Result<(), ErrorCode> { self.0.launch_entry(id) }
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

fn fixture(lossy: bool, session: Session) -> AtspiPlatform<Toggling> {
    let items = vec![
        Item { name: APP.into(), role: "application".into(), children: vec![1], pid: Some(1), ..Default::default() }, // 0
        Item { states: bits(&[STATE_SHOWING, STATE_ACTIVE]), ..at(item("Main", "frame", &[2, 3, 4, 5, 6, 7, 8, 12]), 0, 0, 800, 600) }, // 1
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
    ];
    let mut m = Mock::new(items, vec![0]);
    m.swallow_inserts = lossy;
    m.session = session;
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
        dialog_scoping: false,
        window_management: false, // wave3/windows: macOS only for now
    }
}

fn subject(opts: Opts, session: Session) -> Box<dyn Subject> {
    Rig::boxed(
        engine(fixture(opts.lossy_writes, session), &opts),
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
            items.push(item("Confirm", "dialog", &[ok]));
            let dialog = items.len() - 1;
            items[0].children.push(dialog);
        },
        // another window is now the active one
        |p| {
            let mut items = p.a11y.0.items.lock().unwrap();
            items[1].states = clear_bit(&items[1].states, STATE_ACTIVE);
        },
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
