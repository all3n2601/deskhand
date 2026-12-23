//! Text read from pixels (R2.6) through the engine, with a fake window and a fake recogniser: the empty-tree
//! fallback, the explicit `ocr` read, aiming a pointer at a text (found again in a fresh read, every gate on),
//! what a press or `set_value` answers, and what counts as reading. The pure parts (the conversion to points,
//! confidence, merging, order, the cap, the escaping) are tested in `ocr`.
use crate::ocr::{self, Observation, PixelRead, WindowRect};
use crate::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// The window the fake recogniser reads: 600x400 points at (100, 50).
const WIN: WindowRect = WindowRect { x: 100.0, y: 50.0, w: 600.0, h: 400.0 };

type Item = (String, f32, i32, i32, i32, i32);

/// What is on the fake screen: texts with a confidence and a box in screen points (top-left origin), how many
/// times the recogniser ran, and a way to make it fail.
#[derive(Clone, Default)]
struct Screen { items: Arc<Mutex<Vec<Item>>>, runs: Arc<AtomicUsize>, fail: Arc<Mutex<Option<ErrorCode>>> }

impl Screen {
    fn set(&self, items: &[(&str, i32, i32, i32, i32)]) {
        *self.items.lock().unwrap() = items.iter().map(|(t, x, y, w, h)| (t.to_string(), 0.9, *x, *y, *w, *h)).collect();
    }
    fn runs(&self) -> usize { self.runs.load(Ordering::SeqCst) }
}

impl PixelProvider for Screen {
    fn read(&self, app: &str) -> Result<Vec<Node>, ErrorCode> { self.read_region(app).map(|r| r.nodes) }
    fn read_region(&self, _: &str) -> Result<PixelRead, ErrorCode> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        if let Some(code) = *self.fail.lock().unwrap() { return Err(code); }
        // what Vision would say: a box as fractions of the window, from the bottom left
        let obs = self.items.lock().unwrap().iter().map(|(t, c, x, y, w, h)| Observation {
            text: t.clone(), confidence: *c,
            x: f64::from(*x - 100) / WIN.w, y: 1.0 - f64::from(*y - 50 + *h) / WIN.h, w: f64::from(*w) / WIN.w, h: f64::from(*h) / WIN.h,
        }).collect();
        Ok(ocr::build(obs, &WIN))
    }
}

/// An app whose tree the test controls, that records what reaches it.
struct Stage { tree: Rc<RefCell<Node>>, seen: Rc<RefCell<Vec<Action>>>, reject: Rc<Cell<Option<ErrorCode>>>, reads: Rc<Cell<usize>>, no_pixels: Rc<Cell<bool>> }

impl Platform for Stage {
    fn pixels_allowed(&self, _: &str) -> bool { !self.no_pixels.get() }
    fn tree(&self, _: &str) -> Result<Node, ErrorCode> { self.reads.set(self.reads.get() + 1); Ok(self.tree.borrow().clone()) }
    fn act(&self, _: &str, a: &Action) -> Result<Outcome, ErrorCode> {
        if let Some(code) = self.reject.get() { return Err(code); }
        self.seen.borrow_mut().push(a.clone());
        Ok(match a { Action::Pointer(p) => Outcome::new(format!("{}; effect not read back", p.describe()), false), _ => Outcome::new("did it", false) })
    }
}

struct Rig { e: Engine<Stage>, screen: Screen, tree: Rc<RefCell<Node>>, seen: Rc<RefCell<Vec<Action>>>, reject: Rc<Cell<Option<ErrorCode>>>, reads: Rc<Cell<usize>>, no_pixels: Rc<Cell<bool>> }

fn empty() -> Node { Node::new("", "AXApplication") }

