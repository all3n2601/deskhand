//! R6.7: `browser_select_option` on a dropdown the page built. A page model that behaves like the widgets found in real forms (a list
//! that opens on a press, a typeahead that filters as it is typed into, one that opens only from the keyboard) records the actions
//! the engine passes on, so each test says which steps were taken, that every step went through the engine's gates (the risky-label
//! check, approvals, budgets) and what the model was told.
use deskhand_core::{Action, AskRules, BrowserOp, Budgets, CapResult, Capability, DropdownOption, DropdownState, ElementId, Engine, ErrorCode, Node, Outcome, Platform, Policy, RiskyMode};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// How the widget behaves, and what it holds.
#[derive(Clone)]
struct Widget {
    opens_on_press: bool,
    opens_on_down: bool,
    typeahead: bool,
    /// a press on an option sets the value (a widget that ignores it fails the read-back)
    takes_choice: bool,
    /// the list stays open after a choice (Escape closes it)
    stays_open: bool,
    submits: bool,
    secret: bool,
    trigger: &'static str,
    /// what the page does to its list as the option is checked again right before the press (a re-render)
    on_pin: Option<fn(&mut Widget)>,
    /// the page agent refuses the press of the option as it is made (the pinned option changed in between)
    press_conflicts: bool,
    options: Vec<(&'static str, bool)>,
    open: bool,
    filter: String,
    value: String,
}

impl Default for Widget {
    fn default() -> Self {
        Self { opens_on_press: true, opens_on_down: true, typeahead: false, takes_choice: true, stays_open: false, submits: false, secret: false, trigger: "State", on_pin: None, press_conflicts: false,
            options: vec![("Alabama", false), ("California", false), ("Colorado", false), ("New York", false), ("New York City", false), ("Hawaii", true)], open: false, filter: String::new(), value: "Select...".into() }
    }
}

impl Widget {
    fn shown(&self) -> Vec<(usize, &'static str, bool)> {
        if !self.open { return vec![]; }
        let f = self.filter.to_lowercase();
        self.options.iter().enumerate().filter(|(_, (l, _))| l.to_lowercase().contains(&f)).map(|(i, (l, d))| (i, *l, *d)).collect()
    }
}

struct Page { w: Rc<RefCell<Widget>>, seen: Rc<RefCell<Vec<Action>>>, ops: Rc<RefCell<Vec<BrowserOp>>> }

impl Platform for Page {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        let w = self.w.borrow();
        let mut kids = vec![
            Node::new("0.0", "AXPopUpButton").with_title(w.trigger),
            Node::new("0.1", "AXButton").with_title("Submit application"),
        ];
        // the open list's options, as the page agent marks them: menu items named by their labels, at the end (a portal)
        for (i, l, _) in w.shown() { kids.push(Node::new(format!("0.{}", 2 + i), "AXMenuItem").with_title(l)); }
        Ok(Node::new("", "AXApplication").with_title(app).with_children(vec![Node::new("0", "AXWebArea").with_title("Apply").with_children(kids)]))
    }

