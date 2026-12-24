use crate::menu::{self, Goal};
use crate::{snippet, Action, Check, ElementId, ErrorCode, Event, EventKind, EventSink, FocusEvent, Foreground, MenuItem, Node, Outcome, Platform, Subscription, UndoRecord};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};

/// A scripted UI change: run once after this many successful actions.
type Drift = (usize, Box<dyn Fn(&mut Node) + Send>);

/// Handle for pushing events into a `FakePlatform` from a test (or a scripted trace).
#[derive(Clone, Default)]
pub struct FakeBus {
    sinks: Arc<Mutex<Vec<(u64, String, EventSink)>>>,
    next: Arc<Mutex<u64>>,
}

impl FakeBus {
    /// Deliver `event` to every subscriber of its app.
    pub fn emit(&self, event: Event) {
        let sinks: Vec<EventSink> = {
            let g = self.sinks.lock().unwrap_or_else(|p| p.into_inner());
            g.iter().filter(|(_, app, _)| *app == event.app).map(|(_, _, s)| Arc::clone(s)).collect()
        };
        for s in sinks { s(event.clone()) }
    }

    pub fn subscriber_count(&self) -> usize { self.sinks.lock().unwrap_or_else(|p| p.into_inner()).len() }
}

/// One entry of the fake app's menu bar: an item, or (with `children`) a menu.
#[derive(Debug, Clone)]
pub struct FakeMenu {
    pub item: MenuItem,
    pub children: Vec<FakeMenu>,
}

impl FakeMenu {
    pub fn item(title: &str) -> Self { Self { item: MenuItem::new(title), children: vec![] } }
    /// A menu (or a submenu) holding `children`.
    pub fn menu(title: &str, children: Vec<FakeMenu>) -> Self { Self { item: MenuItem::new(title).with_submenu(), children } }
    pub fn disabled(mut self) -> Self { self.item.enabled = false; self }
    pub fn shortcut(mut self, s: &str) -> Self { self.item.shortcut = Some(s.into()); self }
    pub fn mark(mut self, m: &str) -> Self { self.item.mark = Some(m.into()); self }
}

/// What the fake app does when asked to quit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeQuit {
    /// It exits.
    Exits,
    /// It stays running (an unsaved-document sheet).
    Stays,
    /// The system does not accept the request at all (the app is already quitting, or cannot be).
    Declined,
    /// The person pressed Escape twice while it was waited for.
    StoppedWhileWaiting,
    /// The platform cannot ask.
    Unsupported,
}

// ---- wave3/windows ----
/// The tree's windows: the root's children with the role `AXWindow`, in order.
fn window_nodes(tree: &Node) -> Vec<&Node> { tree.children.iter().filter(|c| c.role == "AXWindow").collect() }

/// One window of the fake app, with the ways a real app limits what can be done to it.
#[derive(Debug, Clone)]
pub struct FakeWindow {
    pub info: crate::WindowInfo,
    /// The smallest size the app lets the window have (a resize below it is clamped, like a real app's).
    pub min_size: (i32, i32),
    /// Operations (by `WindowOp::name`) the app accepts and then does nothing about.
    pub ignores: Vec<&'static str>,
    /// Operations the app does not allow at all (`unsupported`).
    pub refuses: Vec<&'static str>,
}