fn words() -> [(&'static str, i32, i32, i32, i32); 4] {
    [("Start", 200, 100, 60, 20), ("Quit", 200, 160, 40, 20), ("Settings", 200, 220, 80, 20), ("Send", 400, 300, 40, 20)]
}

fn rig_with(tree: Node, build: impl FnOnce(Engine<Stage>) -> Engine<Stage>) -> Rig {
    let (tree, seen, reject, reads, no_pixels) = (Rc::new(RefCell::new(tree)), Rc::new(RefCell::new(vec![])), Rc::new(Cell::new(None)), Rc::new(Cell::new(0)), Rc::new(Cell::new(false)));
    let screen = Screen::default();
    screen.set(&words());
    let e = build(Engine::new(Stage { tree: tree.clone(), seen: seen.clone(), reject: reject.clone(), reads: reads.clone(), no_pixels: no_pixels.clone() }, Policy::deny(vec![])).with_pixels(Box::new(screen.clone())));
    Rig { e, screen, tree, seen, reject, reads, no_pixels }
}

fn rig() -> Rig { rig_with(empty(), |e| e) }

fn el(id: &str) -> Spot { Spot::Element(ElementId(id.into())) }
fn pt(x: i32, y: i32) -> Spot { Spot::Point { x, y } }
fn click(at: Spot) -> Action { Action::Pointer(Pointer::Click { at, button: Button::Left, count: 1 }) }
fn anchor(id: &str, rx: f64, ry: f64) -> Spot { Spot::Anchor(Anchor::new(ElementId(id.into()), rx, ry, 0).unwrap()) }
fn sent(r: &Rig) -> Vec<Action> { r.seen.borrow().clone() }
fn only_point(r: &Rig) -> Pointer { match sent(r).as_slice() { [Action::Pointer(p)] => p.clone(), o => panic!("{o:?}") } }

/// A tree with a real, positioned app in it (so the app is not an empty-tree app).
fn app_with(controls: &[(&str, Bounds)]) -> Node { app_in(Bounds::new(100, 50, 600, 400), controls) }

fn app_in(window: Bounds, controls: &[(&str, Bounds)]) -> Node {
    let mut win = Node::new("", "AXWindow").with_title("Doc");
    win.bounds = Some(window);
    win.children = controls.iter().map(|(t, b)| { let mut n = Node::new("", "AXButton").with_title(*t); n.bounds = Some(*b); n }).collect();
    let mut t = Node::new("", "AXApplication").with_children(vec![win]);
    t.assign_ids();
    t
}

// ---------------------------------------------------------------- the fallback and the tool

#[test]
fn an_empty_tree_is_read_from_pixels_in_reading_order_with_bounds_and_a_note() {
    let mut r = rig();
    let t = r.e.tree("Game").unwrap();
    let region = &t.children[0];
    assert_eq!((region.role.as_str(), region.id.as_str()), ("AXPixelRegion", "0"));
    assert_eq!(region.note.as_deref(), Some("read from pixels (OCR): text only, positions approximate"));
    assert_eq!(region.bounds, Some(Bounds::new(100, 50, 600, 400)));
    let texts: Vec<_> = region.children.iter().map(|n| (n.id.as_str(), n.role.as_str(), n.title.as_str())).collect();
    assert_eq!(texts, [("0.0", "AXPixelText", "Start"), ("0.1", "AXPixelText", "Quit"), ("0.2", "AXPixelText", "Settings"), ("0.3", "AXPixelText", "Send")]);
    assert_eq!(region.children[0].bounds, Some(Bounds::new(200, 100, 60, 20)));
    assert_eq!((r.e.metrics.pixel_fallbacks, r.e.metrics.pixel_reads), (1, 1));
    assert!(t.render().contains("-- read from pixels (OCR): text only, positions approximate"), "{}", t.render());
    // and what a model reads (the view drops lines that say nothing) keeps the region's own line, with its note
    let view = t.render_view_with(true);
    assert!(view.contains("[0] AXPixelRegion @100,50 600x400 -- read from pixels (OCR): text only, positions approximate"), "{view}");
    assert!(view.contains("[0.1] AXPixelText \"Quit\" @200,160 40x20"), "{view}");
}

#[test]
fn a_fallback_that_cannot_read_leaves_the_tree_empty_and_says_why() {
    let mut r = rig();
    *r.screen.fail.lock().unwrap() = Some(ErrorCode::PermissionDenied);
    let t = r.e.tree("Game").expect("an empty tree was never an error");
    assert!(t.children.is_empty());
    assert!(t.note.as_deref().unwrap().contains("needs Screen Recording"), "{:?}", t.note);
    assert_eq!(r.e.metrics.pixel_fallbacks, 0);
    // and it can be tried again
    *r.screen.fail.lock().unwrap() = None;
    assert_eq!(r.e.tree("Game").unwrap().children[0].children.len(), 4);
}

#[test]
fn an_app_with_a_partial_tree_is_never_read_from_pixels_by_a_tree_read() {
    let mut r = rig_with(app_with(&[("Open", Bounds::new(110, 60, 50, 20))]), |e| e);
    let t = r.e.tree("Game").unwrap();
    assert!(t.find("AXPixelRegion", None).is_none() && t.find("AXButton", Some("Open")).is_some());
    assert_eq!((r.screen.runs(), r.e.metrics.pixel_reads, r.e.metrics.pixel_fallbacks), (0, 0, 0), "OCR is for the empty tree only");
    // the explicit tool still works on it
    let CapResult::Pixels { tree } = r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap() else { panic!() };
    assert_eq!(tree.children.len(), 4);
    assert_eq!(r.screen.runs(), 1);
}

#[test]
fn the_ocr_tool_lists_texts_under_ids_of_its_own() {
    let mut r = rig();
    let CapResult::Pixels { tree } = r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap() else { panic!("not pixels") };
    assert_eq!((tree.role.as_str(), tree.id.as_str()), ("AXPixelRegion", ""));
    let ids: Vec<_> = tree.children.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["o0", "o1", "o2", "o3"], "not path ids: they cannot be taken for an accessibility id");
    assert_eq!(tree.children[3].title, "Send");
    assert_eq!(r.e.metrics.pixel_reads, 1);
    assert_eq!(r.e.metrics.pixel_fallbacks, 0, "that count is for the empty-tree fallback");
}