    fn act(&self, _: &str, a: &Action) -> Result<Outcome, ErrorCode> {
        self.seen.borrow_mut().push(a.clone());
        let mut w = self.w.borrow_mut();
        match a {
            Action::Click(ElementId(id)) if id == "0.0" => { if w.opens_on_press { w.open = true; } }
            Action::Click(ElementId(id)) if id == "0.1" => panic!("the submit button was pressed"),
            Action::Click(ElementId(_)) if w.press_conflicts => return Err(ErrorCode::Conflict),
            Action::Click(ElementId(id)) => {
                let i: usize = id.strip_prefix("0.").and_then(|n| n.parse::<usize>().ok()).expect("an option") - 2;
                let label = w.options[i].0;
                if w.takes_choice { w.value = label.to_string(); }
                w.filter.clear();
                w.open = w.stays_open;
            }
            Action::SetValue(ElementId(id), t) if id == "0.0" && w.typeahead => { w.filter = t.clone(); w.open = true; return Ok(Outcome::new("set 0.0 (text); verified", true)); }
            Action::Key(k) if k == "Down" => { if w.opens_on_down { w.open = true; } }
            Action::Key(k) if k == "Escape" => { w.open = false; w.filter.clear(); }
            other => panic!("unexpected action {other:?}"),
        }
        Ok(Outcome::new("did it; effect not read back", false))
    }

    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        let Capability::Browser { op, .. } = req else { return Err(ErrorCode::Unsupported) };
        self.ops.borrow_mut().push(op.clone());
        let BrowserOp::Dropdown { id, pin, .. } = op else { return Err(ErrorCode::Unsupported) };
        assert_eq!(id, "0.0", "the control is what is read");
        if pin.is_some() { let f = self.w.borrow().on_pin; if let Some(f) = f { f(&mut self.w.borrow_mut()); } }
        let w = self.w.borrow();
        if w.secret { return Ok(CapResult::Text { text: serde_json::to_string(&DropdownState { kind: "custom".into(), secret: true, ..Default::default() }).unwrap() }); }
        let options: Vec<DropdownOption> = w.shown().into_iter().map(|(i, l, d)| DropdownOption { id: format!("0.{}", 2 + i), label: l.chars().take(1000).collect(), disabled: d, submits: false, long: l.chars().count() > 1000 }).collect();
        // a pin: the one option with that label (any case), if it is one that may be pressed
        let pinned = pin.as_ref().and_then(|p| {
            let hits: Vec<&DropdownOption> = options.iter().filter(|o| o.label.to_lowercase() == p.to_lowercase()).collect();
            (hits.len() == 1 && !hits[0].disabled && !hits[0].long).then(|| hits[0].id.clone())
        });
        let s = DropdownState { kind: "custom".into(), typeahead: w.typeahead, submits: w.submits, open: w.open, value: Some(if w.typeahead && !w.filter.is_empty() { w.filter.clone() } else { w.value.clone() }), options, pinned, ..Default::default() };
        Ok(CapResult::Text { text: serde_json::to_string(&s).unwrap() })
    }
}

struct Run { b: Local<Page>, w: Rc<RefCell<Widget>>, seen: Rc<RefCell<Vec<Action>>>, ops: Rc<RefCell<Vec<BrowserOp>>> }

fn page_full(w: Widget, policy: Policy, engine: impl FnOnce(Engine<Page>) -> Engine<Page>) -> Run {
    let (w, seen, ops) = (Rc::new(RefCell::new(w)), Rc::new(RefCell::new(vec![])), Rc::new(RefCell::new(vec![])));
    let p = Page { w: w.clone(), seen: seen.clone(), ops: ops.clone() };
    Run { b: Local(engine(Engine::new(p, policy))), w, seen, ops }
}
fn page_with(w: Widget, engine: impl FnOnce(Engine<Page>) -> Engine<Page>) -> Run { page_full(w, Policy::deny(vec![]), engine) }
fn page(w: Widget) -> Run { page_with(w, |e| e) }

fn choose(r: &mut Run, option: &str) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "browser_select_option", "arguments": {"app": "Chrome", "id": "0.0", "option": option}}});
    let v: Value = serde_json::from_str(&handle(&mut r.b, &req.to_string()).unwrap()).unwrap();
    (v["result"]["content"][0]["text"].as_str().unwrap().to_string(), v["result"]["isError"].as_bool().unwrap())
}

fn click(id: &str) -> Action { Action::Click(ElementId(id.into())) }
fn key(k: &str) -> Action { Action::Key(k.into()) }
fn dbg<T: std::fmt::Debug>(t: &T) -> String { format!("{t:?}") }

#[test]
fn a_list_that_opens_on_a_press_takes_two_presses_and_is_read_back() {
    let mut r = page(Widget::default());
    let (t, e) = choose(&mut r, "california");
    assert!(!e, "{t}");
    assert!(t.starts_with("chose \"California\" in ") && t.contains("verified") && t.contains("before: \"Select...\"") && t.contains("after:  \"California\""), "{t}");
    assert_eq!(dbg(&*r.seen.borrow()), dbg(&vec![click("0.0"), click("0.3")]), "press it, press the option");
    assert_eq!(r.w.borrow().value, "California");
    assert!(r.ops.borrow().iter().all(|o| matches!(o, BrowserOp::Dropdown { .. })), "nothing but reads besides the actions");
    let pins: Vec<String> = r.ops.borrow().iter().filter_map(|o| match o { BrowserOp::Dropdown { pin: Some(p), .. } => Some(p.clone()), _ => None }).collect();
    assert_eq!(pins, vec!["California".to_string()], "the option was checked again, by its whole label, once, before the press");
    assert!(matches!(r.ops.borrow().last(), Some(BrowserOp::Dropdown { done: true, .. })), "the last read is the read-back");
}

