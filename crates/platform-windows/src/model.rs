//! Walking and acting on a UI Automation tree, written against the `Uia` trait so it can be
//! tested with an in-memory tree and run for real against `IUIAutomation` (`bus.rs`).
use crate::roles::ax_role;
use deskhand_core::{
    child_id, clip_for_children, off_screen, parse_path, snippet, Action, Bounds, Check, ElementId, ErrorCode, Event, EventKind,
    EventSink, Node, Outcome, Platform, Subscription,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A UI Automation element. On the real bus this is the element's runtime id; in tests, an index.
pub type El = String;

const MAX_NODES: usize = 2000;
const MAX_DEPTH: usize = 12;
/// Two identical events closer together than this are one change seen by two listeners.
const DUPLICATE_WINDOW: Duration = Duration::from_millis(150);

/// A change UI Automation reported, before we turn it into an `Event`.
/// `kind` is one of `value`, `name`, `focus`, `window_open`, `window_close`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawEvent {
    pub kind: String,
    pub source: El,
}

/// Called from UI Automation's thread for every raw event of one application.
pub type RawSink = Box<dyn Fn(RawEvent) + Send + Sync>;

/// The questions we ask UI Automation. A failure to answer about one element (it vanished,
/// the app is busy) comes back as `None`/empty, not as a reason to abandon the whole tree.
pub trait Uia: Send + Sync {
    /// Top-level windows whose process image name (without `.exe`) is exactly `app`.
    fn windows(&self, app: &str) -> Result<Vec<El>, ErrorCode>;
    /// Process names (without `.exe`) that own a top-level window, for `doctor`.
    fn app_names(&self) -> Result<Vec<String>, ErrorCode>;
    fn name(&self, el: &El) -> Option<String>;
    fn control_type(&self, el: &El) -> u32;
    /// `None` when the toolkit did not say (keep the element). `Some(true)` is off-screen.
    fn is_offscreen(&self, el: &El) -> Option<bool>;
    /// Where the element is on screen (`CurrentBoundingRectangle`, already in screen coordinates). One
    /// property read, with no pattern check first. An empty rectangle, which UI Automation gives to
    /// what has no position (and to off-screen elements), is `None`, so such an element is never judged
    /// off-screen by it. Default: not known.
    fn bounds(&self, _el: &El) -> Option<Bounds> { None }
    fn is_password(&self, el: &El) -> bool;
    fn is_multiline(&self, el: &El) -> bool;
    fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode>;
    /// Current value, already hiding passwords. `None` when there is no Value pattern.
    fn value(&self, el: &El) -> Option<String>;
    fn can_value(&self, el: &El) -> bool;
    /// Replace the whole value. `ValuePattern.SetValue` does not insert.
    fn set_value(&self, el: &El, text: &str) -> Result<(), ErrorCode>;
    fn can_invoke(&self, el: &El) -> bool;
    fn invoke(&self, el: &El) -> Result<(), ErrorCode>;
    /// Process name (without `.exe`) of the foreground window, if we can tell.
    fn foreground(&self) -> Option<String>;
    fn diagnostics(&self) -> Vec<Check>;
    fn watch(&self, app: &str, sink: RawSink) -> Result<Box<dyn FnOnce() + Send>, ErrorCode> {
        let _ = (app, sink);
        Err(ErrorCode::Unsupported)
    }
}

pub struct UiaPlatform<B: Uia> {
    pub uia: Arc<B>,
}

impl<B: Uia> UiaPlatform<B> {
    pub fn new(uia: B) -> Self {
        Self { uia: Arc::new(uia) }
    }

    fn resolve(&self, app: &str, id: &str) -> Result<El, ErrorCode> {
        let path = parse_path(id).ok_or(ErrorCode::InvalidInput)?;
        let mut it = path.into_iter();
        let first = it.next().ok_or(ErrorCode::InvalidInput)?;
        let mut el = self.uia.windows(app)?.into_iter().nth(first).ok_or(ErrorCode::NotFound)?;
        for i in it {
            el = self.uia.children(&el)?.into_iter().nth(i).ok_or(ErrorCode::NotFound)?;
        }
        Ok(el)
    }

    /// `clip`: `None` reads everything; `Some(area)` (the compact view) skips what lies outside `area`
    /// (itself `None` until a window sets it). Skipped elements cost no node budget and their parent counts
    /// them in `collapsed`. Cost of geometry: one `BoundingRectangle` read for every element that is read,
    /// and none for the ones skipped as off-screen by UI Automation's own flag.
    fn build(&self, el: &El, id: String, depth: usize, budget: &mut usize, clip: Option<Option<Bounds>>) -> Read {
        // Off-screen elements are out of the agent's view. A toolkit that reports nothing
        // (`None`) is kept: we cannot tell, same as the Linux backend.
        if !visible(self.uia.is_offscreen(el)) {
            return Read::NotShowing;
        }
        let bounds = self.uia.bounds(el);
        // the windows themselves are never skipped; below them, what is outside the visible area is
        if depth > 1 && clip.is_some_and(|c| off_screen(bounds, c)) {
            return Read::ScrolledOut;
        }
        *budget = budget.saturating_sub(1);
        let control = self.uia.control_type(el);
        let role = ax_role(control, self.uia.is_multiline(el));
        let child_clip = clip.map(|c| clip_for_children(depth, role, bounds, c));
        let mut node = Node::new(id.clone(), role);
        node.bounds = bounds;
        node.title = self.uia.name(el).unwrap_or_default();
        node.value = readable_value(&*self.uia, el, role);
        let kids = self.uia.children(el).unwrap_or_default();
        if depth >= MAX_DEPTH {
            node.collapsed = kids.len(); // at least this many: what is below was not read
        } else {
            for (i, c) in kids.iter().enumerate() {
                if *budget == 0 {
                    node.collapsed += kids.len() - i; // siblings cut by the node budget
                    break;
                }
                match self.build(c, child_id(&id, i), depth + 1, budget, child_clip) {
                    Read::Node(n) => node.children.push(n),
                    Read::ScrolledOut => node.collapsed += 1,
                    Read::NotShowing => {} // left out silently, as before
                }
            }
        }
        Read::Node(node)
    }