#[test]
fn a_platform_with_no_recogniser_answers_unsupported_and_says_where_it_does_exist() {
    let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![]));
    assert_eq!(e.capability(&Capability::Ocr { app: "TextEdit".into() }).unwrap_err(), ErrorCode::Unsupported);
    assert!(e.peek_detail().unwrap().contains("macOS"), "{:?}", e.peek_detail());
    assert_eq!(e.metrics.pixel_reads, 0);
}

#[test]
fn a_read_of_pixels_that_hid_texts_says_how_many() {
    let mut r = rig();
    let many: Vec<Item> = (0..ocr::MAX_NODES + 5).map(|i| (format!("t{i}"), 0.9, 110, 50 + (i as i32 % 380), 10, 2)).collect();
    // distinct rows would not fit 305 texts in 400 points: use distinct text and boxes that never merge
    *r.screen.items.lock().unwrap() = many.into_iter().enumerate().map(|(i, mut it)| { it.2 = 100 + (i as i32 % 55) * 10; it.3 = 50 + (i as i32 / 55) * 20; it }).collect();
    let CapResult::Pixels { tree } = r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap() else { panic!() };
    assert_eq!((tree.children.len(), tree.collapsed), (ocr::MAX_NODES, 5));
    assert!(tree.render().contains("(+5 hidden)"));
}

#[test]
fn a_page_the_browser_extension_serves_is_never_read_from_a_picture_of_its_window() {
    let mut r = rig();
    r.no_pixels.set(true); // what `Composite` says of an app the extension handles
    let t = r.e.tree("Game").unwrap();
    assert!(t.children.is_empty() && t.note.is_none(), "an empty tree stays an empty tree");
    assert_eq!(r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap_err(), ErrorCode::Unsupported);
    assert!(r.e.take_detail().unwrap().contains("site policy"));
    assert_eq!(r.screen.runs(), 0);
}

// ---------------------------------------------------------------- aiming a pointer at a text

#[test]
fn a_pixel_id_is_found_again_in_a_fresh_read_and_clicked_at_its_centre() {
    let mut r = rig();
    r.e.tree("Game").unwrap();
    let o = r.e.act("Game", &click(el("0.1"))).unwrap(); // "Quit" at (200, 160, 40, 20)
    assert_eq!(only_point(&r), Pointer::Click { at: pt(220, 170), button: Button::Left, count: 1 }, "what reaches the backend is a point");
    assert!(o.summary.contains("[ocr 0.1 -> (220, 170)]"), "{}", o.summary);
    assert!(!o.summary.contains("Quit"), "the result names the id, not the text");
    assert_eq!(r.screen.runs(), 2, "the read for the tree, and a fresh one for the click");
}

#[test]
fn it_is_never_the_old_position_that_is_clicked() {
    let mut r = rig();
    r.e.tree("Game").unwrap();
    // the window's content moved after the agent read it: Quit is somewhere else now
    r.screen.set(&[("Start", 200, 100, 60, 20), ("Quit", 340, 260, 40, 20), ("Settings", 200, 220, 80, 20), ("Send", 400, 300, 40, 20)]);
    r.e.act("Game", &click(el("0.1"))).unwrap();
    assert_eq!(only_point(&r), Pointer::Click { at: pt(360, 270), button: Button::Left, count: 1 });
}

#[test]
fn a_text_that_is_gone_or_ambiguous_is_refused_with_nothing_sent() {
    let mut r = rig();
    r.e.tree("Game").unwrap();
    r.screen.set(&[("Start", 200, 100, 60, 20), ("Settings", 200, 220, 80, 20)]);
    assert_eq!(r.e.act("Game", &click(el("0.1"))).unwrap_err(), ErrorCode::NotFound);
    assert!(r.e.take_detail().unwrap().contains("not in the window now"), "says why");
    // it reads the same in two places now, neither where it was
    r.screen.set(&[("Quit", 500, 100, 40, 20), ("Quit", 500, 300, 40, 20)]);
    assert_eq!(r.e.act("Game", &click(el("0.1"))).unwrap_err(), ErrorCode::Conflict);
    assert!(r.e.take_detail().unwrap().contains("2 places"));
    // one of them where it was: that one
    r.screen.set(&[("Quit", 205, 162, 40, 20), ("Quit", 500, 300, 40, 20)]);
    r.e.act("Game", &click(el("0.1"))).unwrap();
    assert_eq!(only_point(&r), Pointer::Click { at: pt(225, 172), button: Button::Left, count: 1 });
    assert_eq!(sent(&r).len(), 1, "the two refusals sent nothing");
}