#[test]
fn a_typeahead_is_typed_into_and_the_filtered_option_pressed() {
    let mut r = page(Widget { typeahead: true, opens_on_press: false, ..Widget::default() });
    let (t, e) = choose(&mut r, "Colo");
    assert!(!e, "{t}");
    assert_eq!(dbg(&*r.seen.borrow()), dbg(&vec![click("0.0"), Action::SetValue(ElementId("0.0".into()), "Colo".into()), click("0.4")]));
    assert!(t.contains("typed \"Colo\"") && t.contains("after:  \"Colorado\""), "{t}");
}

#[test]
fn a_typeahead_whose_full_list_already_has_the_label_is_not_typed_into() {
    let mut r = page(Widget { typeahead: true, ..Widget::default() });
    assert!(!choose(&mut r, "Alabama").1);
    assert_eq!(dbg(&*r.seen.borrow()), dbg(&vec![click("0.0"), click("0.2")]));
}

#[test]
fn a_list_that_opens_only_from_the_keyboard_gets_down() {
    let mut r = page(Widget { opens_on_press: false, ..Widget::default() });
    let (t, e) = choose(&mut r, "New York");
    assert!(!e, "{t}");
    assert_eq!(dbg(&*r.seen.borrow()), dbg(&vec![click("0.0"), key("Down"), click("0.5")]), "the exact label beats \"New York City\"");
}

#[test]
fn a_list_that_never_opens_is_reported_and_nothing_is_chosen() {
    let mut r = page(Widget { opens_on_press: false, opens_on_down: false, ..Widget::default() });
    let (t, e) = choose(&mut r, "Alabama");
    assert!(e && t.starts_with("error: unsupported: no list of options showed"), "{t}");
    assert_eq!(r.w.borrow().value, "Select...");
}

#[test]
fn an_ambiguous_label_is_refused_with_the_candidates_and_the_list_is_closed() {
    let mut r = page(Widget::default());
    let (t, e) = choose(&mut r, "c");
    assert!(e && t.starts_with("error: invalid_input:") && t.contains("fits 2 options") && t.contains("\"Colorado\"") , "{t}");
    assert_eq!(dbg(&*r.seen.borrow()), dbg(&vec![click("0.0"), key("Escape")]), "no option pressed; Escape closed the list");
    assert!(!r.w.borrow().open);
    let (t, e) = choose(&mut r, "york");
    assert!(e && t.contains("fits 2 options") && t.contains("\"New York\", \"New York City\""), "{t}");
}

#[test]
fn a_missing_label_is_refused_listing_at_most_twenty_labels() {
    let many: Vec<(&'static str, bool)> = (0..30).map(|i| (Box::leak(format!("County {i}").into_boxed_str()) as &'static str, false)).collect();
    let mut r = page(Widget { options: many, ..Widget::default() });
    let (t, e) = choose(&mut r, "Atlantis");
    assert!(e && t.starts_with("error: invalid_input: no option") && t.contains("\"Atlantis\""), "{t}");
    assert_eq!(t.matches("\"County ").count(), 20, "{t}");
    assert!(t.contains("(and 10 more not listed)"), "{t}");
    assert_eq!(r.w.borrow().value, "Select...");
}

#[test]
fn a_disabled_option_is_refused_and_not_pressed() {
    let mut r = page(Widget::default());
    let (t, e) = choose(&mut r, "Hawaii");
    assert!(e && t.starts_with("error: unsupported: the option \"Hawaii\"") && t.contains("disabled"), "{t}");
    assert!(!r.seen.borrow().iter().any(|a| matches!(a, Action::Click(ElementId(i)) if i == "0.7")));
    assert_eq!(r.w.borrow().value, "Select...");
}

#[test]
fn a_choice_the_page_did_not_take_is_verify_failed_with_what_it_holds() {
    let mut r = page(Widget { takes_choice: false, ..Widget::default() });
    let (t, e) = choose(&mut r, "Alabama");
    assert!(e && t.starts_with("error: verify_failed:") && t.contains("shows \"Select...\", not \"Alabama\""), "{t}");
}

#[test]
fn a_list_that_stays_open_is_closed_with_escape() {
    let mut r = page(Widget { stays_open: true, ..Widget::default() });
    let (t, e) = choose(&mut r, "Alabama");
    assert!(!e && t.contains("pressed Escape to close the list"), "{t}");
    assert_eq!(dbg(&*r.seen.borrow()), dbg(&vec![click("0.0"), click("0.2"), key("Escape")]));
}