    fn read(&self, app: &str, prune: bool) -> Result<Node, ErrorCode> {
        let windows = self.uia.windows(app)?;
        if windows.is_empty() {
            return Err(ErrorCode::NotFound);
        }
        let mut budget = MAX_NODES;
        let mut node = Node::new("", "AXApplication");
        node.title = app.to_string();
        for (i, w) in windows.iter().enumerate() {
            if budget == 0 {
                break;
            }
            if let Read::Node(n) = self.build(w, child_id("", i), 1, &mut budget, prune.then_some(None)) {
                node.children.push(n);
            }
        }
        Ok(node)
    }
}

/// What reading one element came to.
enum Read {
    Node(Node),
    /// Off-screen by UI Automation's own flag: out of the agent's view, not counted.
    NotShowing,
    /// On screen, but outside the window or scrolled out of its scroll area, in the compact view: counted.
    ScrolledOut,
}

fn visible(offscreen: Option<bool>) -> bool {
    offscreen != Some(true)
}

/// The text a read would show: a text field or area that has a value, never a password.
/// One rule for the tree and for events.
fn readable_value<B: Uia>(uia: &B, el: &El, role: &str) -> Option<String> {
    if !matches!(role, "AXTextField" | "AXTextArea") || uia.is_password(el) || !uia.can_value(el) {
        return None;
    }
    uia.value(el)
}

fn id_of<B: Uia>(uia: &B, windows: &[El], target: &El) -> Option<String> {
    fn go<B: Uia>(uia: &B, el: &El, target: &El, id: String, depth: usize, budget: &mut usize) -> Option<String> {
        if el == target {
            return Some(id);
        }
        if depth >= MAX_DEPTH {
            return None;
        }
        for (i, c) in uia.children(el).unwrap_or_default().iter().enumerate() {
            if *budget == 0 {
                return None;
            }
            *budget -= 1;
            if let Some(found) = go(uia, c, target, child_id(&id, i), depth + 1, budget) {
                return Some(found);
            }
        }
        None
    }
    let mut budget = MAX_NODES;
    for (i, w) in windows.iter().enumerate() {
        if let Some(found) = go(uia, w, target, child_id("", i), 1, &mut budget) {
            return Some(found);
        }
    }
    None
}

fn translate<B: Uia>(uia: &B, app: &str, raw: &RawEvent) -> Option<Event> {
    if raw.kind == "window_close" {
        return Some(Event::new(app, EventKind::ElementDestroyed));
    }
    let kind = match raw.kind.as_str() {
        "window_open" => EventKind::WindowCreated,
        "focus" => EventKind::FocusChanged,
        "value" => EventKind::ValueChanged,
        "name" => EventKind::TitleChanged,
        _ => return None,
    };
    // Find the element in the tree *before* asking anything about it: the bus can only answer for
    // elements it has enumerated, and an unanswered question reads as "visible, not a password,
    // role unknown". An element we cannot place in the tree is one the agent could never address,
    // so it is dropped rather than described from defaults.
    let windows = uia.windows(app).unwrap_or_default();
    let id = id_of(uia, &windows, &raw.source);
    if id.is_none() && kind != EventKind::WindowCreated {
        return None;
    }
    if kind != EventKind::WindowCreated && !visible(uia.is_offscreen(&raw.source)) {
        return None;
    }
    let role = ax_role(uia.control_type(&raw.source), uia.is_multiline(&raw.source));
    let mut e = Event::new(app, kind).with_role(role);
    if let Some(id) = id {
        e = e.with_id(id);
    }
    if let Some(name) = uia.name(&raw.source).filter(|n| !n.is_empty()) {
        e = e.with_title(name);
    }
    if kind == EventKind::ValueChanged {
        if let Some(text) = readable_value(uia, &raw.source, role) {
            e = e.with_value(snippet(&text, 200));
        }
    }
    Some(e)
}