#[test]
fn every_pointer_tool_and_an_anchor_aim_at_a_pixel_id_and_the_ocr_tools_ids_work_too() {
    let mut r = rig();
    let CapResult::Pixels { .. } = r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap() else { panic!() };
    let on = |p: Pointer| Action::Pointer(p);
    r.e.act("Game", &on(Pointer::Hover { at: el("o0") })).unwrap(); // Start (200, 100, 60, 20)
    r.e.act("Game", &on(Pointer::Scroll { at: el("o2"), dx: 0, dy: 3, unit: ScrollUnit::Lines })).unwrap(); // Settings (200, 220, 80, 20)
    r.e.act("Game", &on(Pointer::Drag { from: el("o0"), to: el("o1") })).unwrap(); // Start to Quit (200, 160, 40, 20)
    r.e.act("Game", &click(anchor("o2", 0.0, 0.0))).unwrap(); // the top left of Settings
    let seen: Vec<Pointer> = sent(&r).into_iter().map(|a| match a { Action::Pointer(p) => p, o => panic!("{o:?}") }).collect();
    assert_eq!(seen[0], Pointer::Hover { at: pt(230, 110) });
    assert_eq!(seen[1], Pointer::Scroll { at: pt(240, 230), dx: 0, dy: 3, unit: ScrollUnit::Lines });
    assert_eq!(seen[2], Pointer::Drag { from: pt(230, 110), to: pt(220, 170) });
    assert_eq!(seen[3], Pointer::Click { at: pt(200, 220), button: Button::Left, count: 1 });
    assert!(seen.iter().all(|p| p.spots().iter().all(|s| matches!(s, Spot::Point { .. }))), "no id reaches the backend");
    assert_eq!(r.screen.runs(), 1 + 4, "one read serves a whole drag");
}

#[test]
fn a_fallback_id_means_the_last_read_and_a_real_tree_clears_it() {
    let mut r = rig();
    r.e.tree("Game").unwrap();
    // the app now has a tree of its own, and the agent reads it: "0.1" is an accessibility path from now on
    *r.tree.borrow_mut() = app_with(&[("A", Bounds::new(110, 60, 50, 20)), ("B", Bounds::new(110, 90, 50, 20))]);
    r.e.tree("Game").unwrap();
    let runs = r.screen.runs();
    r.e.act("Game", &click(el("0.1"))).unwrap();
    assert_eq!(r.screen.runs(), runs, "no read of pixels: it is the button B");
    assert_eq!(only_point(&r), Pointer::Click { at: el("0.1"), button: Button::Left, count: 1 }, "passed through for the backend to resolve");
}

#[test]
fn a_press_or_a_value_change_on_a_pixel_id_is_unsupported_with_a_clear_message() {
    let mut r = rig();
    r.e.tree("Game").unwrap();
    for (name, a) in [
        ("press", Action::Click(ElementId("0.0".into()))),
        ("set_value", Action::SetValue(ElementId("0.0".into()), "x".into())),
        ("append_text", Action::AppendText(ElementId("0.0".into()), "x".into())),
        ("perform", Action::Perform(ElementId("0.0".into()), Verb::Focus)),
    ] {
        assert_eq!(r.e.act("Game", &a).unwrap_err(), ErrorCode::Unsupported, "{name}");
        let d = r.e.take_detail().unwrap();
        assert!(d.contains("read from pixels") && d.contains("click_at"), "{name}: {d}");
        let p = r.e.plan("Game", &a).unwrap();
        assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("unsupported")), "{name}: a dry run says the same");
    }
    assert!(sent(&r).is_empty());
    // ids of the ocr tool too
    r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap();
    assert_eq!(r.e.act("Game", &Action::Click(ElementId("o1".into()))).unwrap_err(), ErrorCode::Unsupported);
    assert!(sent(&r).is_empty());
}

#[test]
fn a_dry_run_finds_the_text_and_sends_nothing() {
    let mut r = rig();
    r.e.tree("Game").unwrap();
    let p = r.e.plan("Game", &click(el("0.1"))).unwrap();
    assert_eq!(p.verdict, PlanVerdict::Would, "{}", p.render());
    assert!(p.render().contains("(0.1 -> (220, 170))"), "{}", p.render());
    assert!(!p.render().contains("Quit"));
    assert!(sent(&r).is_empty());
    r.screen.set(&[("Start", 200, 100, 60, 20)]);
    let p = r.e.plan("Game", &click(el("0.1"))).unwrap();
    assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("not_found")));
}

// ---------------------------------------------------------------- the gates stay

#[test]
fn the_backends_own_refusals_pass_through_because_it_still_receives_a_point() {
    let mut r = rig();
    r.e.tree("Game").unwrap();
    for code in [ErrorCode::ForegroundRequired, ErrorCode::UserActive, ErrorCode::InvalidInput] {
        r.reject.set(Some(code));
        assert_eq!(r.e.act("Game", &click(el("0.0"))).unwrap_err(), code, "the foreground rule, yielding to the person and the window hit test live in the backend");
    }
    // the backend never sees an id of ours
    r.reject.set(None);
    r.e.act("Game", &click(el("0.0"))).unwrap();
    assert!(matches!(only_point(&r), Pointer::Click { at: Spot::Point { .. }, .. }));
}