impl FakeWindow {
    pub fn new(title: &str) -> Self { Self { info: crate::WindowInfo::new("", title).at(100, 100, 800, 600), min_size: (0, 0), ignores: vec![], refuses: vec![] } }
    pub fn at(mut self, x: i32, y: i32, w: i32, h: i32) -> Self { self.info = self.info.at(x, y, w, h); self }
    pub fn main(mut self) -> Self { self.info.main = true; self.info.focused = true; self }
    pub fn minimized(mut self) -> Self { self.info.minimized = true; self.info.on_screen = false; self }
    pub fn fullscreen(mut self) -> Self { self.info.fullscreen = true; self }
    pub fn close_label(mut self, l: &str) -> Self { self.info.close_label = Some(l.into()); self }
    pub fn min_size(mut self, w: i32, h: i32) -> Self { self.min_size = (w, h); self }
    pub fn ignores(mut self, op: &'static str) -> Self { self.ignores.push(op); self }
    pub fn refuses(mut self, op: &'static str) -> Self { self.refuses.push(op); self }
}
// ---- end wave3/windows ----

/// Scripted in-memory backend: a single app with a window, a button and a text
/// area. Used by tests today; becomes the deterministic replay backend in M3.
pub struct FakePlatform {
    app: String,
    tree: RefCell<Node>,
    frontmost: RefCell<Option<String>>,
    /// Simulate an action that pulls the app to the front.
    pub steal_focus: bool,
    /// With `steal_focus`, the app that comes to the front (default: the fake's own app), e.g. a browser a link opened.
    pub steal_focus_to: Option<String>,
    /// Refuse, like the macOS backend, a pointer action or a `cmd` chord while the app is not in front
    /// (`foreground_required`, nothing sent). Off by default: most tests do not care who is in front.
    pub enforce_front: bool,
    /// A `raise` of a window needs its app in front, as on Windows and X11 where it puts the window above other apps' windows
    /// (the backend says `Foreground::NotInFront`; with `enforce_front`, `act` refuses). Off by default, like macOS.
    pub window_raise_needs_front: bool,
    /// Simulate another app's window over every point: a pointer action is refused (`foreground_required`) even with
    /// the app in front.
    pub covered: bool,
    /// Every action that went out, in order (`activate <app>` for a bring-forward or a hand-back, else the action as the
    /// audit log describes it). A refused action is not here.
    pub sent: RefCell<Vec<String>>,
    /// Say the shipped app-hint table was measured on this platform (a real backend that measured it says so).
    pub shipped_app_hints: bool,
    /// Simulate an app that pulls itself to the front only after a click has returned: a check made
    /// right after the click sees nothing, a later one does.
    pub late_steal_focus: bool,
    /// 0 = nothing pending; 1 = a click just returned; 2 = the app is about to take focus on the next look.
    late_phase: std::cell::Cell<u8>,
    /// Simulate a control that ignores writes (read-back will not match).
    pub corrupt_writes: bool,
    /// Simulate a backend that cannot deliver events (`subscribe` says unsupported).
    pub no_events: bool,
    /// A clock-like source that is always ticking (a settle test's "ticking clock"). Each event is delivered to
    /// a new subscriber the moment it subscribes, so a settle's baseline always learns it, and once more after
    /// every successful action, so it is also firing while the settle waits. No thread and no wall-clock
    /// pacing: a thread that ticks every few ms can be starved past the baseline window on a loaded machine.
    pub ticking: Vec<Event>,
    bus: FakeBus,
    /// Clicking `.0` appends `.2` to the text control `.1` (a scripted app behavior).
    click_effects: Vec<(String, String, String)>,
    /// Like `click_effects` but found by title at click time, so they survive ids moving.
    named_effects: Vec<(String, String, String)>,
    /// After this many successful actions, change the UI once: (acts to wait for, change).
    drift: RefCell<Option<Drift>>,
    /// More changes like `drift`, each once, for a scripted app that changes at several steps (`also_drift_after`).
    more_drifts: RefCell<Vec<Drift>>,
    /// Like `drift`, but counted in tree reads: the change happens as the n-th read is served (so that
    /// read already shows it). For tests of waiting on a UI that changes by itself.
    read_drift: RefCell<Option<Drift>>,
    reads_done: std::cell::Cell<usize>,
    calls: Arc<crate::CallCounter>,
    /// The page-change counter this fake reports (`Platform::page_epoch`); `None`: it counts none, like a desktop app.
    page_epoch: std::cell::Cell<Option<u64>>,
    acts_done: std::cell::Cell<usize>,
    /// Focus events the fake will report, and what the engine told it (for tests).
    focus_script: RefCell<Vec<FocusEvent>>,
    pub focus_calls: RefCell<Vec<(u64, Option<String>)>>,
    pub focus_ends: std::cell::Cell<usize>,
    pub focus_restore_set: std::cell::Cell<Option<bool>>,
    /// Other names the app goes by (the name on its bundle, say).
    aliases: Vec<String>,
    /// A name the app only goes by once launched (like a process name that differs from the name asked for).
    launch_alias: Option<String>,
    /// The names a launch resolves to before anything starts (a desktop entry's program).
    launch_needs_allow: bool,
    own_name: Option<String>,
    clipboard: RefCell<String>,
    launched: std::cell::Cell<bool>,
    /// The menu bar (see `with_menus`).
    menus: Vec<FakeMenu>,
    /// Every menu level read, as the path of the menu (empty = the bar), in order: shows that only the menus
    /// asked for are read.
    pub menu_reads: RefCell<Vec<Vec<usize>>>,
    /// The menu items chosen, as the canonical titles.
    pub chosen_menus: RefCell<Vec<Vec<String>>>,
    /// The title paths `Action::Menu` was asked for, as given (a refused one too).
    pub menu_requests: RefCell<Vec<Vec<String>>>,
    /// What `take_user_stop` will report next: the person pressed Escape twice.
    stop_pending: std::cell::Cell<bool>,
    // ---- wave3/windows ----
    windows: RefCell<Vec<FakeWindow>>,
    /// Every window write that reached the app, as (id, operation), in order.
    pub window_writes: RefCell<Vec<(String, crate::WindowOp)>>,
    /// The person is using the keyboard or mouse: a window operation is held back and given up on.
    pub user_busy: std::cell::Cell<bool>,
    /// A change shows only after this many more reads of the windows (an animation).
    window_lag: std::cell::Cell<u32>,
    pending_window: RefCell<Option<(u32, usize, crate::WindowOp)>>,
    /// Milliseconds the read-back loop waited in all.
    pub window_waited_ms: std::cell::Cell<u64>,
    // ---- end wave3/windows ----
    // ---- zoom and quit_app ----
    /// Every quit request that reached the platform (a refused one never does).
    pub quit_requests: std::cell::Cell<u32>,
    /// What a quit request does: the app exits (default), stays running (a "save changes?" sheet), or the platform
    /// has no way to ask (`unsupported`).
    quit_behaviour: std::cell::Cell<FakeQuit>,
    /// The app is gone (it quit).
    quit_done: std::cell::Cell<bool>,
    /// Set: quitting this app is refused for this reason (it runs the agent).
    quit_protected: RefCell<Option<String>>,
    /// Set: quitting this app is refused for a client that says it is this process (the agent's host, seen by a daemon).
    quit_protected_host: std::cell::Cell<Option<u32>>,
    /// The hosts each quit request reached the platform with.
    pub quit_hosts: RefCell<Vec<Vec<u32>>>,
    /// What `app_infos` says about the app beyond its name.
    info: RefCell<Option<crate::AppInfo>>,
    /// The pids of the running instances of this app (none: one app, no pid to address). With two or more a bare name is ambiguous.
    instances: Vec<u32>,
    /// Which instance is in front (`app_infos`' `frontmost`).
    front_instance: Option<u32>,
    /// The size of the fake window in points: what a zoom rectangle must lie inside.
    window_pt: (f64, f64),
    /// Make every zoom fail with this code (a window that moved while it was photographed, say).
    zoom_error: std::cell::Cell<Option<ErrorCode>>,
    /// Every zoom the platform was asked for, as (x, y, w, h).
    pub zoom_requests: RefCell<Vec<(f64, f64, f64, f64)>>,
    // ---- end zoom and quit_app ----
    // ---- r4.5 secrets ----
    /// Role of the control `type_secret` treats as focused. A button is refused; a secure field is typed
    /// but not read back.
    focus_role: RefCell<String>,
    focus_hides_value: std::cell::Cell<bool>,
    // ---- end r4.5 secrets ----
    // ---- r4.9 diagnostics ----
    electron: bool,
    empty_cause: Option<crate::EmptyTreeCause>,
    unavailable: RefCell<Option<String>>,
    visible_rows_limit: Option<usize>,
    // ---- end r4.9 diagnostics ----
}

impl FakePlatform {
    pub fn new(app: &str) -> Self {
        let tree = Node::new("", "AXApplication").with_title(app).with_children(vec![
            Node::new("0", "AXWindow").with_title("Untitled").with_children(vec![
                Node::new("0.0", "AXButton").with_title("Close"),
                Node::new("0.1", "AXTextArea").with_value(""),
            ]),
        ]);
        Self {
            app: app.to_string(),
            tree: RefCell::new(tree),
            frontmost: RefCell::new(Some("Terminal".to_string())),
            steal_focus: false,
            steal_focus_to: None,
            enforce_front: false,
            window_raise_needs_front: false,
            covered: false,
            sent: RefCell::new(vec![]),
            shipped_app_hints: false,
            late_steal_focus: false,
            late_phase: std::cell::Cell::new(0),
            corrupt_writes: false,
            no_events: false,
            ticking: vec![],
            bus: FakeBus::default(),
            click_effects: vec![],
            named_effects: vec![],
            drift: RefCell::new(None),
            more_drifts: RefCell::new(vec![]),
            read_drift: RefCell::new(None),
            page_epoch: std::cell::Cell::new(None),
            reads_done: std::cell::Cell::new(0),
            calls: crate::CallCounter::new(),
            acts_done: std::cell::Cell::new(0),
            aliases: vec![],
            launch_alias: None,
            launch_needs_allow: false,
            own_name: None,
            clipboard: RefCell::new(String::new()),
            launched: std::cell::Cell::new(false),
            menus: vec![],
            menu_reads: RefCell::new(vec![]),
            chosen_menus: RefCell::new(vec![]),
            menu_requests: RefCell::new(vec![]),
            stop_pending: std::cell::Cell::new(false),
            windows: RefCell::new(vec![FakeWindow::new("Untitled").main()]),
            window_writes: RefCell::new(vec![]),
            user_busy: std::cell::Cell::new(false),
            window_lag: std::cell::Cell::new(0),
            pending_window: RefCell::new(None),
            window_waited_ms: std::cell::Cell::new(0),
            focus_script: RefCell::new(vec![]),
            focus_calls: RefCell::new(vec![]),
            focus_ends: std::cell::Cell::new(0),
            focus_restore_set: std::cell::Cell::new(None),
            quit_requests: std::cell::Cell::new(0),
            quit_behaviour: std::cell::Cell::new(FakeQuit::Exits),
            quit_done: std::cell::Cell::new(false),
            quit_protected: RefCell::new(None),
            quit_protected_host: std::cell::Cell::new(None),
            quit_hosts: RefCell::new(vec![]),
            info: RefCell::new(None),
            instances: vec![],
            front_instance: None,
            window_pt: (400.0, 300.0),
            zoom_requests: RefCell::new(vec![]),
            zoom_error: std::cell::Cell::new(None),
            focus_role: RefCell::new("AXTextArea".into()),
            focus_hides_value: std::cell::Cell::new(false),
            electron: false,
            empty_cause: None,
            unavailable: RefCell::new(None),
            visible_rows_limit: None,
        }
    }

    /// Put `name` in front (as the person switching apps would).
    pub fn set_frontmost(&self, name: &str) { *self.frontmost.borrow_mut() = Some(name.to_string()); }

    /// Make the next `take_user_stop` say the person pressed Escape twice.
    pub fn press_escape_twice(&self) { self.stop_pending.set(true); }

    /// Have the fake's focus watch report this the next time the engine asks.
    pub fn queue_focus_event(&self, e: FocusEvent) { self.focus_script.borrow_mut().push(e); }

    /// The app is also known by this name (as `Microsoft Teams` is for the process `MSTeams`).
    pub fn with_launch_alias(mut self, alias: &str) -> Self { self.launch_alias = Some(alias.to_string()); self }
    /// A launch here cannot be checked against a deny list (like a Linux desktop entry).
    pub fn with_launch_needing_allow(mut self) -> Self { self.launch_needs_allow = true; self }
    /// Whether a launch reached the platform.
    pub fn was_launched(&self) -> bool { self.launched.get() }
    pub fn with_own_name(mut self, n: &str) -> Self { self.own_name = Some(n.to_string()); self }
    pub fn with_alias(mut self, alias: &str) -> Self { self.aliases.push(alias.to_string()); self }

    // ---- zoom and quit_app ----
    /// What a quit request does (see `FakeQuit`).
    pub fn with_quit(self, b: FakeQuit) -> Self { self.quit_behaviour.set(b); self }
    /// Quitting this app is refused because it runs the agent (what a real platform finds from the process chain).
    pub fn with_quit_protected(self, why: &str) -> Self { *self.quit_protected.borrow_mut() = Some(why.to_string()); self }
    /// Quitting this app is refused for a session whose client says it is process `pid` (the app runs that process's host).
    pub fn with_quit_protected_host(self, pid: u32) -> Self { self.quit_protected_host.set(Some(pid)); self }
    /// The app runs as these processes: `list_apps` lists each (an `instance` number when there are several), the
    /// bare name is refused as ambiguous when there are two or more, and `Name#pid` reaches one.
    pub fn with_instances(mut self, pids: &[u32]) -> Self { self.instances = pids.to_vec(); self }
    /// Which of the instances is the one in front.
    pub fn with_front_instance(mut self, pid: u32) -> Self { self.front_instance = Some(pid); self }
    /// What `list_apps` says about the app beyond its name.
    pub fn with_info(self, i: crate::AppInfo) -> Self { *self.info.borrow_mut() = Some(i); self }
    /// Make every zoom fail with this code.
    pub fn with_zoom_error(self, c: ErrorCode) -> Self { self.zoom_error.set(Some(c)); self }
    /// Whether the app quit.
    pub fn has_quit(&self) -> bool { self.quit_done.get() }
    // ---- end zoom and quit_app ----

    // ---- r4.5 secrets ----
    /// What `type_secret` treats as the focused control.
    pub fn set_focus(&self, role: &str, hides_value: bool) {
        *self.focus_role.borrow_mut() = role.to_string();
        self.focus_hides_value.set(hides_value);
    }
    // ---- end r4.5 secrets ----

    // ---- r4.9 diagnostics ----
    /// Report `app` as an Electron app (`Platform::is_electron`).
    pub fn with_electron(mut self, on: bool) -> Self { self.electron = on; self }
    /// Report why an empty/near-empty tree happened (`Platform::empty_tree_cause`).
    pub fn with_empty_tree_cause(mut self, cause: crate::EmptyTreeCause) -> Self { self.empty_cause = Some(cause); self }
    /// Fail reads, actions and capabilities with `ErrorCode::Unavailable` and this detail (`Platform::unavailable_detail`).
    pub fn with_unavailable(self, detail: impl Into<String>) -> Self { *self.unavailable.borrow_mut() = Some(detail.into()); self }
    /// Simulate the visible-rows rule in compact reads (`menus == false`): lists/tables keep at most `max_rows` children and count the rest in `collapsed`.
    pub fn with_visible_rows_limit(mut self, max_rows: usize) -> Self { self.visible_rows_limit = Some(max_rows); self }
    // ---- end r4.9 diagnostics ----

    /// A fake app with your own tree (for scenarios and perturbation tests).
    pub fn with_tree(app: &str, tree: Node) -> Self {
        let mut p = Self::new(app);
        // R7.6: the windows `list_windows` gives are the tree's own (title, place), so a window id from the listing is the id
        // the same window has in `read_tree`. A tree with no window keeps the one default window, as before.
        let seeded: Vec<FakeWindow> = window_nodes(&tree).iter().enumerate().map(|(i, n)| {
            let w = FakeWindow::new(&n.title);
            let w = match n.bounds { Some(b) => w.at(b.x, b.y, b.w, b.h), None => w };
            if i == 0 { w.main() } else { w }
        }).collect();
        if !seeded.is_empty() { *p.windows.borrow_mut() = seeded; }
        p.tree = RefCell::new(tree);
        p
    }

    /// Clicking the button titled `button` appends `text` to the text area titled `target`.
    pub fn on_click_named(mut self, button: &str, target: &str, text: &str) -> Self {
        self.named_effects.push((button.into(), target.into(), text.into()));
        self
    }

    /// After `n` successful actions, run `change` on the tree once (the UI moves under the agent).
    /// The change should end with `assign_ids` if it moves nodes.
    pub fn drift_after(self, n: usize, change: impl Fn(&mut Node) + Send + 'static) -> Self {
        *self.drift.borrow_mut() = Some((n, Box::new(change)));
        self
    }

    /// Another change after `n` successful actions, besides the one `drift_after` sets (each runs once).
    pub fn also_drift_after(self, n: usize, change: impl Fn(&mut Node) + Send + 'static) -> Self {
        self.more_drifts.borrow_mut().push((n, Box::new(change)));
        self
    }

    /// When the `n`-th tree read is served, run `change` on the tree once (the UI changes while an agent waits).
    pub fn drift_on_read(self, n: usize, change: impl Fn(&mut Node) + Send + 'static) -> Self {
        *self.read_drift.borrow_mut() = Some((n, Box::new(change)));
        self
    }

    /// Make clicking `button_id` append `text` to the text control `target_id`.
    pub fn on_click(mut self, button_id: &str, target_id: &str, text: &str) -> Self {
        self.click_effects.push((button_id.into(), target_id.into(), text.into()));
        self
    }

    /// Give the fake app a menu bar. Menus are not part of its tree (a real app's are, but closed); they
    /// answer `Capability::MenuList` and `Action::Menu`.
    pub fn with_menus(mut self, menus: Vec<FakeMenu>) -> Self { self.menus = menus; self }

    /// The menu level at `at` (indexes from the bar), recorded as read.
    fn menu_level(&self, at: &[usize]) -> Result<Vec<(MenuItem, Vec<usize>)>, ErrorCode> {
        let mut level = &self.menus;
        for &i in at { level = &level.get(i).ok_or(ErrorCode::NotFound)?.children; }
        self.menu_reads.borrow_mut().push(at.to_vec());
        Ok(level.iter().enumerate().map(|(i, m)| { let mut p = at.to_vec(); p.push(i); (m.item.clone(), p) }).collect())
    }

    // ---- wave3/windows ----
    /// Give the fake app these windows. The n-th is the tree's n-th window (a root child with the role `AXWindow`) and is listed
    /// under that node's id; the node takes the window's title, and a window the tree has no node for gets an empty one at the
    /// end of the root (R7.6: a listed window id is always the id of the same window in `read_tree`).
    pub fn with_windows(self, windows: Vec<FakeWindow>) -> Self {
        {
            let mut t = self.tree.borrow_mut();
            let at: Vec<usize> = t.children.iter().enumerate().filter(|(_, c)| c.role == "AXWindow").map(|(i, _)| i).collect();
            for (k, w) in windows.iter().enumerate() {
                match at.get(k) {
                    Some(&i) => t.children[i].title = w.info.title.clone(),
                    None => {
                        let id = crate::tree::child_id(&t.id, t.children.len());
                        t.children.push(Node::new(id, "AXWindow").with_title(&w.info.title));
                    }
                }
            }
        }
        *self.windows.borrow_mut() = windows;
        self
    }
    /// A window operation shows in the read-back only from the n-th read of the windows after the write (an animation).
    pub fn with_window_lag(self, reads: u32) -> Self { self.window_lag.set(reads); self }
    /// The windows as the app has them now (for a test to check what an operation did).
    pub fn window_state(&self) -> Vec<crate::WindowInfo> { self.list_windows() }
    /// Change the app's windows from outside, as the person or the app would.
    pub fn edit_windows(&self, change: impl FnOnce(&mut Vec<FakeWindow>)) { change(&mut self.windows.borrow_mut()); }
    /// The n-th window is listed under the id of the tree's n-th window node; one beyond the tree's windows (a test that changed the
    /// windows behind the tree's back) is `xN`, as Linux X11 lists a window it cannot place in the tree: an id no element lies under.
    fn list_windows(&self) -> Vec<crate::WindowInfo> {
        let t = self.tree.borrow();
        let ids: Vec<String> = window_nodes(&t).iter().map(|n| n.id.clone()).collect();
        self.windows.borrow().iter().enumerate().map(|(i, w)| { let mut info = w.info.clone(); info.id = ids.get(i).cloned().unwrap_or_else(|| format!("x{i}")); info }).collect()
    }
    fn apply_window_op(&self, i: usize, op: &crate::WindowOp) {
        use crate::WindowOp as Op;
        if matches!(op, Op::Close) {
            // the window's node goes from the tree with it, and the ids after it move up, as positions do on a real platform
            let mut t = self.tree.borrow_mut();
            if let Some(at) = t.children.iter().enumerate().filter(|(_, c)| c.role == "AXWindow").map(|(j, _)| j).nth(i) { t.children.remove(at); t.assign_ids(); }
            self.windows.borrow_mut().remove(i);
            return;
        }
        let mut ws = self.windows.borrow_mut();
        if matches!(op, Op::Raise) {
            for (j, w) in ws.iter_mut().enumerate() { w.info.main = j == i; w.info.focused = j == i; }
            return;
        }
        let w = &mut ws[i];
        let b = w.info.bounds.unwrap_or(crate::Bounds::new(0, 0, 0, 0));
        match *op {
            Op::Move { x, y } => w.info.bounds = Some(crate::Bounds::new(x, y, b.w, b.h)),
            Op::Resize { w: nw, h: nh } => w.info.bounds = Some(crate::Bounds::new(b.x, b.y, nw.max(w.min_size.0), nh.max(w.min_size.1))),
            Op::Minimize => { w.info.minimized = true; w.info.on_screen = false; }
            Op::Restore => { w.info.minimized = false; w.info.on_screen = true; }
            Op::Fullscreen => w.info.fullscreen = true,
            Op::ExitFullscreen => w.info.fullscreen = false,
            Op::Raise | Op::Close => {}
        }
    }
    // ---- end wave3/windows ----

    /// Handle for emitting events from outside the platform.
    pub fn bus(&self) -> FakeBus { self.bus.clone() }

    /// Change the UI now, as if the app did it on its own (the conformance suite moves things under an
    /// agent this way). End with `assign_ids` if the change moves nodes.
    pub fn edit_tree(&self, change: impl FnOnce(&mut Node)) { change(&mut self.tree.borrow_mut()); }
}

impl FakePlatform {
    /// Say the page is at this version from now on (`Platform::page_epoch`): a test moves it when the page changes shape.
    pub fn set_page_epoch(&self, epoch: u64) { self.page_epoch.set(Some(epoch)); }
}

impl Platform for FakePlatform {
    fn page_epoch(&self, _app: &str) -> Option<u64> { self.page_epoch.get() }
    fn focus_begin(&self, _app: &str, seq: u64, before: Option<&str>) {
        self.focus_calls.borrow_mut().push((seq, before.map(String::from)));
    }
    fn focus_end(&self) { self.focus_ends.set(self.focus_ends.get() + 1); }
    fn focus_events(&self) -> Vec<FocusEvent> { std::mem::take(&mut *self.focus_script.borrow_mut()) }
    fn set_focus_restore(&self, on: bool) { self.focus_restore_set.set(Some(on)); }
    fn take_user_stop(&self) -> bool { self.stop_pending.replace(false) }

    fn capability(&self, req: &crate::Capability) -> Result<crate::CapResult, ErrorCode> {
        use crate::{CapResult, Capability, Image};
        if self.unavailable.borrow().is_some() { return Err(ErrorCode::Unavailable); }
        match req {
            Capability::ClipboardRead => Ok(CapResult::Text { text: self.clipboard.borrow().clone() }),
            Capability::ClipboardWrite { text } => {
                *self.clipboard.borrow_mut() = text.clone();
                Ok(CapResult::Done { summary: format!("copied {} characters", text.chars().count()), verified: true })
            }
            Capability::MenuList { app, path } => {
                if !self.is_mine(app) { return Err(ErrorCode::NotFound); }
                let (path, items) = menu::list(path, |h: Option<&Vec<usize>>| self.menu_level(h.map_or(&[][..], |v| v.as_slice()))).map_err(|e| e.code())?;
                Ok(CapResult::Menu { path, items })
            }
            Capability::Browser { .. } => Err(ErrorCode::Unsupported), // wave2/browser: a native app has no tabs
            // an app that runs under another name once started (`with_launch_alias`) is started by opening something in it too
            Capability::OpenResource { .. } if self.launch_alias.is_some() => { self.launched.set(true); Ok(CapResult::Done { summary: "opened".into(), verified: true }) }
            Capability::OpenResource { .. } | Capability::FilePickerState { .. } | Capability::FilePickerChoose { .. } | Capability::ListDisplays => Err(ErrorCode::Unsupported),
            Capability::Ocr { .. } => Err(ErrorCode::Unsupported), // wave4/ocr: the engine's pixel provider answers it, never the platform
            Capability::Windows { app } => { // wave3/windows
                if !self.is_mine(app) { return Err(ErrorCode::NotFound); }
                Ok(CapResult::Windows { windows: crate::WindowSystem::windows(self)? })
            }
            Capability::Zoom { app, x, y, w, h, .. } => { // zoom: the fake window is `window_pt`, photographed at 2 pixels a point
                if !self.is_mine(app) { return Err(ErrorCode::NotFound); }
                self.zoom_requests.borrow_mut().push((*x, *y, *w, *h));
                if let Some(c) = self.zoom_error.get() { return Err(c); }
                let crop = crate::zoom::ZoomRect::new(*x, *y, *w, *h).crop(self.window_pt.0, self.window_pt.1, (self.window_pt.0 * 2.0) as u32, (self.window_pt.1 * 2.0) as u32).map_err(|_| ErrorCode::InvalidInput)?;
                Ok(CapResult::Image(Image { width_px: crop.pw, height_px: crop.ph, origin_x: 10.0 + crop.x_pt, origin_y: 20.0 + crop.y_pt, width_pt: crop.w_pt, height_pt: crop.h_pt, scale: f64::from(crop.pw) / crop.w_pt, title: "fake".into(),
                    png_b64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==".into() }))
            }
            Capability::Screenshot { app, .. } => {
                if !self.is_mine(app) { return Err(ErrorCode::NotFound); }
                // a 1x1 transparent PNG
                Ok(CapResult::Image(Image { width_px: 1, height_px: 1, origin_x: 10.0, origin_y: 20.0, width_pt: 400.0, height_pt: 300.0, scale: 1.0, title: "fake".into(),
                    png_b64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==".into() }))
            }
        }
    }

    /// Like the macOS backend for a plan: a `cmd` chord is handled by the front app's menu bar. (`act` does
    /// not refuse it here: the fake only forecasts.)
    fn foreground(&self, app: &str, action: &Action) -> Foreground {
        match action {
            Action::Key(spec) if crate::parse_chord(spec).is_some_and(|c| c.mods.cmd) => {
                if self.frontmost.borrow().as_deref() == Some(app) { Foreground::InFront } else { Foreground::NotInFront }
            }
            Action::Pointer(_) => {
                if self.frontmost.borrow().as_deref() == Some(app) { Foreground::InFront } else { Foreground::NotInFront }
            }
            Action::Window { op: crate::WindowOp::Raise, .. } if self.window_raise_needs_front => {
                if self.frontmost.borrow().as_deref() == Some(app) { Foreground::InFront } else { Foreground::NotInFront }
            }
            _ => Foreground::NotNeeded,
        }
    }

    fn launch_needs_allow(&self) -> bool { self.launch_needs_allow }

    fn own_name(&self, app: &str) -> Option<String> {
        if !self.names_me(app) { return None; }
        self.own_name.clone().or_else(|| self.aliases(app).last().cloned())
    }

    fn aliases(&self, app: &str) -> Vec<String> {
        if !self.names_me(app) { return vec![]; }
        let mut v = self.aliases.clone();
        if self.launched.get() { v.extend(self.launch_alias.clone()); }
        v
    }

    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        self.calls.inc();
        if !self.is_mine(app) || self.quit_done.get() { return Err(ErrorCode::NotFound); }
        if self.unavailable.borrow().is_some() { return Err(ErrorCode::Unavailable); }
        self.reads_done.set(self.reads_done.get() + 1);
        let due = self.read_drift.borrow().as_ref().is_some_and(|(n, _)| self.reads_done.get() >= *n);
        if due {
            if let Some((_, change)) = self.read_drift.borrow_mut().take() { change(&mut self.tree.borrow_mut()); }
        }
        Ok(self.tree.borrow().clone())
    }

    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        let t = self.tree(app)?;
        if menus { return Ok(t); }
        let mut t = t.compact();
        if let Some(limit) = self.visible_rows_limit {
            fn prune_rows(n: &mut Node, limit: usize) {
                if matches!(n.role.as_str(), "AXOutline" | "AXTable" | "AXList") && n.children.len() > limit {
                    let dropped = n.children.len() - limit;
                    n.children.truncate(limit);
                    n.collapsed += dropped;
                }
                for c in &mut n.children { prune_rows(c, limit); }
            }
            prune_rows(&mut t, limit);
        }
        Ok(t)
    }

    fn is_electron(&self, app: &str) -> bool { self.names_me(app) && self.electron }
    fn empty_tree_cause(&self, app: &str) -> Option<crate::EmptyTreeCause> { (self.names_me(app)).then_some(self.empty_cause).flatten() }
    fn unavailable_detail(&self, app: &str) -> Option<String> {
        if app.is_empty() || self.names_me(app) { self.unavailable.borrow().clone().or_else(|| crate::take_ambiguous(app)) } else { None }
    }
    fn platform_calls(&self) -> Option<u64> { Some(self.calls.count()) }

    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        let r = self.act_inner(app, action);
        if r.is_ok() {
            for tick in &self.ticking { self.bus.emit(tick.clone()); }
            self.sent.borrow_mut().push(match action { Action::Activate => format!("activate {app}"), a => crate::hub::describe(a) });
            self.acts_done.set(self.acts_done.get() + 1);
            let due = self.drift.borrow().as_ref().is_some_and(|(n, _)| self.acts_done.get() >= *n);
            if due {
                if let Some((_, change)) = self.drift.borrow_mut().take() {
                    change(&mut self.tree.borrow_mut());
                }
            }
            let done = self.acts_done.get();
            let due: Vec<Drift> = {
                let mut all = self.more_drifts.borrow_mut();
                let (now, later): (Vec<Drift>, Vec<Drift>) = all.drain(..).partition(|(n, _)| done >= *n);
                *all = later;
                now
            };
            for (_, change) in due { change(&mut self.tree.borrow_mut()); }
        }
        r
    }

    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        if !self.is_mine(app) { return Err(ErrorCode::NotFound); }
        if self.unavailable.borrow().is_some() { return Err(ErrorCode::Unavailable); }
        if self.no_events { return Err(ErrorCode::Unsupported); }
        let id = { let mut n = self.bus.next.lock().unwrap_or_else(|p| p.into_inner()); *n += 1; *n };
        self.bus.sinks.lock().unwrap_or_else(|p| p.into_inner()).push((id, app.to_string(), Arc::clone(&sink)));
        for tick in &self.ticking { sink(tick.clone()); }
        let sinks = Arc::clone(&self.bus.sinks);
        Ok(Subscription::new(move || {
            sinks.lock().unwrap_or_else(|p| p.into_inner()).retain(|(i, _, _)| *i != id);
        }))
    }

    fn apps(&self) -> Result<Vec<String>, ErrorCode> {
        if self.unavailable.borrow().is_some() { return Err(ErrorCode::Unavailable); }
        Ok(if self.quit_done.get() { vec![] } else { vec![self.app.clone()] })
    }

    // ---- zoom and quit_app
    fn app_infos(&self) -> Result<Vec<crate::AppInfo>, ErrorCode> {
        if self.unavailable.borrow().is_some() { return Err(ErrorCode::Unavailable); }
        if self.quit_done.get() { return Ok(vec![]); }
        let base = self.info.borrow().clone().unwrap_or_else(|| crate::AppInfo::named(self.app.clone()));
        if self.instances.is_empty() { return Ok(vec![base]); }
        let several = self.instances.len() > 1;
        let mut pids = self.instances.clone();
        pids.sort_unstable();
        Ok(pids.iter().enumerate().map(|(i, p)| {
            let mut a = base.clone().with_pid(*p).with_frontmost(self.front_instance == Some(*p));
            if several { a = a.with_instance(i as u32 + 1); }
            a
        }).collect())
    }
    fn quit(&self, app: &str, host_pids: &[u32]) -> Result<Outcome, ErrorCode> {
        self.quit_hosts.borrow_mut().push(host_pids.to_vec());
        self.act(app, &Action::Quit)
    }
    fn quit_refusal(&self, app: &str, host_pids: &[u32]) -> Option<String> {
        if !self.names_me(app) { return None; }
        if self.quit_protected_host.get().is_some_and(|p| host_pids.contains(&p)) { return Some("that app is running this agent (the session's client is one of its processes)".into()); }
        self.quit_protected.borrow().clone()
    }
    // ---- end zoom and quit_app

    fn shipped_app_hints(&self) -> bool { self.shipped_app_hints }

    /// Busy while `user_busy` is set; otherwise idle for a long time.
    fn user_idle_secs(&self) -> Option<f64> { Some(if self.user_busy.get() { 0.0 } else { 60.0 }) }

    /// Any app can be put back in front (the fake knows only its own app otherwise).
    fn hand_front_back(&self, identity: &str) -> bool {
        let name = identity.split_once(" [").map_or(identity, |(n, _)| n);
        self.sent.borrow_mut().push(format!("activate {name}"));
        *self.frontmost.borrow_mut() = Some(name.to_string());
        true
    }

    fn frontmost(&self) -> Option<String> {
        match self.late_phase.get() {
            1 => self.late_phase.set(2), // the look right after the click: still the old app in front
            2 => {
                self.late_phase.set(0);
                *self.frontmost.borrow_mut() = Some(self.app.clone());
            }
            _ => {}
        }
        self.frontmost.borrow().clone()
    }

    fn diagnostics(&self) -> Vec<Check> { vec![Check::new("fake backend", true, "in-memory")] }

    // ---- r4.5 secrets ----
    fn type_secret(&self, app: &str, secret: &crate::Secret) -> Result<Outcome, ErrorCode> {
        if !self.is_mine(app) { return Err(ErrorCode::NotFound); }
        let role = self.focus_role.borrow().clone();
        let secure = role == "AXSecureTextField";
        if !crate::accepts_secret(&role, secure.then_some("AXSecureTextField")) {
            return Err(ErrorCode::Unsupported);
        }
        if secure || self.focus_hides_value.get() {
            return Ok(Outcome::new("not read back", false).with_delivery("event"));
        }
        let text = secret.as_str();
        if text.is_empty() { return Err(ErrorCode::InvalidInput); }
        let mut tree = self.tree.borrow_mut();
        let id = tree.find_first_role("AXTextArea").or_else(|| tree.find_first_role("AXTextField")).map(|n| n.id.clone()).ok_or(ErrorCode::NotFound)?;
        let node = tree.find_by_id_mut(&id).ok_or(ErrorCode::NotFound)?;
        let old_len = node.value.as_deref().map(|v| v.chars().count()).unwrap_or(0);
        if self.corrupt_writes {
            return Ok(Outcome::new("unverified", false).with_delivery("ax"));
        }
        let new = format!("{}{text}", node.value.clone().unwrap_or_default());
        let verified = new.chars().count() == old_len + text.chars().count();
        node.value = Some(new);
        // no value on the event: a watcher must not be handed the secret
        self.bus.emit(Event::new(&self.app, EventKind::ValueChanged).with_id(id).with_role(&role));
        Ok(Outcome::new(if verified { "verified" } else { "unverified" }, verified).with_delivery("ax"))
    }
    // ---- end r4.5 secrets ----
}

impl FakePlatform {
    /// Whether `app` names this fake: its name, or `Name#pid` for one of its running instances. Judged the same for a
    /// bare name that is ambiguous (policy asks this, and an ambiguous name is still this app's).
    fn names_me(&self, app: &str) -> bool {
        if app == self.app { return true; }
        match crate::split_instance(app) {
            (name, Some(pid)) => name == self.app && self.instances.contains(&pid),
            _ => false,
        }
    }
    /// Whether a read or an action on `app` reaches this fake: as `names_me`, except that a bare name with several running
    /// instances reaches none of them, and says so (`take_ambiguous`).
    fn is_mine(&self, app: &str) -> bool {
        if !self.names_me(app) { return false; }
        if app == self.app && self.instances.len() > 1 {
            let mut pids = self.instances.clone();
            pids.sort_unstable();
            crate::note_ambiguous(app, crate::ambiguous_detail(app, &pids));
            return false;
        }
        true
    }

    fn act_inner(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        if !self.is_mine(app) || (self.quit_done.get() && !matches!(action, Action::Launch { .. })) { return Err(ErrorCode::NotFound); }
        if self.unavailable.borrow().is_some() { return Err(ErrorCode::Unavailable); }
        if self.enforce_front && self.foreground(app, action) == Foreground::NotInFront { return Err(ErrorCode::ForegroundRequired); }
        if self.covered && matches!(action, Action::Pointer(_)) { return Err(ErrorCode::ForegroundRequired); }
        if self.steal_focus && !matches!(action, Action::Activate) {
            *self.frontmost.borrow_mut() = Some(self.steal_focus_to.clone().unwrap_or_else(|| self.app.clone()));
        }
        if self.late_steal_focus && matches!(action, Action::Click(_)) {
            self.late_phase.set(1);
        }
        let mut tree = self.tree.borrow_mut();
        match action {
            Action::Click(ElementId(id)) => {
                tree.find_by_id(id).ok_or(ErrorCode::NotFound)?;
                // a checkbox with a "true"/"false" value flips, and the fake reads it back, like macOS does
                if let Some(n) = tree.find_by_id_mut(id).filter(|n| n.role == "AXCheckBox" && matches!(n.value.as_deref(), Some("true" | "false"))) {
                    let (was, now) = if n.value.as_deref() == Some("true") { ("true", "false") } else { ("false", "true") };
                    n.value = Some(now.to_string());
                    return Ok(Outcome::new(format!("pressed {id}; value {was:?} -> {now:?}; verified"), true).with_diff(was, now));
                }
                let clicked_title = tree.find_by_id(id).map(|n| n.title.clone()).unwrap_or_default();
                for (button, target, text) in self.named_effects.iter().filter(|(b, _, _)| *b == clicked_title) {
                    let _ = button;
                    let tid = tree.find("AXTextArea", Some(target)).map(|n| n.id.clone());
                    if let Some(n) = tid.and_then(|t| tree.find_by_id_mut(&t)) {
                        let new = format!("{}{text}", n.value.clone().unwrap_or_default());
                        n.value = Some(new);
                    }
                }
                for (button, target, text) in self.click_effects.iter().filter(|(b, _, _)| b == id) {
                    let _ = button;
                    if let Some(n) = tree.find_by_id_mut(target) {
                        let new = format!("{}{text}", n.value.clone().unwrap_or_default());
                        n.value = Some(new.clone());
                        self.bus.emit(Event::new(&self.app, EventKind::ValueChanged).with_id(target.clone()).with_value(snippet(&new, 80)));
                    }
                }
                Ok(Outcome::new(format!("pressed {id}; effect not read back"), false))
            }
            Action::AppendText(ElementId(id), text) => {
                let node = tree.find_by_id_mut(id).ok_or(ErrorCode::NotFound)?;
                if !matches!(node.role.as_str(), "AXTextArea" | "AXTextField") { return Err(ErrorCode::Unsupported); }
                let old = node.value.clone().unwrap_or_default();
                if !self.corrupt_writes {
                    node.value = Some(format!("{old}{text}"));
                }
                let new = node.value.clone().unwrap_or_default();
                if new != format!("{old}{text}") { return Err(ErrorCode::VerifyFailed); }
                self.bus.emit(Event::new(&self.app, EventKind::ValueChanged).with_id(id.clone()).with_role("AXTextArea").with_value(snippet(&new, 80)));
                let rec = UndoRecord::new(id.clone(), node.role.clone(), node.title.clone(), old.clone(), new.clone());
                Ok(Outcome::new(format!("appended to {id}; verified"), true)
                    .with_diff(snippet(&old, 200), snippet(&new, 200)).with_undo(rec))
            }
            Action::Launch { activate } => { self.launched.set(true); Ok(Outcome::new(format!("{} is running{}", self.app, if *activate { "; in front" } else { "" }), true).with_delivery("os")) }
            Action::Activate => {
                *self.frontmost.borrow_mut() = Some(self.app.clone());
                Ok(Outcome::new(format!("{} is in front", self.app), true).with_delivery("os"))
            }
            // ---- zoom and quit_app
            Action::Quit => {
                self.quit_requests.set(self.quit_requests.get() + 1);
                match self.quit_behaviour.get() {
                    FakeQuit::Unsupported => Err(ErrorCode::Unsupported),
                    FakeQuit::Stays => Err(ErrorCode::VerifyFailed),
                    FakeQuit::Declined => Err(ErrorCode::Conflict),
                    FakeQuit::StoppedWhileWaiting => Err(ErrorCode::Stopped),
                    FakeQuit::Exits => {
                        self.quit_done.set(true);
                        // the app that was in front is gone and the system picks another (a real quit does the same)
                        if self.frontmost.borrow().as_deref() == Some(app) { *self.frontmost.borrow_mut() = Some("Terminal".to_string()); }
                        Ok(Outcome::new(format!("{} quit; it exited within 0.2 s", self.app), true).with_delivery("os"))
                    }
                }
            }
            // ---- end zoom and quit_app
            // ---- r4.5 secrets: the value is not on the action; `type_secret` types it
            Action::TypeSecret { .. } => Err(ErrorCode::Unsupported),
            // ---- end r4.5 secrets ----
            Action::TypeText(text) => {
                // the fake's "caret" is the end of the first text area (or text field when no text area is present)
                let id = tree.find_first_role("AXTextArea").or_else(|| tree.find_first_role("AXTextField")).map(|n| n.id.clone()).ok_or(ErrorCode::NotFound)?;
                let node = tree.find_by_id_mut(&id).ok_or(ErrorCode::NotFound)?;
                let old = node.value.clone().unwrap_or_default();
                let role = node.role.clone();
                node.value = Some(format!("{old}{text}"));
                self.bus.emit(Event::new(&self.app, EventKind::ValueChanged).with_id(id.clone()).with_role(&role).with_value(snippet(&format!("{old}{text}"), 80)));
                let rec = UndoRecord::new(id.clone(), role, node.title.clone(), old.clone(), format!("{old}{text}"));
                Ok(Outcome::new(format!("typed {} characters at the caret; verified", text.chars().count()), true).with_delivery("ax").with_undo(rec))
            }
            Action::Key(spec) => {
                crate::parse_chord(spec).ok_or(ErrorCode::InvalidInput)?;
                Ok(Outcome::new(format!("pressed {spec}; effect not read back"), false).with_delivery("event"))
            }
            Action::Menu { path } => {
                self.menu_requests.borrow_mut().push(path.clone());
                let found = menu::walk(path, Goal::Choose, |h: Option<&Vec<usize>>| self.menu_level(h.map_or(&[][..], |v| v.as_slice()))).map_err(|e| e.code())?;
                self.chosen_menus.borrow_mut().push(found.path.clone());
                Ok(Outcome::new(format!("chose {}; effect not read back", menu::join(&found.path)), false).with_delivery("ax"))
            }
            // the engine turns an undo into a write before it reaches a backend
            Action::Undo => Err(ErrorCode::Unsupported),
            Action::Pointer(p) => {
                for s in p.spots() {
                    if let Some(id) = s.element_id() { tree.find_by_id(id).ok_or(ErrorCode::NotFound)?; }
                }
                Ok(Outcome::new(format!("{}; effect not read back", p.describe()), false).with_delivery("event"))
            }
            Action::Window { id, title, op } => {
                drop(tree);
                let idle = || if self.user_busy.get() { Err(ErrorCode::UserActive) } else { Ok(()) };
                crate::apply_window(self, id, title.as_deref(), op, idle).map(|o| o.with_delivery("ax"))
            }
            Action::Perform(ElementId(id), verb) => {
                tree.find_by_id(id).ok_or(ErrorCode::NotFound)?;
                Ok(Outcome::new(format!("{} {id}; effect not read back", verb.label()), false).with_delivery("ax"))
            }
            Action::SetValue(ElementId(id), text) => {
                let node = tree.find_by_id_mut(id).ok_or(ErrorCode::NotFound)?;
                if !matches!(node.role.as_str(), "AXTextArea" | "AXTextField") { return Err(ErrorCode::Unsupported); }
                let old = node.value.clone().unwrap_or_default();
                if !self.corrupt_writes {
                    node.value = Some(text.clone());
                }
                let new = node.value.clone().unwrap_or_default();
                if new != *text { return Err(ErrorCode::VerifyFailed); }
                self.bus.emit(Event::new(&self.app, EventKind::ValueChanged).with_id(id.clone()).with_role("AXTextArea").with_value(snippet(&new, 80)));
                let rec = UndoRecord::new(id.clone(), node.role.clone(), node.title.clone(), old.clone(), new.clone());
                Ok(Outcome::new(format!("set {id}; verified"), true).with_diff(snippet(&old, 200), snippet(&new, 200)).with_undo(rec))
            }
        }
    }

}

// ---- wave3/windows ----
impl crate::WindowSystem for FakePlatform {
    fn windows(&self) -> Result<Vec<crate::WindowInfo>, ErrorCode> {
        let due = { let mut p = self.pending_window.borrow_mut(); match p.take() { Some((0, i, op)) => Some((i, op)), Some((n, i, op)) => { *p = Some((n - 1, i, op)); None } None => None } };
        if let Some((i, op)) = due { self.apply_window_op(i, &op); }
        Ok(self.list_windows())
    }
    fn write(&self, id: &str, op: &crate::WindowOp) -> Result<(), ErrorCode> {
        let i = self.list_windows().iter().position(|w| w.id == id).ok_or(ErrorCode::NotFound)?;
        let (refused, ignored) = { let ws = self.windows.borrow(); let w = ws.get(i).ok_or(ErrorCode::NotFound)?; (w.refuses.contains(&op.name()), w.ignores.contains(&op.name())) };
        if refused { return Err(ErrorCode::Unsupported); }
        self.window_writes.borrow_mut().push((id.to_string(), *op));
        if ignored { return Ok(()); }
        if self.window_lag.get() > 0 { *self.pending_window.borrow_mut() = Some((self.window_lag.get() - 1, i, *op)); } else { self.apply_window_op(i, op); }
        Ok(())
    }
    fn pause(&self, ms: u64) { self.window_waited_ms.set(self.window_waited_ms.get() + ms); }
}
// ---- end wave3/windows ----