impl<B: Uia + 'static> Platform for UiaPlatform<B> {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> { self.read(app, false) }

    /// The compact view also leaves out what is scrolled out of view (counted in `collapsed`); with
    /// `menus` everything that is on screen is read.
    fn tree_view(&self, app: &str, menus: bool) -> Result<Node, ErrorCode> {
        let t = self.read(app, !menus)?;
        Ok(if menus { t } else { t.compact() })
    }

    fn act(&self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        match action {
            Action::Click(ElementId(id)) => {
                let el = self.resolve(app, id)?;
                if !self.uia.can_invoke(&el) {
                    return Err(ErrorCode::Unsupported);
                }
                self.uia.invoke(&el)?;
                Ok(Outcome::new(format!("pressed {id}; effect not read back"), false))
            }
            Action::AppendText(ElementId(id), text) => {
                let el = self.resolve(app, id)?;
                // SetValue replaces the whole value, so append is "read, concatenate, write, read back".
                if !self.uia.can_value(&el) || self.uia.is_password(&el) {
                    return Err(ErrorCode::Unsupported);
                }
                let before = self.uia.value(&el).unwrap_or_default();
                let want = format!("{before}{text}");
                self.uia.set_value(&el, &want)?;
                let after = self.uia.value(&el).unwrap_or_default();
                if after == want {
                    Ok(Outcome::new(format!("appended to {id}; verified"), true).with_diff(snippet(&before, 200), snippet(&after, 200)))
                } else {
                    Err(ErrorCode::VerifyFailed)
                }
            }
            Action::Perform(..) | Action::TypeText(_) | Action::Key(_) | Action::Launch { .. } | Action::Activate | Action::Menu { .. } | Action::Undo | Action::Pointer(_) => Err(ErrorCode::Unsupported),
            Action::SetValue(ElementId(id), text) => {
                let el = self.resolve(app, id)?;
                if !self.uia.can_value(&el) || self.uia.is_password(&el) {
                    return Err(ErrorCode::Unsupported);
                }
                let before = self.uia.value(&el).unwrap_or_default();
                self.uia.set_value(&el, text)?;
                let after = self.uia.value(&el).unwrap_or_default();
                if after == *text {
                    Ok(Outcome::new(format!("set {id}; verified"), true).with_diff(snippet(&before, 200), snippet(&after, 200)))
                } else {
                    Err(ErrorCode::VerifyFailed)
                }
            }
        }
    }

    fn apps(&self) -> Result<Vec<String>, ErrorCode> {
        let mut names = self.uia.app_names()?;
        names.sort();
        names.dedup();
        Ok(names)
    }

    fn frontmost(&self) -> Option<String> {
        self.uia.foreground().filter(|n| !n.is_empty())
    }

    fn subscribe(&self, app: &str, sink: EventSink) -> Result<Subscription, ErrorCode> {
        if self.uia.windows(app)?.is_empty() {
            return Err(ErrorCode::NotFound);
        }
        let (uia, name) = (Arc::clone(&self.uia), app.to_string());
        // UI Automation and the WinEvent hook can both report the same change. An event identical to
        // the one just delivered adds nothing (it describes the same state), so it is dropped.
        let last: Mutex<Option<(Event, Instant)>> = Mutex::new(None);
        let cancel = self.uia.watch(
            app,
            Box::new(move |raw| {
                let Some(e) = translate(&*uia, &name, &raw) else { return };
                {
                    let mut l = last.lock().unwrap_or_else(|p| p.into_inner());
                    if l.as_ref().is_some_and(|(prev, at)| *prev == e && at.elapsed() < DUPLICATE_WINDOW) {
                        return;
                    }
                    *l = Some((e.clone(), Instant::now()));
                }
                sink(e);
            }),
        )?;
        Ok(Subscription::new(cancel))
    }

    fn diagnostics(&self) -> Vec<Check> {
        let mut d = self.uia.diagnostics();
        d.push(match self.frontmost() {
            Some(app) => Check::new("focus detection", true, format!("active window belongs to {app}")),
            None => Check::new(
                "focus detection",
                true,
                "no window is active: focus_steals reads 0 (blind) until one is",
            ),
        });
        d
    }
}

