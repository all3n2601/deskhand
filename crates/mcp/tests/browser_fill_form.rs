//! `browser_fill` with `entries` (R6.9): a whole form in one call, through the engine's own single-field fill, that
//! keeps going past a field the page does not keep and answers with only what was not committed.
use deskhand_core::{Action, AskRules, Budgets, BrowserOp, CapResult, Capability, Engine, ErrorCode, FormField, FormOption, Node, Outcome, Platform, Policy};
use deskhand_mcp::{handle, Local};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// How the page answers a fill of one field.
#[derive(Clone, Copy, PartialEq)]
enum Page { Keeps, Reverts, Refuses, Gone, Dialog, Moves, TimesOut,
    /// Kept, and then the page drops its fourth field (Phone): every field after it moves up one position.
    Shifts,
    /// The page turns the field into a password box before the value lands, and the fill refuses it as a secret.
    BecomesSecret }

#[derive(Default)]
struct State {
    /// The fields the page has, in order.
    fields: Vec<FormField>,
    url: String,
    /// What a fill of a field does; anything not listed is kept.
    on_fill: HashMap<String, Page>,
    /// Every fill the engine sent to the page: (id, value).
    sent: Vec<(String, String)>,
    /// The stop key is pressed once this many fills have gone through.
    stop_after: Option<usize>,
    /// The page does not answer a read (a dialog is open).
    mute: bool,
    /// Filling the first field clears the second, as a page's script does (a country that resets the postcode).
    clears: HashMap<String, String>,
    /// How many times the form was read.
    reads: usize,
}

/// The fields with their positions numbered again in order, as a page's are after one is added or removed.
fn renumber(fields: &mut [FormField]) { for (i, f) in fields.iter_mut().enumerate() { f.id = format!("0.{i}"); } }

struct Browser(Rc<RefCell<State>>);

fn role(kind: &str) -> &'static str {
    match kind { "checkbox" => "AXCheckBox", "radio" => "AXRadioButton", "select" => "AXPopUpButton", "textarea" => "AXTextArea", "password" => "AXSecureTextField", _ => "AXTextField" }
}

impl Platform for Browser {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        let s = self.0.borrow();
        let kids = s.fields.iter().map(|f| {
            let mut n = Node::new(f.id.clone(), role(&f.kind)).with_title(f.name.clone());
            if let Some(v) = &f.value { n = n.with_value(v.clone()); }
            n
        }).collect();
        Ok(Node::new("", "AXApplication").with_title(app).with_children(vec![Node::new("0", "AXWebArea").with_title("form").with_children(kids)]))
    }
    fn act(&self, _: &str, a: &Action) -> Result<Outcome, ErrorCode> {
        let Action::SetValue(id, value) = a else { panic!("the batch fill sent something other than a fill: {a:?}") };
        let mut s = self.0.borrow_mut();
        s.sent.push((id.0.clone(), value.clone()));
        let page = s.on_fill.get(&id.0).copied().unwrap_or(Page::Keeps);
        match page {
            Page::Refuses => return Err(ErrorCode::Unsupported),
            Page::Gone => { s.fields.retain(|f| f.id != id.0); return Err(ErrorCode::NotFound); }
            Page::Dialog => { s.mute = true; return Err(ErrorCode::Conflict); }
            Page::Moves => { s.url = "https://a.test/next".into(); return Err(ErrorCode::NotFound); }
            Page::Reverts => return Err(ErrorCode::VerifyFailed),
            Page::TimesOut => return Err(ErrorCode::Timeout),
            Page::BecomesSecret => {
                let f = s.fields.iter_mut().find(|f| f.id == id.0).unwrap();
                (f.kind, f.secret, f.value, f.unsupported) = ("password".into(), true, None, Some("secret: ask the person to enter it".into()));
                return Err(ErrorCode::Unsupported);
            }
            Page::Keeps | Page::Shifts => {}
        }
        if let Some(other) = s.clears.get(&id.0).cloned() {
            if let Some(o) = s.fields.iter_mut().find(|f| f.id == other) { o.value = Some(String::new()); }
        }
        let f = s.fields.iter_mut().find(|f| f.id == id.0).expect("a fill of a field the page has");
        match f.kind.as_str() {
            "checkbox" => f.checked = Some(value == "true"),
            "radio" => {
                let (g, form) = (f.group.clone(), f.form.clone());
                let me = f.id.clone();
                for x in s.fields.iter_mut().filter(|x| x.kind == "radio" && x.group == g && x.form == form) { x.checked = Some(x.id == me); }
            }
            // a select chooses its options, as a page does: by label or value; the list's value is the chosen labels
            "select" => {
                let want: Vec<String> = if f.multiple { serde_json::from_str(value).unwrap() } else { vec![value.clone()] };
                for o in f.options.iter_mut() { o.selected = want.iter().any(|w| *w == o.label || *w == o.value); }
                f.value = Some(f.options.iter().filter(|o| o.selected).map(|o| o.label.clone()).collect::<Vec<_>>().join(", "));
            }
            _ => f.value = Some(value.clone()),
        }
        if page == Page::Shifts { s.fields.remove(3); renumber(&mut s.fields); }
        Ok(Outcome::new(format!("set {} ; verified", id.0), true))
    }
    fn take_user_stop(&self) -> bool {
        let s = self.0.borrow();
        s.stop_after.is_some_and(|n| s.sent.len() >= n)
    }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        let Capability::Browser { op, .. } = req else { return Err(ErrorCode::Unsupported) };
        let mut s = self.0.borrow_mut();
        if matches!(op, BrowserOp::FormSnapshot) { s.reads += 1; }
        match op {
            BrowserOp::FormSnapshot if s.mute => Err(ErrorCode::Unavailable),
            BrowserOp::FormSnapshot => Ok(CapResult::Form { title: "Apply".into(), url: s.url.clone(), fields: s.fields.clone(), truncated: false, frames: 0, entered: vec![], challenges: vec![] }),
            _ => Err(ErrorCode::Unsupported),
        }
    }
}