#[test]
fn the_risky_label_gate_judges_each_press_on_its_own_label() {
    // the control
    let mut r = page_with(Widget { trigger: "Delete account", ..Widget::default() }, |e| e.with_risky(RiskyMode::Deny));
    let (t, e) = choose(&mut r, "Alabama");
    assert!(e && t.starts_with("error: risky_blocked"), "{t}");
    assert!(r.seen.borrow().is_empty(), "nothing pressed");
    // an option
    let mut r = page_with(Widget { options: vec![("Keep it", false), ("Delete everything", false)], ..Widget::default() }, |e| e.with_risky(RiskyMode::Deny));
    let (t, e) = choose(&mut r, "Delete everything");
    assert!(e && t.starts_with("error: risky_blocked") && t.contains("pressing the option \"Delete everything\""), "{t}");
    assert_eq!(dbg(&*r.seen.borrow()), dbg(&vec![click("0.0")]), "the list was opened, the option never pressed");
}

#[test]
fn a_rule_that_asks_about_a_step_refuses_the_whole_choice_before_anything_is_done() {
    for kind in ["press", "press_key", "set_value"] {
        let rules = AskRules { actions: vec![kind.into()], ..Default::default() };
        let mut r = page_full(Widget { typeahead: true, ..Widget::default() }, Policy::deny(vec![]).with_ask(rules), |e| e.with_approver(true));
        let (t, e) = choose(&mut r, "Alabama");
        assert!(e && t.starts_with("error: invalid_input:") && t.contains("a rule asks a person") && t.contains("one at a time"), "{kind}: {t}");
        assert!(r.seen.borrow().is_empty(), "{kind}: nothing was done");
        assert!(!t.contains("approval_required"), "{kind}: no approval is opened for a call that will not run as asked");
    }
}

#[test]
fn every_step_spends_the_action_budget() {
    let mut r = page_with(Widget::default(), |e| e.with_budgets(Budgets { actions_per_minute: Some(1), ..Default::default() }));
    let (t, e) = choose(&mut r, "Alabama");
    assert!(e && t.starts_with("error: rate_limited"), "the second press is over a one-action budget: {t}");
    assert_eq!(dbg(&*r.seen.borrow()), dbg(&vec![click("0.0")]));
}

#[test]
fn a_control_that_would_submit_its_form_or_is_a_secret_is_never_pressed() {
    let mut r = page(Widget { submits: true, ..Widget::default() });
    let (t, e) = choose(&mut r, "Alabama");
    assert!(e && t.contains("would submit its form"), "{t}");
    assert!(r.seen.borrow().is_empty());
    let mut r = page(Widget { secret: true, ..Widget::default() });
    let (t, e) = choose(&mut r, "Alabama");
    assert!(e && t.starts_with("error: unsupported:") && t.contains("secret"), "{t}");
    assert!(r.seen.borrow().is_empty());
}

#[test]
fn a_list_of_options_is_only_for_a_native_multiple_select() {
    let mut r = page(Widget::default());
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "browser_select_option", "arguments": {"app": "Chrome", "id": "0.0", "options": ["Alabama"]}}});
    let v: Value = serde_json::from_str(&handle(&mut r.b, &req.to_string()).unwrap()).unwrap();
    assert_eq!(v["result"]["isError"], true);
    assert!(v["result"]["content"][0]["text"].as_str().unwrap().contains("takes one `option`"));
    assert!(r.seen.borrow().is_empty());
}

// ---- the option is checked again by its label right before the press (a list can re-render in between) ----

fn pressed_options(r: &Run) -> Vec<String> {
    r.seen.borrow().iter().filter_map(|a| match a { Action::Click(ElementId(i)) if i != "0.0" => Some(i.clone()), _ => None }).collect()
}

#[test]
fn an_option_that_moved_before_the_press_is_pressed_where_it_is_now() {
    // the page puts an option before it: California moves from 0.3 to 0.4
    let mut r = page(Widget { on_pin: Some(|w| { w.options.insert(0, ("Arizona", false)); }), ..Widget::default() });
    let (t, e) = choose(&mut r, "California");
    assert!(!e, "{t}");
    assert_eq!(pressed_options(&r), vec!["0.4".to_string()], "the id found again, not the one first read");
    assert_eq!(r.w.borrow().value, "California");
}