/// An in-memory UI Automation tree for tests: this crate's own, and the conformance suite's (feature `testing`).
#[cfg(any(test, feature = "testing"))]
pub mod mock {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Clone)]
    pub struct Item {
        pub name: String,
        pub control: u32,
        pub password: bool,
        pub offscreen: Option<bool>,
        pub multiline: bool,
        pub value: Option<String>,
        pub can_value: bool,
        pub can_invoke: bool,
        pub children: Vec<usize>,
        /// What `BoundingRectangle` answers (screen coordinates); `None` for an element that has none.
        pub rect: Option<Bounds>,
    }

    impl Default for Item {
        fn default() -> Self {
            Self {
                name: String::new(),
                control: GROUP_PLACEHOLDER,
                password: false,
                offscreen: Some(false),
                multiline: false,
                value: None,
                can_value: false,
                can_invoke: false,
                children: vec![],
                rect: None,
            }
        }
    }

    const GROUP_PLACEHOLDER: u32 = 50026;

    pub struct Mock {
        pub items: Mutex<Vec<Item>>,
        /// (process name, window indexes). Names are already without `.exe`.
        pub apps: Vec<(String, Vec<usize>)>,
        pub foreground: Mutex<Option<String>>,
        pub swallow_sets: bool,
        pub invokes: Mutex<HashMap<usize, u32>>,
        pub watchers: Arc<Mutex<Vec<Option<RawSink>>>>,
        pub refuse_watch: bool,
        /// Behave like the real bus: only elements that have been enumerated can be asked about; for
        /// any other the attribute questions come back as their defaults.
        pub cold: bool,
        pub seen: Mutex<std::collections::HashSet<usize>>,
        /// How many times `bounds` was asked, so a test can pin the cost of geometry.
        pub rect_calls: std::sync::atomic::AtomicUsize,
    }

    impl Mock {
        pub fn new(items: Vec<Item>, apps: Vec<(String, Vec<usize>)>) -> Self {
            Mock {
                items: Mutex::new(items),
                apps,
                foreground: Mutex::new(None),
                swallow_sets: false,
                invokes: Mutex::new(HashMap::new()),
                watchers: Default::default(),
                refuse_watch: false,
                cold: false,
                seen: Default::default(),
                rect_calls: Default::default(),
            }
        }
        fn known(&self, e: &El) -> bool {
            !self.cold || self.seen.lock().unwrap().contains(&idx(e))
        }
        fn see(&self, e: &El) {
            self.seen.lock().unwrap().insert(idx(e));
        }
        pub fn fire(&self, kind: &str, source: usize) {
            for w in self.watchers.lock().unwrap().iter().flatten() {
                w(RawEvent { kind: kind.into(), source: el(source) });
            }
        }
        pub fn live_watchers(&self) -> usize {
            self.watchers.lock().unwrap().iter().flatten().count()
        }
        pub fn item(&self, i: usize) -> Option<Item> {
            self.items.lock().unwrap().get(i).cloned()
        }
    }

    fn idx(el: &El) -> usize {
        el.parse().unwrap_or(usize::MAX)
    }
    fn el(i: usize) -> El {
        i.to_string()
    }

    impl Uia for Mock {
        fn windows(&self, app: &str) -> Result<Vec<El>, ErrorCode> {
            let w: Vec<El> = self.apps.iter().find(|(n, _)| n == app).map(|(_, w)| w.iter().copied().map(el).collect()).unwrap_or_default();
            w.iter().for_each(|e| self.see(e));
            Ok(w)
        }
        fn app_names(&self) -> Result<Vec<String>, ErrorCode> {
            Ok(self.apps.iter().map(|(n, _)| n.clone()).collect())
        }
        fn name(&self, e: &El) -> Option<String> {
            if !self.known(e) { return None; }
            self.item(idx(e)).map(|i| i.name)
        }
        fn control_type(&self, e: &El) -> u32 {
            if !self.known(e) { return 0; }
            self.item(idx(e)).map(|i| i.control).unwrap_or(0)
        }
        fn is_offscreen(&self, e: &El) -> Option<bool> {
            if !self.known(e) { return None; }
            self.item(idx(e)).and_then(|i| i.offscreen)
        }
        fn bounds(&self, e: &El) -> Option<Bounds> {
            self.rect_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if !self.known(e) { return None; }
            // like the real bus: an empty rectangle is "not known"
            self.item(idx(e)).and_then(|i| i.rect).filter(Bounds::has_area)
        }
        fn is_password(&self, e: &El) -> bool {
            self.known(e) && self.item(idx(e)).is_some_and(|i| i.password)
        }
        fn is_multiline(&self, e: &El) -> bool {
            self.known(e) && self.item(idx(e)).is_some_and(|i| i.multiline)
        }
        fn children(&self, e: &El) -> Result<Vec<El>, ErrorCode> {
            let kids: Vec<El> = self.item(idx(e)).ok_or(ErrorCode::NotFound)?.children.into_iter().map(el).collect();
            kids.iter().for_each(|k| self.see(k));
            Ok(kids)
        }
        fn value(&self, e: &El) -> Option<String> {
            if !self.known(e) { return None; }
            let i = self.item(idx(e))?;
            if i.password {
                None
            } else {
                i.value
            }
        }
        fn can_value(&self, e: &El) -> bool {
            self.known(e) && self.item(idx(e)).is_some_and(|i| i.can_value)
        }
        fn set_value(&self, e: &El, text: &str) -> Result<(), ErrorCode> {
            if self.swallow_sets {
                return Ok(());
            }
            let mut items = self.items.lock().unwrap();
            let it = items.get_mut(idx(e)).ok_or(ErrorCode::NotFound)?;
            it.value = Some(text.to_string());
            Ok(())
        }
        fn can_invoke(&self, e: &El) -> bool {
            self.item(idx(e)).is_some_and(|i| i.can_invoke)
        }
        fn invoke(&self, e: &El) -> Result<(), ErrorCode> {
            *self.invokes.lock().unwrap().entry(idx(e)).or_default() += 1;
            Ok(())
        }
        fn foreground(&self) -> Option<String> {
            self.foreground.lock().unwrap().clone()
        }
        fn diagnostics(&self) -> Vec<Check> {
            vec![Check::new("mock uia", true, "in-memory")]
        }
        fn watch(&self, app: &str, sink: RawSink) -> Result<Box<dyn FnOnce() + Send>, ErrorCode> {
            if self.refuse_watch || self.windows(app)?.is_empty() {
                return Err(ErrorCode::Unavailable);
            }
            let slot = {
                let mut w = self.watchers.lock().unwrap();
                w.push(Some(sink));
                w.len() - 1
            };
            let all = Arc::clone(&self.watchers);
            Ok(Box::new(move || all.lock().unwrap()[slot] = None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::*;
    use super::*;
    use crate::roles::{BUTTON, EDIT, TEXT, WINDOW};
    use std::sync::Mutex;

    fn item(name: &str, control: u32, kids: &[usize]) -> Item {
        Item { name: name.into(), control, children: kids.to_vec(), ..Item::default() }
    }

    /// "Notepad" -> window "Doc" -> [Save, hidden Ghost, multiline Body, password, label]
    fn app() -> Mock {
        let items = vec![
            Item { name: "Doc".into(), control: WINDOW, children: vec![1, 2, 3, 4, 5], ..Item::default() },
            Item { can_invoke: true, ..item("Save", BUTTON, &[]) },
            Item { offscreen: Some(true), ..item("Ghost", BUTTON, &[]) },
            Item {
                multiline: true,
                can_value: true,
                value: Some("héllo".into()),
                ..item("Body", EDIT, &[])
            },
            Item {
                password: true,
                can_value: true,
                value: Some("s3cret".into()),
                ..item("Password", EDIT, &[])
            },
            item("Status", TEXT, &[]),
            item("OtherWin", WINDOW, &[]),
        ];
        Mock::new(items, vec![("Notepad".into(), vec![0]), ("Other".into(), vec![6])])
    }

    fn platform() -> UiaPlatform<Mock> {
        UiaPlatform::new(app())
    }

    #[test]
    fn the_tree_uses_shared_roles_hides_what_is_offscreen_and_never_reads_passwords() {
        let t = platform().tree("Notepad").unwrap();
        assert_eq!((t.role.as_str(), t.title.as_str()), ("AXApplication", "Notepad"));
        let win = &t.children[0];
        assert_eq!((win.id.as_str(), win.role.as_str()), ("0", "AXWindow"));
        let titles: Vec<_> = win.children.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Save", "Body", "Password", "Status"], "Ghost is off-screen");
        let body = t.find("AXTextArea", Some("Body")).unwrap();
        assert_eq!(body.value.as_deref(), Some("héllo"));
        let pw = t.find("AXTextField", Some("Password")).unwrap();
        assert_eq!(pw.value, None);
        assert!(!format!("{t:?}").contains("s3cret"));
    }

    #[test]
    fn an_element_with_no_offscreen_answer_is_kept() {
        let p = platform();
        p.uia.items.lock().unwrap()[2].offscreen = None; // Ghost: property unavailable
        let titles: Vec<_> = p.tree("Notepad").unwrap().children[0].children.iter().map(|c| c.title.clone()).collect();
        assert!(titles.iter().any(|t| t == "Ghost"));
    }

    #[test]
    fn ids_follow_source_positions_even_when_a_sibling_is_hidden() {
        let t = platform().tree("Notepad").unwrap();
        assert_eq!(t.find("AXButton", Some("Save")).unwrap().id, "0.0");
        assert_eq!(t.find("AXTextArea", Some("Body")).unwrap().id, "0.2");
        assert_eq!(t.find("AXStaticText", Some("Status")).unwrap().id, "0.4");
        let p = platform();
        let o = p.act("Notepad", &Action::AppendText(ElementId("0.2".into()), " world".into())).unwrap();
        assert!(o.verified);
        assert_eq!(p.uia.item(3).unwrap().value.as_deref(), Some("héllo world"));
    }

    #[test]
    fn append_reads_the_whole_value_back_and_keeps_characters() {
        let p = platform();
        let o = p.act("Notepad", &Action::AppendText(ElementId("0.2".into()), "!".into())).unwrap();
        assert_eq!((o.before.as_deref(), o.after.as_deref()), (Some("héllo"), Some("héllo!")));
        assert!(o.verified);
    }

    #[test]
    fn a_write_that_does_not_stick_is_a_verify_failure() {
        let mut m = app();
        m.swallow_sets = true;
        let p = UiaPlatform::new(m);
        assert_eq!(
            p.act("Notepad", &Action::AppendText(ElementId("0.2".into()), "x".into())).unwrap_err(),
            ErrorCode::VerifyFailed
        );
    }

    #[test]
    fn passwords_non_editable_things_and_missing_elements_are_refused() {
        let p = platform();
        let append = |id: &str| p.act("Notepad", &Action::AppendText(ElementId(id.into()), "x".into()));
        assert_eq!(append("0.3").unwrap_err(), ErrorCode::Unsupported, "password field");
        assert_eq!(append("0.0").unwrap_err(), ErrorCode::Unsupported, "a button is not text");
        assert_eq!(append("0.4").unwrap_err(), ErrorCode::Unsupported, "a label is not editable");
        assert_eq!(append("9.9").unwrap_err(), ErrorCode::NotFound);
        assert_eq!(append("a.b").unwrap_err(), ErrorCode::InvalidInput);
        assert_eq!(p.uia.item(4).unwrap().value.as_deref(), Some("s3cret"), "unchanged");
    }

    #[test]
    fn click_reports_unverified() {
        let p = platform();
        let o = p.act("Notepad", &Action::Click(ElementId("0.0".into()))).unwrap();
        assert!(!o.verified);
        assert_eq!(p.uia.invokes.lock().unwrap().get(&1), Some(&1));
        assert_eq!(
            p.act("Notepad", &Action::Click(ElementId("0.4".into()))).unwrap_err(),
            ErrorCode::Unsupported
        );
    }

    #[test]
    fn apps_are_found_by_exact_name_only() {
        let p = platform();
        assert!(p.tree("Other").is_ok());
        for bad in ["notepad", "Note", "Note.ad", "Notepad.exe", ".*", "", "Notepad "] {
            assert_eq!(p.tree(bad).unwrap_err(), ErrorCode::NotFound, "{bad:?}");
        }
    }

    #[test]
    fn diagnostics_say_plainly_when_focus_is_blind() {
        let d = platform().diagnostics();
        assert!(d.iter().any(|c| c.name == "focus detection" && c.detail.contains("blind")));
        assert!(d.iter().all(|c| c.ok));
    }

    #[test]
    fn frontmost_is_the_foreground_process_name() {
        let p = platform();
        assert_eq!(p.frontmost(), None);
        *p.uia.foreground.lock().unwrap() = Some("Notepad".into());
        assert_eq!(p.frontmost().as_deref(), Some("Notepad"));
        let d = p.diagnostics();
        assert!(d.iter().any(|c| c.name == "focus detection" && c.detail.contains("Notepad")));
    }

    fn collect(p: &UiaPlatform<Mock>) -> (Subscription, Arc<Mutex<Vec<Event>>>) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = Arc::clone(&got);
        (p.subscribe("Notepad", Arc::new(move |e| g.lock().unwrap().push(e))).unwrap(), got)
    }

    #[test]
    fn raw_events_become_ours_with_the_same_ids_the_tree_uses() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 3);
        p.uia.fire("focus", 1);
        p.uia.fire("name", 5);
        p.uia.fire("window_open", 0);
        let got = got.lock().unwrap();
        let kinds: Vec<_> = got.iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [EventKind::ValueChanged, EventKind::FocusChanged, EventKind::TitleChanged, EventKind::WindowCreated]);
        assert_eq!((got[0].id.as_deref(), got[0].value.as_deref()), (Some("0.2"), Some("héllo")));
        assert_eq!(got[0].role.as_deref(), Some("AXTextArea"));
        assert_eq!(got[1].id.as_deref(), Some("0.0"));
        assert_eq!(got[1].title.as_deref(), Some("Save"));
        assert!(got.iter().all(|e| e.app == "Notepad"));
    }

    #[test]
    fn passwords_never_leak_through_events_and_uninteresting_kinds_are_dropped() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 4);
        p.uia.fire("bounds", 1);
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].kind, EventKind::ValueChanged);
        assert_eq!(got[0].value, None);
        assert!(!format!("{got:?}").contains("s3cret"));
    }

    #[test]
    fn events_never_say_more_than_a_read_would() {
        let p = platform();
        {
            let mut items = p.uia.items.lock().unwrap();
            items[2].offscreen = Some(false);
            items[2].control = EDIT;
            items[2].can_value = true;
            items[2].value = Some("hidden secret".into());
            items[2].name = "Ghost".into();
            // put it back off-screen: a read hides it, so an event must too
            items[2].offscreen = Some(true);
            items[5].value = Some("label text".into());
            items[5].can_value = false;
        }
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 2);
        p.uia.fire("value", 5);
        let got = got.lock().unwrap();
        assert!(!format!("{got:?}").contains("hidden secret"), "{got:?}");
        assert!(!format!("{got:?}").contains("Ghost"), "{got:?}");
        assert!(!format!("{got:?}").contains("label text"), "{got:?}");
        assert_eq!(got.len(), 1, "the label's change is reported, but without any text");
        assert_eq!(got[0].value, None);
    }

    fn cold_platform() -> UiaPlatform<Mock> {
        let mut m = app();
        m.cold = true;
        UiaPlatform::new(m)
    }

    #[test]
    fn the_first_event_for_an_element_still_has_its_real_role_and_id() {
        // the bus only knows elements it has enumerated; an event must not be described from defaults
        let p = cold_platform();
        let (_sub, got) = collect(&p);
        p.uia.fire("focus", 3);
        p.uia.fire("value", 1);
        let got = got.lock().unwrap();
        assert_eq!((got[0].role.as_deref(), got[0].id.as_deref()), (Some("AXTextArea"), Some("0.2")), "{got:?}");
        assert_eq!((got[1].role.as_deref(), got[1].title.as_deref()), (Some("AXButton"), Some("Save")), "{got:?}");
    }

    #[test]
    fn a_cold_bus_cannot_make_events_say_more_than_a_read_would() {
        let p = cold_platform();
        {
            let mut items = p.uia.items.lock().unwrap();
            items[2].control = EDIT; // the hidden one is a text field holding text
            items[2].can_value = true;
            items[2].value = Some("hidden secret".into());
        }
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 2); // hidden (offscreen)
        p.uia.fire("value", 4); // the password
        let got = got.lock().unwrap();
        assert!(!format!("{got:?}").contains("hidden secret"), "{got:?}");
        assert!(!format!("{got:?}").contains("s3cret"), "{got:?}");
        assert!(got.iter().all(|e| e.value.is_none()), "{got:?}");
        assert_eq!(got.len(), 1, "only the password edit is announced, without text: {got:?}");
    }

    #[test]
    fn an_element_outside_the_tree_is_dropped_not_described() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 99);
        assert!(got.lock().unwrap().is_empty());
    }

    #[test]
    fn one_change_seen_by_two_listeners_is_one_event_but_a_new_state_is_not_swallowed() {
        let p = platform();
        let (_sub, got) = collect(&p);
        p.uia.fire("value", 3);
        p.uia.fire("value", 3); // the second listener reporting the same change
        assert_eq!(got.lock().unwrap().len(), 1);
        p.uia.items.lock().unwrap()[3].value = Some("héllo!".into());
        p.uia.fire("value", 3); // same element, new text, straight away: must come through
        assert_eq!(got.lock().unwrap().len(), 2);
        assert_eq!(got.lock().unwrap()[1].value.as_deref(), Some("héllo!"));
        std::thread::sleep(DUPLICATE_WINDOW + Duration::from_millis(50));
        p.uia.fire("value", 3); // identical state again, but later: a real second change event
        assert_eq!(got.lock().unwrap().len(), 3);
    }

    #[test]
    fn closing_is_reported_without_an_id_and_unsubscribing_stops_delivery() {
        let p = platform();
        let (sub, got) = collect(&p);
        p.uia.fire("window_close", 0);
        assert_eq!(got.lock().unwrap().iter().map(|e| (e.kind, e.id.clone())).collect::<Vec<_>>(), vec![(EventKind::ElementDestroyed, None)]);
        assert_eq!(p.uia.live_watchers(), 1);
        drop(sub);
        assert_eq!(p.uia.live_watchers(), 0, "dropping the subscription cancels the watch");
        p.uia.fire("window_open", 0);
        assert_eq!(got.lock().unwrap().len(), 1, "nothing after unsubscribe");
    }

    #[test]
    fn subscribing_needs_a_real_app_and_a_bus_that_agrees() {
        let p = platform();
        assert_eq!(p.subscribe("Nope", Arc::new(|_| {})).err(), Some(ErrorCode::NotFound));
        let mut m = app();
        m.refuse_watch = true;
        assert_eq!(UiaPlatform::new(m).subscribe("Notepad", Arc::new(|_| {})).err(), Some(ErrorCode::Unavailable));
    }

    fn at(mut it: Item, x: i32, y: i32, w: i32, h: i32) -> Item { it.rect = Some(Bounds::new(x, y, w, h)); it }

    /// "Geo" -> window "Win" (0,0 800x600) -> [pane "Files" (0,100 400x200) -> [list (0,-1000 400x5000) -> ["in view" y110, "in view too" y250, "below" y400, "above" y-500]], "Footer" y560, "Beyond" y900, "Unplaced" (no rect)]; second window "Far"
    fn geo() -> UiaPlatform<Mock> {
        let label = |name: &str, y: i32| at(item(name, TEXT, &[]), 10, y, 100, 20);
        let items = vec![
            at(item("Win", WINDOW, &[1, 7, 8, 9]), 0, 0, 800, 600),
            at(item("Files", crate::roles::PANE, &[2]), 0, 100, 400, 200),
            at(item("List", crate::roles::LIST, &[3, 4, 5, 6]), 0, -1000, 400, 5000),
            label("in view", 110),
            label("in view too", 250),
            label("below", 400),
            label("above", -500),
            label("Footer", 560),
            label("Beyond", 900),
            item("Unplaced", TEXT, &[]),
            at(item("Far", WINDOW, &[]), 5000, 5000, 300, 300),
        ];
        UiaPlatform::new(Mock::new(items, vec![("Geo".into(), vec![0, 10])]))
    }

    fn titles(n: &Node) -> Vec<String> {
        let mut out = vec![];
        fn go(n: &Node, out: &mut Vec<String>) { out.push(n.title.clone()); n.children.iter().for_each(|c| go(c, out)); }
        go(n, &mut out);
        out
    }

    #[test]
    fn bounds_are_filled_from_the_rectangle_and_unknown_ones_stay_empty() {
        let t = geo().tree("Geo").unwrap();
        assert_eq!(t.find("AXWindow", Some("Win")).unwrap().bounds, Some(Bounds::new(0, 0, 800, 600)));
        assert_eq!(t.find("AXStaticText", Some("Footer")).unwrap().bounds, Some(Bounds::new(10, 560, 100, 20)));
        assert_eq!(t.find("AXStaticText", Some("Unplaced")).unwrap().bounds, None);
        assert_eq!(t.bounds, None, "the application node has no rectangle of its own");
        let p = geo();
        p.uia.items.lock().unwrap()[7].rect = Some(Bounds::new(0, 0, 0, 0)); // UI Automation's empty rectangle
        assert_eq!(p.tree("Geo").unwrap().find("AXStaticText", Some("Footer")).unwrap().bounds, None);
    }

    #[test]
    fn the_full_view_keeps_what_is_scrolled_out_of_view() {
        let p = geo();
        for t in [p.tree("Geo").unwrap(), p.tree_view("Geo", true).unwrap()] {
            let all = titles(&t);
            for kept in ["below", "above", "Beyond", "Far", "in view"] { assert!(all.iter().any(|x| x == kept), "{kept} in {all:?}"); }
            assert!(!t.render().contains("hidden"), "{}", t.render());
        }
    }

    #[test]
    fn the_compact_view_leaves_out_what_is_outside_the_window_or_scrolled_out_and_counts_it() {
        let t = geo().tree_view("Geo", false).unwrap();
        let all = titles(&t);
        for gone in ["below", "above", "Beyond"] { assert!(!all.iter().any(|x| x == gone), "{gone} should be pruned: {all:?}"); }
        for kept in ["in view", "in view too", "Footer", "Unplaced", "Win", "Far"] { assert!(all.iter().any(|x| x == kept), "{kept} in {all:?}"); }
        assert_eq!(t.find("AXList", None).unwrap().collapsed, 2, "rows outside the pane's viewport");
        assert_eq!(t.find("AXWindow", Some("Win")).unwrap().collapsed, 1, "Beyond");
        assert!(t.render().contains("AXWindow \"Win\" (+1 hidden)"), "{}", t.render());
        assert_eq!(t.find("AXStaticText", Some("in view too")).unwrap().id, "0.0.0.1");
        assert_eq!(t.find("AXStaticText", Some("Footer")).unwrap().id, "0.1");
    }

    #[test]
    fn a_window_is_never_pruned_and_a_tall_list_does_not_widen_its_scroll_area() {
        let t = geo().tree_view("Geo", false).unwrap();
        assert!(t.find("AXWindow", Some("Far")).is_some(), "a window far off screen is still a window");
        assert!(t.find("AXStaticText", Some("below")).is_none(), "inside the list's own huge rectangle, outside the pane's");
    }

    #[test]
    fn an_element_whose_rectangle_is_not_known_is_kept_in_the_compact_view() {
        let p = geo();
        p.uia.items.lock().unwrap()[0].rect = None; // the window says nothing: no area to compare with
        assert!(titles(&p.tree_view("Geo", false).unwrap()).iter().any(|x| x == "Beyond"));
    }

    #[test]
    fn pruning_saves_the_node_budget_and_the_budget_still_cuts_what_is_in_view() {
        let n = MAX_NODES + 100;
        let kids: Vec<usize> = (1..1 + n + 5).collect();
        let mut items = vec![at(item("Win", WINDOW, &kids), 0, 0, 800, 600)];
        for i in 0..n { items.push(at(item(&format!("off{i}"), TEXT, &[]), 0, 1000 + i as i32, 50, 10)); }
        for i in 0..5 { items.push(at(item(&format!("on{i}"), TEXT, &[]), 0, 10 * i, 50, 10)); }
        let p = UiaPlatform::new(Mock::new(items, vec![("Big".into(), vec![0])]));
        let compact = p.tree_view("Big", false).unwrap();
        assert_eq!(compact.children[0].children.len(), 5, "off-screen nodes cost no budget");
        assert_eq!(compact.children[0].collapsed, n);
        let full = p.tree("Big").unwrap();
        assert_eq!(full.count() - 1, MAX_NODES, "budget unchanged (the application node is not counted)");
        assert!(full.children[0].collapsed > 0, "and the cut is not silent");
    }

    #[test]
    fn geometry_costs_one_rectangle_read_per_element_read_and_none_for_what_is_off_screen() {
        let p = geo();
        p.uia.items.lock().unwrap()[9].offscreen = Some(true); // "Unplaced"
        let calls = || p.uia.rect_calls.load(std::sync::atomic::Ordering::Relaxed);
        let t = p.tree("Geo").unwrap();
        assert_eq!(calls(), t.count() - 1, "every window and element read, once; the application node is synthetic");
        let before = calls();
        let c = p.tree_view("Geo", false).unwrap();
        let skipped = c.find("AXWindow", Some("Win")).unwrap().collapsed + c.find("AXList", None).unwrap().collapsed;
        assert_eq!(calls() - before, c.count() - 1 + skipped);
    }

    #[test]
    fn a_deep_tree_is_cut_off_safely() {
        let mut items = vec![item("n0", WINDOW, &[])];
        for i in 1..=30 {
            items.push(item(&format!("n{i}"), 50026, &[]));
        }
        for (i, it) in items.iter_mut().enumerate().take(30) {
            it.children = vec![i + 1];
        }
        let p = UiaPlatform::new(Mock::new(items, vec![("Deep".into(), vec![0])]));
        let t = p.tree("Deep").unwrap();
        let mut depth = 0;
        let mut n = &t;
        while let Some(c) = n.children.first() {
            n = c;
            depth += 1;
        }
        assert_eq!(depth, MAX_DEPTH, "stopped at the depth limit");
        assert_eq!(n.collapsed, 1, "and the last node says something is below it, so the cut is not silent");
        assert_eq!(t.collapsed, 0, "nodes that were fully read say nothing");
    }
}