fn blank() -> FormField {
    FormField { id: String::new(), kind: String::new(), name: String::new(), value: None, checked: None, option: None, group: None, form: None, options: vec![], options_cut: None, multiple: false, required: false, invalid: false, validation: None, editable: true, secret: false, unsupported: None, third_party: None }
}
fn text(id: &str, name: &str) -> FormField { FormField { id: id.into(), kind: "text".into(), name: name.into(), value: Some(String::new()), ..blank() } }
fn opt(l: &str) -> FormOption { FormOption { value: l.to_lowercase(), label: l.into(), selected: false, disabled: false } }

/// A job application: twelve fields of every kind the fill writes, a password and a read-only one.
fn form() -> Vec<FormField> {
    vec![
        text("0.0", "First name"),
        text("0.1", "Last name"),
        FormField { kind: "email".into(), ..text("0.2", "Email") },
        FormField { kind: "tel".into(), ..text("0.3", "Phone") },
        FormField { kind: "textarea".into(), ..text("0.4", "Cover letter") },
        FormField { id: "0.5".into(), kind: "select".into(), name: "Country".into(), value: Some("Choose".into()), options: vec![opt("Choose"), opt("France"), opt("Japan")], ..blank() },
        FormField { id: "0.6".into(), kind: "select".into(), name: "Languages".into(), multiple: true, value: Some(String::new()), options: vec![opt("English"), opt("French"), opt("Rust")], ..blank() },
        FormField { id: "0.7".into(), kind: "checkbox".into(), name: "I agree".into(), checked: Some(false), ..blank() },
        FormField { id: "0.8".into(), kind: "radio".into(), name: "Full time".into(), option: Some("Full time".into()), group: Some("hours".into()), checked: Some(false), ..blank() },
        FormField { id: "0.9".into(), kind: "radio".into(), name: "Part time".into(), option: Some("Part time".into()), group: Some("hours".into()), checked: Some(false), ..blank() },
        FormField { id: "0.10".into(), kind: "password".into(), name: "Password".into(), secret: true, unsupported: Some("secret: ask the person to enter it".into()), ..blank() },
        FormField { editable: false, value: Some("REF-1".into()), ..text("0.11", "Reference") },
        text("0.12", "City"),
    ]
}

fn backend_with(engine: impl FnOnce(Engine<Browser>) -> Engine<Browser>) -> (Local<Browser>, Rc<RefCell<State>>) {
    let s = Rc::new(RefCell::new(State { fields: form(), url: "https://a.test/apply".into(), ..State::default() }));
    (Local(engine(Engine::new(Browser(s.clone()), Policy::deny(vec![])))), s)
}
fn backend() -> (Local<Browser>, Rc<RefCell<State>>) { backend_with(|e| e) }

fn call(b: &mut Local<Browser>, name: &str, args: Value) -> (String, bool) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["result"]["isError"].as_bool().unwrap())
}
fn fill(b: &mut Local<Browser>, entries: Value) -> (String, bool) { call(b, "browser_fill", json!({"app": "Chrome", "entries": entries})) }