#[test]
fn an_option_whose_label_changed_before_the_press_is_not_pressed() {
    // the element at California's position now says something else (a list that reuses its elements)
    let mut r = page(Widget { on_pin: Some(|w| { w.options[1] = ("Delete account", false); }), ..Widget::default() });
    let (t, e) = choose(&mut r, "California");
    assert!(e && t.starts_with("error: conflict:") && t.contains("no option is labelled \"California\" any more") && t.contains("nothing was pressed"), "{t}");
    assert!(pressed_options(&r).is_empty(), "nothing in the list was pressed: {:?}", r.seen.borrow());
    assert_eq!(r.w.borrow().value, "Select...");
    assert!(!r.w.borrow().open, "the list was closed");
}

#[test]
fn a_label_two_options_share_by_the_press_is_not_guessed() {
    let mut r = page(Widget { on_pin: Some(|w| { w.options.push(("California", false)); }), ..Widget::default() });
    let (t, e) = choose(&mut r, "California");
    assert!(e && t.starts_with("error: conflict:") && t.contains("2 options are now labelled \"California\""), "{t}");
    assert!(pressed_options(&r).is_empty());
}

#[test]
fn an_option_disabled_by_the_press_is_not_pressed() {
    let mut r = page(Widget { on_pin: Some(|w| { w.options[1].1 = true; }), ..Widget::default() });
    let (t, e) = choose(&mut r, "California");
    assert!(e && t.starts_with("error: conflict:") && t.contains("now disabled"), "{t}");
    assert!(pressed_options(&r).is_empty());
}

#[test]
fn a_press_the_page_agent_refuses_as_it_is_made_is_reported_and_the_pin_forgotten() {
    let mut r = page(Widget { press_conflicts: true, ..Widget::default() });
    let (t, e) = choose(&mut r, "California");
    assert!(e && t.starts_with("error: conflict") && t.contains("step that failed: pressing the option \"California\""), "{t}");
    assert!(matches!(r.ops.borrow().last(), Some(BrowserOp::Dropdown { done: true, .. })), "a read-back forgets the listing and the pin");
}

// ---- a label is matched and judged whole; only what is shown is shortened ----

const LONG_RISKY: &str = "Premium plan with every feature included for the whole team, billed yearly, renewable at any time, cancellable from settings, and delete my account";

#[test]
fn the_risky_gate_judges_the_whole_label_not_its_first_120_characters() {
    assert!(LONG_RISKY.chars().count() > 120 && !LONG_RISKY.chars().take(120).collect::<String>().contains("delete"));
    let mut r = page_with(Widget { options: vec![("Basic", false), (LONG_RISKY, false)], ..Widget::default() }, |e| e.with_risky(RiskyMode::Deny));
    let (t, e) = choose(&mut r, "Premium plan");
    assert!(e && t.starts_with("error: risky_blocked"), "{t}");
    assert!(pressed_options(&r).is_empty());
    let pins: Vec<String> = r.ops.borrow().iter().filter_map(|o| match o { BrowserOp::Dropdown { pin: Some(p), .. } => Some(p.clone()), _ => None }).collect();
    assert_eq!(pins, vec![LONG_RISKY.to_string()], "the pin carries the whole label");
}

#[test]
fn a_long_label_is_matched_whole_and_shortened_only_where_it_is_shown() {
    let mut r = page(Widget { options: vec![("Basic", false), (LONG_RISKY, false)], ..Widget::default() });
    let (t, e) = choose(&mut r, "and delete my account");
    assert!(!e, "words past the 120th character still name it: {t}");
    assert!(t.starts_with("chose \"Premium plan") && t.contains("…\"") && !t.contains("delete my account\""), "shown shortened: {t}");
}

#[test]
fn a_label_too_long_to_read_whole_is_never_pressed() {
    let huge: &'static str = Box::leak(format!("Huge {} delete", "x".repeat(1100)).into_boxed_str());
    let mut r = page(Widget { options: vec![("Basic", false), (huge, false)], ..Widget::default() });
    let (t, e) = choose(&mut r, "Huge");
    assert!(e && t.starts_with("error: unsupported:") && t.contains("too long to read whole"), "{}", &t[..200.min(t.len())]);
    assert!(pressed_options(&r).is_empty());
    assert!(t.chars().count() < 600, "the refusal does not echo the whole label");
}

#[test]
fn a_missing_label_says_a_long_list_may_show_more_as_it_scrolls() {
    let mut r = page(Widget::default());
    let (t, e) = choose(&mut r, "Wyoming");
    assert!(e && t.contains("scroll"), "{t}");
}