#[test]
fn a_stop_holds_back_the_click_before_the_screen_is_read_again() {
    let mut r = rig();
    r.e.tree("Game").unwrap();
    let runs = r.screen.runs();
    r.e.stop();
    assert_eq!(r.e.act("Game", &click(el("0.0"))).unwrap_err(), ErrorCode::Stopped);
    assert_eq!(r.screen.runs(), runs);
}

#[test]
fn the_policy_applies_to_the_tool_the_fallback_and_the_click_and_nothing_is_read() {
    let screen = Screen::default();
    screen.set(&words());
    let mut e = Engine::new(Stage { tree: Rc::new(RefCell::new(empty())), seen: Rc::default(), reject: Rc::default(), reads: Rc::default(), no_pixels: Rc::default() }, Policy::deny(vec!["Game".into()])).with_pixels(Box::new(screen.clone()));
    assert_eq!(e.capability(&Capability::Ocr { app: "Game".into() }).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(e.tree("Game").unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(e.act("Game", &click(el("o0"))).unwrap_err(), ErrorCode::PolicyBlocked);
    assert_eq!(screen.runs(), 0);
}

fn gated() -> Rig { rig_with(empty(), |e| e.with_risky(RiskyMode::Deny)) }

#[test]
fn the_risky_gate_judges_a_pixel_texts_words_like_any_label() {
    let mut r = gated();
    r.e.tree("Game").unwrap();
    assert_eq!(r.e.act("Game", &click(el("0.3"))).unwrap_err(), ErrorCode::RiskyBlocked, "Send");
    let d = r.e.take_detail().unwrap();
    assert!(d.contains("send") && d.contains("--risky deny"), "{d}");
    assert!(sent(&r).is_empty());
    assert_eq!(r.e.metrics.risky_blocks, 1);
    // a hover presses nothing; a click on a harmless text is let through on an app with no tree at all
    r.e.act("Game", &Action::Pointer(Pointer::Hover { at: el("0.3") })).unwrap();
    r.e.act("Game", &click(el("0.0"))).unwrap();
    // both ends of a drag are judged
    assert_eq!(r.e.act("Game", &Action::Pointer(Pointer::Drag { from: el("0.0"), to: el("0.3") })).unwrap_err(), ErrorCode::RiskyBlocked);
    // look-alike letters from another script do not hide the word
    r.screen.set(&[("Sеnd", 400, 300, 40, 20)]); // Cyrillic е
    r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap();
    assert_eq!(r.e.act("Game", &click(el("o0"))).unwrap_err(), ErrorCode::RiskyBlocked);
    // and with the gate off the same click goes through
    let mut open = rig();
    open.e.tree("Game").unwrap();
    open.e.act("Game", &click(el("0.3"))).unwrap();
}

#[test]
fn a_risky_word_in_a_box_under_the_point_refuses_a_click_on_a_harmless_text() {
    let mut r = gated();
    // a harmless label with a "Delete" box laid over its middle
    r.screen.set(&[("Open the file", 200, 100, 200, 20), ("Delete", 270, 100, 60, 20)]);
    r.e.tree("Game").unwrap();
    assert_eq!(r.e.act("Game", &click(el("0.0"))).unwrap_err(), ErrorCode::RiskyBlocked, "the centre (300, 110) is also inside the Delete box");
    assert!(sent(&r).is_empty());
    // moved clear of it: fine
    r.screen.set(&[("Open the file", 200, 100, 200, 20), ("Delete", 500, 100, 60, 20)]);
    r.e.act("Game", &click(el("0.0"))).unwrap();
}

#[test]
fn a_read_that_left_texts_out_cannot_clear_a_press_under_the_gate() {
    let mut r = gated();
    let many: Vec<Item> = (0..ocr::MAX_NODES + 3).map(|i| (format!("w{i}"), 0.9, 100 + (i as i32 % 55) * 10, 50 + (i as i32 / 55) * 20, 10, 2)).collect();
    *r.screen.items.lock().unwrap() = many;
    r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap();
    assert_eq!(r.e.act("Game", &click(el("o0"))).unwrap_err(), ErrorCode::RiskyBlocked, "3 texts were not listed: one may be a Send button");
    assert!(r.e.take_detail().unwrap().contains("not read"));
}

#[test]
fn the_apps_own_controls_at_the_point_are_judged_too_when_it_has_a_tree() {
    // an accessibility tree with a Delete button right where the OCR'd text is
    // (the app's window is smaller than the picture's: the text at the end of the test lies outside what it reports)
    let tree = app_in(Bounds::new(100, 50, 400, 300), &[("Delete", Bounds::new(190, 90, 100, 40)), ("Open", Bounds::new(300, 300, 50, 20))]);
    let mut r = rig_with(tree, |e| e.with_risky(RiskyMode::Deny));
    r.screen.set(&[("Open the file", 200, 100, 80, 20), ("Fine", 310, 302, 30, 16)]);
    r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap();
    assert_eq!(r.e.act("Game", &click(el("o0"))).unwrap_err(), ErrorCode::RiskyBlocked, "the Delete button is under the text");
    r.e.act("Game", &click(el("o1"))).unwrap();
    // a point the app's positions do not account for is refused (fail closed), as for a coordinate click
    r.screen.set(&[("Elsewhere", 650, 420, 40, 20)]);
    r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap();
    assert_eq!(r.e.act("Game", &click(el("o0"))).unwrap_err(), ErrorCode::RiskyBlocked);
    // and the dry run says what the act would
    let p = r.e.plan("Game", &click(el("o0"))).unwrap();
    assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("risky_blocked")), "{}", p.render());
}