/// The ten fields a person would fill, by position: every kind the fill writes.
fn ten() -> Value {
    json!([
        {"id": "0.0", "value": "Ada"}, {"id": "0.1", "value": "Lovelace"}, {"id": "0.2", "value": "ada@example.test"},
        {"id": "0.3", "value": "+44 20 0000"}, {"id": "0.4", "value": "Dear team,\nI write programs."},
        {"id": "0.5", "value": "France"}, {"id": "0.6", "value": ["English", "Rust"]}, {"id": "0.7", "value": true},
        {"id": "0.8", "value": "Part time"}, {"id": "0.12", "value": "Paris"}
    ])
}

#[test]
fn a_whole_form_that_takes_every_value_is_one_line() {
    let (mut b, s) = backend();
    let (t, e) = fill(&mut b, ten());
    assert!(!e, "{t}");
    assert_eq!(t, "10 of 10 committed (each read back; nothing submitted)");
    let sent = s.borrow().sent.clone();
    assert_eq!(sent.len(), 10, "one fill per field: {sent:?}");
    // each value in the shape the engine's own fill and select take
    assert!(sent.contains(&("0.6".into(), "[\"English\",\"Rust\"]".into())), "{sent:?}");
    assert!(sent.contains(&("0.7".into(), "true".into())), "{sent:?}");
    // a radio given by its option's label: that option's radio is chosen, not the one named
    assert!(sent.contains(&("0.9".into(), "true".into())) && !sent.iter().any(|(id, _)| id == "0.8"), "{sent:?}");
    assert_eq!(s.borrow().fields[9].checked, Some(true));
}

#[test]
fn only_the_fields_the_page_did_not_keep_are_reported_and_the_rest_are_filled() {
    let (mut b, s) = backend();
    s.borrow_mut().on_fill.extend([("0.2".to_string(), Page::Reverts), ("0.5".to_string(), Page::Refuses)]);
    let (t, e) = fill(&mut b, ten());
    assert!(e, "a batch with fields not committed is an error result: {t}");
    let lines: Vec<&str> = t.lines().collect();
    assert_eq!(lines[0], "8 of 10 committed (nothing submitted); not committed:", "{t}");
    assert_eq!(lines.len(), 3, "the head and exactly the two failures:\n{t}");
    assert!(lines[1].contains("\"Email\"") && lines[1].contains("wanted \"ada@example.test\"") && lines[1].contains("found \"\"") && lines[1].contains("did not keep it"), "{t}");
    assert!(lines[2].contains("\"Country\"") && lines[2].contains("wanted \"France\"") && lines[2].contains("found \"Choose\"") && lines[2].contains("refused"), "{t}");
    // every field after the two failures was still filled
    let sent: Vec<String> = s.borrow().sent.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(sent.len(), 10, "{sent:?}");
    assert_eq!(s.borrow().fields[12].value.as_deref(), Some("Paris"));
}

#[test]
fn a_bad_plan_changes_nothing_and_says_every_reason() {
    for (entries, why) in [
        (json!([{"id": "0.0", "value": "Ada"}, {"id": "0.99", "value": "x"}]), "not a field of the current tab"),
        (json!([{"id": "0.0", "value": "Ada"}, {"id": "0.0", "value": "Bob"}]), "named twice"),
        (json!([{"id": "0.0", "value": "Ada"}, {"id": "0.7", "value": "yes please"}]), "is a checkbox: give true or false"),
        (json!([{"id": "0.0", "value": "Ada"}, {"id": "0.1", "value": ["a", "b"]}]), "give its text"),
        (json!([{"id": "0.0", "value": "Ada"}, {"id": "0.5", "value": ["France", "Japan"]}]), "takes one option"),
        (json!([{"id": "0.0", "value": "Ada"}, {"id": "0.6", "value": true}]), "multiple select"),
        (json!([{"id": "0.8", "value": "Full time"}, {"id": "0.9", "value": true}]), "radio group"),
        (json!([{"id": "0.8", "value": false}]), "is a radio"),
        (json!([{"id": "0.0"}]), "value"),
        (json!([]), "1 to 40"),
    ] {
        let (mut b, s) = backend();
        let (t, e) = fill(&mut b, entries.clone());
        assert!(e && t.contains("invalid_input") && t.contains(why), "{entries}: {t}");
        assert!(s.borrow().sent.is_empty(), "{entries}: a refused plan changed the page: {:?}", s.borrow().sent);
    }
    let (mut b, s) = backend();
    let many: Vec<Value> = (0..41).map(|i| json!({"id": format!("0.{i}"), "value": "x"})).collect();
    let (t, e) = fill(&mut b, json!(many));
    assert!(e && t.contains("1 to 40") && s.borrow().sent.is_empty(), "{t}");
    // one field and a batch at once is ambiguous
    let (t, e) = call(&mut b, "browser_fill", json!({"app": "Chrome", "id": "0.0", "text": "Ada", "entries": [{"id": "0.1", "value": "x"}]}));
    assert!(e && t.contains("not both") && s.borrow().sent.is_empty(), "{t}");
}