#[test]
fn a_dry_run_of_a_risky_pixel_text_is_refused_under_the_gate_and_a_note_under_the_taint_guard() {
    let mut r = gated();
    r.e.tree("Game").unwrap();
    let p = r.e.plan("Game", &click(el("0.3"))).unwrap();
    assert_eq!((p.verdict, p.code.as_deref()), (PlanVerdict::Refused, Some("risky_blocked")), "{}", p.render());
    assert!(sent(&r).is_empty());
    assert_eq!(r.e.plan("Game", &click(el("0.0"))).unwrap().verdict, PlanVerdict::Would);
}

// ---------------------------------------------------------------- reading: the taint guard, the budget, the audit log

fn desk(apps: &[&str]) -> (Engine<FakeDesktop>, Screen) {
    let mut d = FakeDesktop::new();
    for a in apps { d = d.with(a, FakePlatform::with_tree(a, empty())); }
    let screen = Screen::default();
    screen.set(&words());
    (Engine::new(d, Policy::deny(vec![])).with_pixels(Box::new(screen.clone())), screen)
}

fn enforce(e: Engine<FakeDesktop>) -> Engine<FakeDesktop> { e.with_taint(TaintConfig { mode: TaintMode::Enforce, ..Default::default() }) }

#[test]
fn reading_an_app_by_ocr_counts_as_reading_it_for_the_taint_guard() {
    let type_in_terminal = click(pt(150, 150));
    // the tool
    let (e, _) = desk(&["Mail", "Terminal"]);
    let mut e = enforce(e);
    e.capability(&Capability::Ocr { app: "Mail".into() }).unwrap();
    assert_eq!(e.act("Terminal", &type_in_terminal).unwrap_err(), ErrorCode::Tainted, "its text is other people's words, whichever way it was read");
    assert_eq!(e.metrics_now().taint_reads, 1);
    // the empty-tree fallback of a plain read
    let (e, _) = desk(&["Mail", "Terminal"]);
    let mut e = enforce(e);
    e.tree("Mail").unwrap();
    assert_eq!(e.act("Terminal", &type_in_terminal).unwrap_err(), ErrorCode::Tainted);
    // a neutral app taints nothing
    let (e, _) = desk(&["TextEdit", "Terminal"]);
    let mut e = enforce(e);
    e.capability(&Capability::Ocr { app: "TextEdit".into() }).unwrap();
    assert!(e.act("Terminal", &type_in_terminal).is_ok());
}

#[test]
fn a_tainted_session_may_still_aim_inside_the_app_it_read_and_not_in_another() {
    let (e, _) = desk(&["Mail", "Terminal"]);
    let mut e = enforce(e);
    e.capability(&Capability::Ocr { app: "Mail".into() }).unwrap();
    e.capability(&Capability::Ocr { app: "Terminal".into() }).unwrap(); // reads are never refused
    assert!(e.act("Mail", &click(el("o0"))).is_ok(), "the same app");
    assert_eq!(e.act("Terminal", &click(el("o0"))).unwrap_err(), ErrorCode::Tainted);
}

#[test]
fn the_read_budget_pays_for_the_tool_and_holds_back_the_next_read_and_the_click() {
    let clock = ManualClock::new(1_000);
    let (e, screen) = desk(&["Game"]);
    let mut e = e.with_budgets(Budgets { read_bytes_per_minute: Some(10), ..Default::default() }).with_clock(Box::new(clock.clone()));
    e.capability(&Capability::Ocr { app: "Game".into() }).unwrap(); // a few hundred bytes against ten: in debt
    assert_eq!(screen.runs(), 1);
    assert_eq!(e.capability(&Capability::Ocr { app: "Game".into() }).unwrap_err(), ErrorCode::RateLimited);
    assert_eq!(e.tree("Game").unwrap_err(), ErrorCode::RateLimited);
    assert_eq!(screen.runs(), 1, "refused before the recogniser ran");
    // the click needs a read of pixels to find the text again, so it is held back too
    assert_eq!(e.act("Game", &click(el("o0"))).unwrap_err(), ErrorCode::RateLimited);
    assert_eq!(screen.runs(), 1);
    clock.advance(3_600_000); // ten bytes a minute: a few hundred bytes of debt take half an hour
    assert!(e.act("Game", &click(el("o0"))).is_ok(), "once the debt is paid");
}