#[test]
fn a_secret_and_a_read_only_field_are_set_aside_up_front_and_a_secret_value_is_never_echoed() {
    let (mut b, s) = backend();
    let (t, e) = fill(&mut b, json!([{"id": "0.0", "value": "Ada"}, {"id": "0.10", "value": "hunter2-do-not-echo"}, {"id": "0.11", "value": "REF-2"}, {"id": "0.12", "value": "Paris"}]));
    assert!(e, "{t}");
    assert!(t.starts_with("2 of 4 committed"), "{t}");
    assert!(t.contains("\"Password\" not attempted: a secret") && t.contains("browser_request_credentials"), "{t}");
    assert!(t.contains("\"Reference\" not attempted: read-only"), "{t}");
    assert!(!t.contains("hunter2"), "a value meant for a secret came back: {t}");
    let sent: Vec<String> = s.borrow().sent.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(sent, ["0.0", "0.12"], "the secret and read-only fields were never sent to the page");
}

#[test]
fn a_field_that_vanished_stops_the_run_and_says_what_was_kept_and_what_was_not_tried() {
    let (mut b, s) = backend();
    s.borrow_mut().on_fill.insert("0.2".into(), Page::Gone);
    let (t, e) = fill(&mut b, json!([{"id": "0.0", "value": "Ada"}, {"id": "0.1", "value": "L"}, {"id": "0.2", "value": "a@b.test"}, {"id": "0.3", "value": "1"}, {"id": "0.12", "value": "Paris"}]));
    assert!(e, "{t}");
    assert!(t.starts_with("2 of 5 committed"), "{t}");
    assert!(t.contains("stopped at") && t.contains("the field is gone from the page"), "{t}");
    assert!(t.contains("found (gone)"), "{t}");
    let kept = t.lines().find(|l| l.starts_with("kept")).unwrap();
    let untried = t.lines().find(|l| l.starts_with("not tried")).unwrap();
    assert_eq!(kept.matches(", ").count(), 1, "two fields kept: {kept}");
    assert_eq!(untried.matches(", ").count(), 1, "two fields not tried: {untried}");
    assert_eq!(s.borrow().sent.len(), 3, "nothing after the page changed: {:?}", s.borrow().sent);
}

#[test]
fn a_page_that_moved_or_opened_a_dialog_stops_the_run() {
    let (mut b, s) = backend();
    s.borrow_mut().on_fill.insert("0.1".into(), Page::Moves);
    let (t, _) = fill(&mut b, json!([{"id": "0.0", "value": "Ada"}, {"id": "0.1", "value": "L"}, {"id": "0.12", "value": "Paris"}]));
    assert!(t.contains("the page moved to another address") && t.contains("https://a.test/next"), "{t}");
    assert_eq!(s.borrow().sent.len(), 2);

    let (mut b, s) = backend();
    s.borrow_mut().on_fill.insert("0.1".into(), Page::Dialog);
    let (t, _) = fill(&mut b, json!([{"id": "0.0", "value": "Ada"}, {"id": "0.1", "value": "L"}, {"id": "0.12", "value": "Paris"}]));
    assert!(t.contains("does not answer") && t.contains("browser_dialog") && t.contains("found (not read)"), "{t}");
    assert_eq!(s.borrow().sent.len(), 2);
}

#[test]
fn a_budget_that_runs_out_mid_batch_stops_it_there() {
    let (mut b, s) = backend_with(|e| e.with_budgets(Budgets { actions_per_minute: Some(3), ..Budgets::default() }));
    let (t, e) = fill(&mut b, json!([{"id": "0.0", "value": "A"}, {"id": "0.1", "value": "B"}, {"id": "0.2", "value": "c@d.test"}, {"id": "0.3", "value": "1"}, {"id": "0.12", "value": "Paris"}]));
    assert!(e, "{t}");
    assert!(t.starts_with("3 of 5 committed"), "{t}");
    assert!(t.contains("rate_limited"), "the budget's own words: {t}");
    let untried = t.lines().find(|l| l.starts_with("not tried")).unwrap();
    assert!(!untried.contains(", ") && !untried.ends_with("none"), "the one after it was not tried: {t}");
    assert_eq!(s.borrow().sent.len(), 3, "the engine refused the fourth fill before the page saw it");
}