#[test]
fn the_audit_log_holds_the_app_and_the_kind_and_never_what_was_recognised() {
    let log = MemoryLog::new();
    let screen = Screen::default();
    screen.set(&[("hunter2-secret-password", 200, 100, 200, 20)]);
    let engine = Engine::new(FakePlatform::with_tree("Game", empty()), Policy::deny(vec![])).with_pixels(Box::new(screen));
    let mut h = Hub::new(engine, Box::new(ManualClock::new(1_000_000)), Box::new(log.clone()));
    let s = h.open_session("a", Policy::deny(vec![])).unwrap();
    let CapResult::Pixels { tree } = h.capability(&s, &Capability::Ocr { app: "Game".into() }).unwrap() else { panic!() };
    assert_eq!(tree.children[0].title, "hunter2-secret-password");
    h.tree(&s, "Game").unwrap(); // and the fallback of a plain read
    let recs = log.records();
    let ocr = recs.iter().find(|r| r.event == "capability").expect("the read is written down");
    assert_eq!((ocr.app.as_deref(), ocr.detail.as_deref(), ocr.result.as_str()), (Some("Game"), Some("ocr"), "ok"));
    let all = format!("{recs:?}");
    assert!(!all.contains("hunter2") && !all.contains("password"), "{all}");
}