#[test]
fn the_stop_key_stops_the_batch() {
    let (mut b, s) = backend();
    s.borrow_mut().stop_after = Some(2);
    let (t, e) = fill(&mut b, json!([{"id": "0.0", "value": "A"}, {"id": "0.1", "value": "B"}, {"id": "0.2", "value": "c@d.test"}, {"id": "0.12", "value": "Paris"}]));
    assert!(e && t.contains("stopped"), "{t}");
    assert!(s.borrow().sent.len() <= 2, "nothing reached the page after the stop: {:?}", s.borrow().sent);
}

#[test]
fn a_rule_that_asks_about_fills_refuses_the_batch_before_anything_changes() {
    let s = Rc::new(RefCell::new(State { fields: form(), url: "https://a.test/apply".into(), ..State::default() }));
    let mut b = Local(Engine::new(Browser(s.clone()), Policy::deny(vec![]).with_ask(AskRules { actions: vec!["set_value".into()], ..AskRules::default() })));
    let (t, e) = fill(&mut b, json!([{"id": "0.0", "value": "A"}, {"id": "0.1", "value": "B"}]));
    assert!(e && t.contains("approve") && t.contains("one at a time"), "{t}");
    assert!(s.borrow().sent.is_empty(), "{:?}", s.borrow().sent);
}

#[test]
fn an_option_that_is_not_there_is_reported_and_the_rest_filled() {
    let (mut b, s) = backend();
    let (t, e) = fill(&mut b, json!([{"id": "0.8", "value": "Weekends"}, {"id": "0.12", "value": "Paris"}]));
    assert!(e && t.starts_with("1 of 2 committed"), "{t}");
    assert!(t.contains("not attempted: no option \"Weekends\"") && t.contains("\"Full time\"") && t.contains("\"Part time\""), "{t}");
    assert_eq!(s.borrow().sent.len(), 1);
}

#[test]
fn names_from_the_form_list_work_and_the_answer_uses_them() {
    let (mut b, s) = backend();
    let (list, e) = call(&mut b, "browser_form_snapshot", json!({"app": "Chrome"}));
    assert!(!e, "{list}");
    let name = |label: &str| list.lines().find(|l| l.contains(label)).unwrap().split(' ').next().unwrap().to_string();
    let (email, city) = (name("\"Email\""), name("\"City\""));
    assert!(email.starts_with('e'), "{list}");
    let (t, _) = fill(&mut b, json!([{"id": email.clone(), "value": "x@y.test"}, {"id": city, "value": "Paris"}]));
    assert_eq!(t, "2 of 2 committed (each read back; nothing submitted)");
    // a field that does not take its value is reported by the name the model knows it by
    s.borrow_mut().on_fill.insert("0.2".into(), Page::Reverts);
    let (t, _) = fill(&mut b, json!([{"id": email.clone(), "value": "x@y.test"}]));
    assert!(t.lines().nth(1).unwrap().starts_with(&format!("{email} \"Email\"")), "{t}");
}

#[test]
fn many_failures_are_capped_and_counted() {
    let (mut b, s) = backend();
    let mut fields = vec![];
    for i in 0..15 { fields.push(text(&format!("0.{i}"), &format!("Field {i}"))); }
    s.borrow_mut().fields = fields;
    for i in 0..15 { s.borrow_mut().on_fill.insert(format!("0.{i}"), Page::Reverts); }
    let entries: Vec<Value> = (0..15).map(|i| json!({"id": format!("0.{i}"), "value": "v"})).collect();
    let (t, e) = fill(&mut b, json!(entries));
    assert!(e && t.starts_with("0 of 15 committed"), "{t}");
    assert_eq!(t.lines().filter(|l| l.contains("did not keep it")).count(), 10, "{t}");
    assert!(t.lines().last().unwrap() == "and 5 more not committed", "{t}");
}

#[test]
fn return_state_appends_the_fields_as_they_are_now() {
    let (mut b, _) = backend();
    let (t, e) = call(&mut b, "browser_fill", json!({"app": "Chrome", "entries": [{"id": "0.0", "value": "Ada"}], "return_state": true}));
    assert!(!e, "{t}");
    assert!(t.starts_with("1 of 1 committed") && t.contains("form fields of") && t.contains("= \"Ada\""), "{t}");
}