#[test]
fn the_wire_form_of_an_ocr_answer_round_trips() {
    let mut r = rig();
    let a = r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap();
    let j = serde_json::to_string(&a).unwrap();
    assert!(j.starts_with(r#"{"type":"pixels","tree":{"id":"","role":"AXPixelRegion""#), "{j}");
    assert_eq!(serde_json::from_str::<CapResult>(&j).unwrap(), a);
}

#[test]
fn the_pixel_fallback_does_not_change_what_a_normal_tree_read_costs() {
    let mut r = rig_with(app_with(&[("Open", Bounds::new(110, 60, 50, 20))]), |e| e);
    r.e.tree("Game").unwrap();
    assert_eq!((r.screen.runs(), r.e.metrics.pixel_reads), (0, 0));
    assert_eq!(r.reads.get(), 1, "one read of the app, as before");
}

/// A provider that always fails and says why (what a backend does when its recogniser is not installed).
struct Explains(Mutex<Option<String>>);

impl PixelProvider for Explains {
    fn read(&self, _: &str) -> Result<Vec<Node>, ErrorCode> { Err(ErrorCode::Unavailable) }
    fn read_region(&self, _: &str) -> Result<PixelRead, ErrorCode> { Err(ErrorCode::Unavailable) }
    fn failure_detail(&self) -> Option<String> { self.0.lock().unwrap().take() }
}

#[test]
fn a_providers_reason_is_the_detail_of_a_refused_ocr_read_and_is_not_kept_for_the_next_call() {
    let hint = "tesseract is not installed: sudo apt install tesseract-ocr";
    let mut e = Engine::new(FakePlatform::with_tree("Game", empty()), Policy::deny(vec![])).with_pixels(Box::new(Explains(Mutex::new(Some(hint.into())))));
    assert_eq!(e.capability(&Capability::Ocr { app: "Game".into() }).unwrap_err(), ErrorCode::Unavailable);
    assert_eq!(e.peek_detail(), Some(hint));
    assert_eq!(e.metrics.pixel_reads, 0, "a read that failed is not counted as one that served");
}

#[test]
fn a_providers_reason_is_in_the_note_of_an_empty_tree_that_could_not_be_read_from_pixels() {
    let hint = "tesseract is not installed: sudo apt install tesseract-ocr";
    let mut e = Engine::new(FakePlatform::with_tree("Game", empty()), Policy::deny(vec![])).with_pixels(Box::new(Explains(Mutex::new(Some(hint.into())))));
    let t = e.tree("Game").unwrap();
    let note = t.note.as_deref().unwrap_or_default();
    assert!(note.contains("reading the pixels failed: unavailable") && note.contains(hint), "{note}");
    assert!(t.children.is_empty(), "an empty tree stays empty, with the reason, and is not an error");
}

#[test]
fn a_provider_with_nothing_more_to_say_gives_the_plain_note() {
    let screen = Screen::default();
    *screen.fail.lock().unwrap() = Some(ErrorCode::Timeout);
    let mut e = Engine::new(FakePlatform::with_tree("Game", empty()), Policy::deny(vec![])).with_pixels(Box::new(screen));
    let t = e.tree("Game").unwrap();
    assert_eq!(t.note.as_deref(), Some("no accessibility tree, and reading the pixels failed: timeout"));
}

#[test]
fn the_empty_tree_fallback_is_a_picture_and_the_screenshot_capability_holds_it() {
    // mutation check: drop the `screenshot` verdict before the fallback in `tree_view_after` and the text comes back
    for d in [Decision::Deny, Decision::Ask] {
        let rules = CapRules { global: CapSet::default().with(Cap::Screenshot, d), apps: vec![] };
        let mut r = rig_with(empty(), |mut e| { e.policy = Policy::deny(vec![]).with_capabilities(rules); e });
        let t = r.e.tree("Game").unwrap();
        assert!(t.children.is_empty(), "{d}: nothing read from the picture: {}", t.render());
        assert!(!t.render().contains("Start"), "{d}");
        assert_eq!(r.screen.runs(), 0, "{d}: the recogniser never ran");
        assert!(t.note.as_deref().unwrap_or_default().contains("screenshot capability"), "{d}: {:?}", t.note);
        // the explicit ocr tool says the same
        assert!(r.e.capability(&Capability::Ocr { app: "Game".into() }).is_err());
    }
    // allowed (or no rule): the fallback reads as before
    let rules = CapRules { global: CapSet::default().with(Cap::Screenshot, Decision::Allow), apps: vec![] };
    let mut r = rig_with(empty(), |mut e| { e.policy = Policy::deny(vec![]).with_capabilities(rules); e });
    assert!(r.e.tree("Game").unwrap().render().contains("Start"));
}

#[test]
fn a_reload_that_denies_screenshots_stops_an_old_pixel_id_from_taking_a_picture() {
    let eff = |json: &str| PolicyFlags::default().with_file(Some(PolicyFile::parse(json).unwrap())).unwrap();
    // mutation check: drop the screenshot verdict in `resolve_pixel_spots` (and the clearing below) and the click takes a picture
    for d in ["deny", "ask"] {
        let mut r = rig();
        r.e.tree("Game").unwrap();
        assert_eq!(r.screen.runs(), 1);
        // pixel_seen kept, so only the verdict can stop it: the reload is applied by hand without the clearing
        r.e.policy = eff(&format!(r#"{{"version":2,"capabilities":{{"screenshot":"{d}"}}}}"#)).policy();
        assert_eq!(r.e.act("Game", &click(el("0.1"))).unwrap_err(), ErrorCode::PolicyBlocked, "{d}");
        assert!(r.e.take_detail().unwrap_or_default().contains("screenshot capability"), "{d}");
        assert_eq!(r.screen.runs(), 1, "{d}: nothing photographed");
        assert!(sent(&r).is_empty(), "{d}: nothing sent");
    }
    // a real reload forgets the ids read from pictures (mutation check: drop `pixel_seen.clear()` from `apply_policy`): even
    // where screenshots are still allowed, the old id is no longer aimed at by taking a new picture
    let mut r = rig();
    r.e.tree("Game").unwrap();
    r.e.apply_policy(Some(&eff(r#"{"version":2,"capabilities":{"screenshot":"allow"}}"#)), "reloaded".into());
    let _ = r.e.act("Game", &click(el("0.1")));
    assert_eq!(r.screen.runs(), 1, "the old pixel id took no new picture after the reload");
}

#[test]
fn every_pointer_tool_aimed_at_a_pixel_id_is_held_by_the_screenshot_capability_before_a_token_is_spent() {
    // mutation check: call `refuse_pixel_aim` only inside `resolve_pixel_spots` (after `spend_action`) and the point click after
    // the refusals is rate limited
    let eff = |json: &str| PolicyFlags::default().with_file(Some(PolicyFile::parse(json).unwrap())).unwrap();
    for d in ["deny", "ask"] {
        let mut r = rig_with(empty(), |e| e.with_budgets(Budgets { actions_per_minute: Some(1), ..Budgets::default() }).with_clock(Box::new(ManualClock::new(0))));
        let CapResult::Pixels { .. } = r.e.capability(&Capability::Ocr { app: "Game".into() }).unwrap() else { panic!() };
        r.e.policy = eff(&format!(r#"{{"version":2,"capabilities":{{"screenshot":"{d}"}}}}"#)).policy();
        let on = |p: Pointer| Action::Pointer(p);
        for a in [on(Pointer::Hover { at: el("o0") }), on(Pointer::Scroll { at: el("o2"), dx: 0, dy: 3, unit: ScrollUnit::Lines }),
                  on(Pointer::Drag { from: el("o0"), to: el("o1") }), on(Pointer::Drag { from: pt(1, 1), to: el("o1") }), click(anchor("o2", 0.0, 0.0))] {
            assert_eq!(r.e.act("Game", &a).unwrap_err(), ErrorCode::PolicyBlocked, "{d}: {a:?}");
        }
        assert_eq!(r.screen.runs(), 1, "{d}: only the ocr read took a picture");
        assert!(sent(&r).is_empty(), "{d}: nothing sent");
        assert!(r.e.act("Game", &click(pt(5, 5))).is_ok(), "{d}: the refusals spent no action token");
    }
}