#[test]
fn a_single_fill_still_works_and_says_what_it_needs() {
    let (mut b, s) = backend();
    let (t, e) = call(&mut b, "browser_fill", json!({"app": "Chrome", "id": "0.0", "text": "Ada"}));
    assert!(!e, "{t}");
    assert_eq!(s.borrow().sent.len(), 1);
    let (t, e) = call(&mut b, "browser_fill", json!({"app": "Chrome", "id": "0.0"}));
    assert!(e && t.contains("`entries`"), "{t}");
}

// ---- review fixes: every fill judged for approval, self-heal kept in step with the plan, no secret echoed, what is
// reported kept is checked, one read after the run, radio groups per form, one voice when the run stops, the schema's shapes ----

fn approve_single_fill(b: &mut Local<Browser>, id: &str, text: &str) {
    let (t, e) = call(b, "browser_fill", json!({"app": "Chrome", "id": id, "text": text}));
    assert!(e && t.contains("approval_required"), "{t}");
    let at = t.find("ap-").unwrap_or_else(|| panic!("no approval id in {t}"));
    let approval: String = t[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    b.0.decide_approval(&approval, true, "approver-1").unwrap();
}

#[test]
fn an_approved_first_fill_does_not_let_the_rest_of_an_asking_batch_run() {
    let s = Rc::new(RefCell::new(State { fields: form(), url: "https://a.test/apply".into(), ..State::default() }));
    let mut b = Local(Engine::new(Browser(s.clone()), Policy::deny(vec![]).with_ask(AskRules { actions: vec!["set_value".into()], ..AskRules::default() })).with_approver(true));
    // the person approved exactly the first fill of the batch; the second is not approved
    approve_single_fill(&mut b, "0.0", "Ada");
    let (t, e) = fill(&mut b, json!([{"id": "0.0", "value": "Ada"}, {"id": "0.1", "value": "Lovelace"}]));
    assert!(e && t.contains("approve") && t.contains("one at a time") && t.contains("nothing was changed"), "{t}");
    assert!(!t.contains("e1,") && t.contains("e2"), "the fill that asks is named, the approved one is not: {t}");
    assert!(s.borrow().sent.is_empty(), "the approved fill ran before the batch was refused: {:?}", s.borrow().sent);
    // and the approval is still there for the single fill it was given for
    let (t, e) = call(&mut b, "browser_fill", json!({"app": "Chrome", "id": "0.0", "text": "Ada"}));
    assert!(!e, "{t}");
}

#[test]
fn an_id_that_self_heal_would_aim_at_another_element_than_the_field_judged_is_not_written() {
    let (mut b, s) = backend_with(|e| e.with_self_heal(true));
    let (list, e) = call(&mut b, "browser_form_snapshot", json!({"app": "Chrome"}));
    assert!(!e, "{list}");
    let name = |label: &str| list.lines().find(|l| l.contains(label)).unwrap().split(' ').next().unwrap().to_string();
    let (first, letter) = (name("\"First name\""), name("\"Cover letter\""));
    // the page drops Phone after the agent read it: Cover letter is now where Country was, and Country is a select that
    // would take "Dear team" as an option label
    { let mut st = s.borrow_mut(); st.fields.remove(3); renumber(&mut st.fields); }
    let (t, e) = fill(&mut b, json!([{"id": first, "value": "Ada"}, {"id": letter.clone(), "value": "Dear team"}]));
    assert!(e && t.starts_with("1 of 2 committed"), "{t}");
    let line = t.lines().find(|l| l.starts_with(&letter)).unwrap_or_else(|| panic!("{t}"));
    assert!(line.contains("not attempted") && line.contains("now names another element"), "{t}");
    assert_eq!(s.borrow().sent, [("0.0".to_string(), "Ada".to_string())], "only the field whose id still names what was judged was written");
}

#[test]
fn a_field_self_heal_follows_during_the_run_is_checked_where_it_went() {
    let (mut b, s) = backend_with(|e| e.with_self_heal(true));
    let (list, _) = call(&mut b, "browser_form_snapshot", json!({"app": "Chrome"}));
    let name = |label: &str| list.lines().find(|l| l.contains(label)).unwrap().split(' ').next().unwrap().to_string();
    // filling First name makes the page drop Phone: Cover letter moves up one while the batch runs
    s.borrow_mut().on_fill.insert("0.0".into(), Page::Shifts);
    let (t, e) = fill(&mut b, json!([{"id": name("\"First name\""), "value": "Ada"}, {"id": name("\"Cover letter\""), "value": "Dear team"}]));
    assert!(!e, "{t}");
    assert_eq!(t, "2 of 2 committed (each read back; nothing submitted)");
    let st = s.borrow();
    assert_eq!(st.fields.iter().find(|f| f.name == "Cover letter").unwrap().value.as_deref(), Some("Dear team"), "the value went to the field judged");
    assert_eq!(st.fields.iter().find(|f| f.name == "Country").unwrap().value.as_deref(), Some("Choose"), "and not to what is at its old position");
}

#[test]
fn a_value_for_a_field_that_became_a_secret_during_the_run_is_never_echoed() {
    let (mut b, s) = backend();
    s.borrow_mut().on_fill.insert("0.12".into(), Page::BecomesSecret);
    let (t, e) = fill(&mut b, json!([{"id": "0.0", "value": "Ada"}, {"id": "0.12", "value": "hunter2-do-not-echo"}]));
    assert!(e && t.starts_with("1 of 2 committed"), "{t}");
    assert!(!t.contains("hunter2"), "a value meant for what is now a secret came back: {t}");
    assert!(t.contains("wanted (not shown) found (not shown)"), "{t}");
    // and with the run stopped right after, in the read that return_state appends
    let (mut b, s) = backend();
    s.borrow_mut().on_fill.insert("0.12".into(), Page::BecomesSecret);
    s.borrow_mut().on_fill.insert("0.1".into(), Page::Gone);
    let (t, _) = call(&mut b, "browser_fill", json!({"app": "Chrome", "entries": [{"id": "0.12", "value": "hunter2-do-not-echo"}, {"id": "0.1", "value": "L"}], "return_state": true}));
    assert!(!t.contains("hunter2"), "{t}");
}

#[test]
fn a_field_a_later_fill_cleared_is_reported_as_not_kept() {
    let (mut b, s) = backend();
    // choosing a country clears the city, as such pages do
    s.borrow_mut().clears.insert("0.5".into(), "0.12".into());
    let (t, e) = fill(&mut b, json!([{"id": "0.12", "value": "Paris"}, {"id": "0.5", "value": "France"}, {"id": "0.0", "value": "Ada"}]));
    assert!(e, "{t}");
    let lines: Vec<&str> = t.lines().collect();
    assert_eq!(lines[0], "2 of 3 committed (nothing submitted); not committed:", "{t}");
    assert!(lines[1].contains("\"City\"") && lines[1].contains("wanted \"Paris\"") && lines[1].contains("found \"\"") && lines[1].contains("changed it since"), "{t}");
    assert_eq!(lines.len(), 2, "{t}");

    // a run that stops lists as kept only what is still there
    let (mut b, s) = backend();
    s.borrow_mut().clears.insert("0.1".into(), "0.0".into());
    s.borrow_mut().on_fill.insert("0.2".into(), Page::Gone);
    let (t, _) = fill(&mut b, json!([{"id": "0.0", "value": "Ada"}, {"id": "0.1", "value": "L"}, {"id": "0.2", "value": "a@b.test"}, {"id": "0.12", "value": "Paris"}]));
    let kept = t.lines().find(|l| l.starts_with("kept")).unwrap_or_else(|| panic!("{t}"));
    assert!(kept.ends_with(": e2"), "only Last name is still there: {t}");
    assert!(t.starts_with("1 of 4 committed"), "{t}");

    // a page that moved away: nothing is claimed kept
    let (mut b, s) = backend();
    s.borrow_mut().on_fill.insert("0.1".into(), Page::Moves);
    let (t, _) = fill(&mut b, json!([{"id": "0.0", "value": "Ada"}, {"id": "0.1", "value": "L"}, {"id": "0.12", "value": "Paris"}]));
    assert!(!t.lines().any(|l| l.starts_with("kept")) && t.contains("filled before the stop, not checked since (the page moved): e1"), "{t}");
}

#[test]
fn the_form_is_read_once_before_and_once_after_whatever_happens() {
    for (on_fill, return_state) in [(None, false), (None, true), (Some(Page::Reverts), true), (Some(Page::Gone), false), (Some(Page::Gone), true), (Some(Page::Dialog), true), (Some(Page::Moves), true)] {
        let (mut b, s) = backend();
        if let Some(p) = on_fill { s.borrow_mut().on_fill.insert("0.1".into(), p); }
        let (t, _) = call(&mut b, "browser_fill", json!({"app": "Chrome", "entries": [{"id": "0.0", "value": "Ada"}, {"id": "0.1", "value": "L"}, {"id": "0.12", "value": "Paris"}], "return_state": return_state}));
        assert_eq!(s.borrow().reads, 2, "{:?} return_state {return_state}: {t}", on_fill.map(|_| ()));
    }
}

#[test]
fn radio_groups_of_the_same_name_in_two_forms_are_two_groups() {
    let (mut b, s) = backend();
    let radio = |id: &str, option: &str, form: &str| FormField { id: id.into(), kind: "radio".into(), name: option.into(), option: Some(option.into()), group: Some("plan".into()), form: Some(form.into()), checked: Some(false), ..blank() };
    s.borrow_mut().fields = vec![radio("0.0", "Free", "f1"), radio("0.1", "Pro", "f1"), radio("0.2", "Free", "f2"), radio("0.3", "Pro", "f2")];
    let (t, e) = fill(&mut b, json!([{"id": "0.0", "value": "Pro"}, {"id": "0.2", "value": "Free"}]));
    assert!(!e, "{t}");
    assert_eq!(t, "2 of 2 committed (each read back; nothing submitted)");
    let checked: Vec<Option<bool>> = s.borrow().fields.iter().map(|f| f.checked).collect();
    assert_eq!(checked, [Some(false), Some(true), Some(true), Some(false)]);
    // within one form a group is still chosen in once
    let (t, e) = fill(&mut b, json!([{"id": "0.0", "value": true}, {"id": "0.1", "value": true}]));
    assert!(e && t.contains("radio group another entry already chooses in"), "{t}");
}

#[test]
fn a_stop_after_which_the_field_may_be_written_says_to_look_first_and_nothing_else() {
    let (mut b, s) = backend();
    s.borrow_mut().on_fill.insert("0.1".into(), Page::TimesOut);
    let (t, e) = fill(&mut b, json!([{"id": "0.0", "value": "Ada"}, {"id": "0.1", "value": "L"}, {"id": "0.12", "value": "Paris"}]));
    assert!(e, "{t}");
    let stopped = t.lines().find(|l| l.starts_with("stopped at")).unwrap_or_else(|| panic!("{t}"));
    assert!(stopped.contains("e2 may or may not have been written") && stopped.contains("check it with browser_form_snapshot before filling it again"), "{t}");
    let lower = t.to_lowercase();
    assert!(!lower.contains("try again") && !lower.contains("retry") && !lower.contains("repeat"), "one instruction, not two: {t}");
}

#[test]
fn entries_take_the_shapes_the_tool_list_gives_and_no_others() {
    let list: Value = serde_json::from_str(&handle(&mut backend().0, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string()).unwrap()).unwrap();
    let tool = list["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "browser_fill").unwrap().clone();
    let item = &tool["inputSchema"]["properties"]["entries"]["items"];
    assert_eq!(item["required"], json!(["id", "value"]));
    assert_eq!(item["additionalProperties"], json!(false), "an entry with another key (such as `text`) is refused, so the list says so");
    assert_eq!(item["properties"]["value"]["type"], json!(["string", "boolean", "array"]));
    for (entries, why) in [
        (json!([{"id": "0.0", "text": "Ada"}]), "text"),
        (json!([{"id": "0.0", "value": 5}]), "not text, true/false or a list of texts"),
        (json!([{"id": "0.0", "value": null}]), "not text, true/false or a list of texts"),
        (json!([{"id": "0.6", "value": ["English", 3]}]), "not text, true/false or a list of texts"),
    ] {
        let (mut b, s) = backend();
        let (t, e) = fill(&mut b, entries.clone());
        assert!(e && t.contains("invalid_input") && t.contains(why) && t.contains("othing was changed"), "{entries}: {t}");
        assert!(s.borrow().sent.is_empty());
    }
    // return_state is offered with entries only
    let (mut b, s) = backend();
    let (t, e) = call(&mut b, "browser_fill", json!({"app": "Chrome", "id": "0.0", "text": "Ada", "return_state": true}));
    assert!(e && t.contains("`return_state` goes with `entries`"), "{t}");
    assert!(s.borrow().sent.is_empty());
}

#[test]
fn a_misspelled_top_level_key_is_refused_and_nothing_is_changed() {
    let (mut b, s) = backend();
    let (t, e) = call(&mut b, "browser_fill", json!({"app": "Chrome", "entries": [{"id": "0.0", "value": "Ada"}], "return_stat": true}));
    assert!(e && t.contains("invalid_input") && t.contains("return_stat") && t.contains("othing was changed"), "{t}");
    assert!(s.borrow().sent.is_empty());
}
