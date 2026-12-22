//! `browser_select_option` on a dropdown the page built (a React-style combobox, a `ul`/`li` list behind a button, a typeahead): there
//! is no `<select>` to set, so it is chosen the way a person would, in steps that are each an ordinary engine action:
//!
//! 1. press the control (`press`: the risky-label check, approvals, budgets, the stop and the audit log, as for any press);
//! 2. if no list shows and the control takes typing, put the label in it (`set_value`: the secret guard refuses a password, a code or a
//!    card field) so the list filters to it; if still none, press Down (`press_key`) as a keyboard user would;
//! 3. read the options the list shows (`BrowserOp::Dropdown`, read-only), pick one by its whole visible label here, find it again by
//!    that label in the list as it is right before the press (`pin`: exactly one option must have it, still enabled), and press it
//!    (`press`, judged by the option's own whole label; the page agent refuses the press if, as it is made, the element is not the
//!    pinned option, still in the list, saying the same words);
//! 4. read what the control shows, close the list with Escape if it stayed open, and say whether the choice took.
//!
//! A rule that would ask a person about one of the steps makes the call refuse before anything is done (as `browser_press_key` with
//! an `id` does): the steps are then made one at a time, each asked about on its own. Nothing here submits a form: a control or an
//! option that is a submit button is never pressed, and no step presses Enter.
use crate::backend::Backend;
use crate::tools::{run_action_plain, ToolResult};
use deskhand_core::{quote, token, Action, BrowserOp, CapResult, Capability, DropdownOption, DropdownState, ElementId, ErrorCode, PlanVerdict};

/// The roles a dropdown's control can have in `read_tree`: a combobox or a select, a button that opens a list, a typeahead's box, a
/// listbox. Anything else is refused before the page is asked.
pub(crate) const ROLES: [&str; 4] = ["AXPopUpButton", "AXButton", "AXTextField", "AXList"];

/// How long to wait for a list to show after a step, in milliseconds.
const LIST_WAIT_MS: u32 = 1500;
/// The most labels a refusal lists.
const SHOWN_IN_ERROR: usize = 20;
/// The most characters of a label shown to the model (a label is matched and judged whole; only what is shown is shortened).
const SHOWN_LABEL: usize = 120;

/// A label as shown to the model: quoted, and shortened past `SHOWN_LABEL` characters.
pub(crate) fn said(label: &str) -> String {
    if label.chars().count() <= SHOWN_LABEL { return quote(label); }
    quote(&format!("{}…", label.chars().take(SHOWN_LABEL - 1).collect::<String>()))
}

/// Which option a label names.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Pick<'a> {
    One(&'a DropdownOption),
    /// More than one option fits at the first tier that has any.
    Ambiguous(Vec<&'a DropdownOption>),
    Missing,
}

/// Case and runs of white space do not matter.
fn norm(s: &str) -> String { s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase() }

/// The option `want` names: the one whose label is it (any case), else the only one whose label starts with it, else the only one
/// whose label contains it. Two at the first tier that has any is ambiguous, whatever the later tiers say: "New York" names the
/// option "New York" even beside "New York City", and "New" names neither.
pub(crate) fn choose<'a>(options: &'a [DropdownOption], want: &str) -> Pick<'a> {
    let w = norm(want);
    if w.is_empty() { return Pick::Missing; }
    let tiers: [&dyn Fn(&str) -> bool; 3] = [&|l: &str| l == w, &|l: &str| l.starts_with(&w), &|l: &str| l.contains(&w)];
    for fits in tiers {
        let hits: Vec<&DropdownOption> = options.iter().filter(|o| fits(&norm(&o.label))).collect();
        match hits.len() {
            0 => continue,
            1 => return Pick::One(hits[0]),
            _ => return Pick::Ambiguous(hits),
        }
    }
    Pick::Missing
}

/// Whether what the control shows is the option that was pressed: the label itself, or a value that holds it ("State: Ohio").
pub(crate) fn shows(value: &str, label: &str) -> bool {
    let (v, l) = (norm(value), norm(label));
    !l.is_empty() && (v == l || v.contains(&l))
}

/// Up to `SHOWN_IN_ERROR` labels, quoted, with the disabled ones marked and the rest counted.
pub(crate) fn labels(options: &[&DropdownOption], more: u32) -> String {
    let mut s = options.iter().take(SHOWN_IN_ERROR).map(|o| format!("{}{}", said(&o.label), if o.disabled { " [disabled]" } else { "" })).collect::<Vec<_>>().join(", ");
    let rest = options.len().saturating_sub(SHOWN_IN_ERROR) + more as usize;
    if rest > 0 { s.push_str(&format!(" (and {rest} more not listed)")); }
    if s.is_empty() { s.push_str("(no options)"); }
    s
}

/// Read the dropdown `id`; a read that lists options also says where the control is now, and `id` follows it.
fn read<B: Backend>(b: &mut B, app: &str, id: &mut String, wait_ms: u32, done: bool, why: fn(ErrorCode, Option<&str>) -> String) -> Result<DropdownState, ToolResult> {
    read_op(b, app, id, BrowserOp::Dropdown { id: id.clone(), wait_ms, done, pin: None }, why)
}

fn read_op<B: Backend>(b: &mut B, app: &str, id: &mut String, op: BrowserOp, why: fn(ErrorCode, Option<&str>) -> String) -> Result<DropdownState, ToolResult> {
    let r = b.capability(&Capability::Browser { app: app.to_string(), op });
    let state = match r {
        Ok(CapResult::Text { text }) => serde_json::from_str::<DropdownState>(&text).map_err(|_| ToolResult::err("error: unsupported: unexpected answer".into()))?,
        Ok(_) => return Err(ToolResult::err("error: unsupported: unexpected answer".into())),
        Err(c) => return Err(ToolResult::err(why(c, Some(app)))),
    };
    // the options' ids are positions in the page as it is now: what the engine remembers the agent saw must be this page, or a self-heal
    // would re-aim the press at whatever stood at that position in an older read
    if !state.options.is_empty() {
        if let Err(c) = b.tree_view(app, false) { return Err(ToolResult::err(why(c, Some(app)))); }
        if let Some(c) = &state.control { id.clone_from(c); }
    }
    Ok(state)
}

/// Find `option` again, by its whole label, in the list of the dropdown `id` as it is now, and pin it (see `BrowserOp::Dropdown`): the
/// id to press, or why nothing may be. Exactly one option must have the label, and it must still be one that may be pressed.
fn recheck<B: Backend>(b: &mut B, app: &str, id: &mut String, option: &DropdownOption, why: fn(ErrorCode, Option<&str>) -> String) -> Result<String, ToolResult> {
    let op = BrowserOp::Dropdown { id: id.clone(), wait_ms: 0, done: false, pin: Some(option.label.clone()) };
    let now = read_op(b, app, id, op, why)?;
    let want = norm(&option.label);
    let same: Vec<&DropdownOption> = now.options.iter().filter(|o| norm(&o.label) == want).collect();
    let changed = |what: String| ToolResult::err(format!("error: conflict: the list changed between reading it and pressing: {what}, so nothing was pressed. Read it again and retry"));
    match (same.as_slice(), &now.pinned) {
        ([], _) => Err(changed(format!("no option is labelled {} any more", said(&option.label)))),
        ([o], Some(p)) if &o.id == p && !o.disabled && !o.submits && !o.long => Ok(p.clone()),
        ([o], _) if o.disabled => Err(changed(format!("the option {} is now disabled", said(&option.label)))),
        ([_], _) => Err(changed(format!("the option {} could not be checked", said(&option.label)))),
        (many, _) => Err(changed(format!("{} options are now labelled {}", many.len(), said(&option.label)))),
    }
}

/// Whether a rule would ask a person before `action`.
fn asks<B: Backend>(b: &mut B, app: &str, action: &Action) -> bool { matches!(b.plan(app, action), Ok(p) if p.verdict == PlanVerdict::WouldAsk) }

/// A step that failed, with what had been done before it.
fn failed(mut r: ToolResult, step: &str, done: &[String]) -> ToolResult {
    r.text.push_str(&format!("\n(step that failed: {step}; done before it: {})", if done.is_empty() { "nothing".to_string() } else { done.join(", ") }));
    r
}

/// Choose `want` in the dropdown `id` (a position), which `first` (a fresh `BrowserOp::Dropdown` read) says is one the page built.
pub(crate) fn select<B: Backend>(b: &mut B, app: &str, id: &str, want: &str, first: DropdownState, why: fn(ErrorCode, Option<&str>) -> String) -> ToolResult {
    let name = b.refs().name(app, id);
    // the control's position can move when its list shows (a list the page puts before it): each read says where it is now
    let mut id = id.to_string();
    let tok = token(&name);
    if first.secret { return ToolResult::err(format!("error: unsupported: {tok} is a secret field (a password, a code, a card detail): nothing is chosen in it. Ask the person, or use browser_request_credentials")); }
    if first.locked { return ToolResult::err(format!("error: unsupported: {tok} is disabled or read-only: nothing was pressed")); }
    if first.submits { return ToolResult::err(format!("error: unsupported: pressing {tok} would submit its form, so it was not pressed. Nothing was done")); }
    if want.trim().is_empty() { return ToolResult::err("error: invalid_input: `option` is the visible label of the option to choose".into()); }
    let before = first.value.clone().unwrap_or_default();
    let type_in = |id: &str| Action::SetValue(ElementId(id.to_string()), want.to_string());
    let (open, down, escape) = (Action::Click(ElementId(id.clone())), Action::Key("Down".into()), Action::Key("Escape".into()));
    let first_type = type_in(&id);
    // a rule that asks a person about a step: doing the first steps and then holding the last would leave half a choice made
    let mut planned = vec![&open, &down, &escape];
    if first.typeahead { planned.push(&first_type); }
    if planned.into_iter().any(|a| asks(b, app, a)) {
        return ToolResult::err(format!("error: invalid_input: choosing in {tok} takes several actions (press it, maybe type the label or press Down, press the option, Escape) and a rule asks a person to approve one of them, so nothing was done. Make the steps one at a time: press {tok}, then read_tree (the open list's options are MenuItems) and press the option"));
    }
    let mut done: Vec<String> = vec![];
    let mut state = first;
    if state.options.is_empty() {
        let r = run_action_plain(b, app, open.clone(), why);
        if r.is_error { return failed(r, "pressing the dropdown", &done); }
        done.push("pressed it".into());
        state = match read(b, app, &mut id, LIST_WAIT_MS, false, why) { Ok(s) => s, Err(e) => return failed(e, "reading its list", &done) };
    }
    if state.typeahead && (state.options.is_empty() || choose(&state.options, want) == Pick::Missing) {
        let r = run_action_plain(b, app, type_in(&id), why);
        // a box that reformats what it is given still filters on it: only a refusal stops here
        if r.is_error && !r.text.starts_with("error: verify_failed") { return failed(r, "typing the label to filter the list", &done); }
        done.push(format!("typed {}", quote(want)));
        state = match read(b, app, &mut id, LIST_WAIT_MS, false, why) { Ok(s) => s, Err(e) => return failed(e, "reading its list", &done) };
    }
    if state.options.is_empty() {
        let r = run_action_plain(b, app, down.clone(), why);
        if r.is_error { return failed(r, "pressing Down to open the list", &done); }
        done.push("pressed Down".into());
        state = match read(b, app, &mut id, LIST_WAIT_MS, false, why) { Ok(s) => s, Err(e) => return failed(e, "reading its list", &done) };
    }
    if state.options.is_empty() {
        return ToolResult::err(format!("error: unsupported: no list of options showed after {} ({}): nothing was chosen. Look at the page (read_tree, browser_screenshot) and press what opens it", tok, done.join(", ")));
    }
    let all: Vec<&DropdownOption> = state.options.iter().collect();
    // the list is not left open behind a refusal (Escape closes it; a refused Escape changes nothing), and the listing is forgotten
    let refuse = |b: &mut B, id: &str, text: String| -> ToolResult {
        let _ = run_action_plain(b, app, escape.clone(), why);
        let _ = read(b, app, &mut id.to_string(), 0, true, why);
        ToolResult::err(text)
    };
    let option = match choose(&state.options, want) {
        Pick::Missing => {
            // a long list may render only what is near its scroll position (a virtualised list), or have been read only in part
            let partial = if state.cut || state.more > 0 { " The list was not read to its end." } else { "" };
            let hint = if state.typeahead { "" } else { " A long list may show more options as it scrolls: scroll it (scroll) and retry, or ask the person." };
            return refuse(b, &id, format!("error: invalid_input: no option of {tok} is labelled {} (nor starts with or contains it); nothing was chosen. The list shows: {}.{partial}{hint}", quote(want), labels(&all, state.more)));
        }
        Pick::Ambiguous(hits) => return refuse(b, &id, format!("error: invalid_input: {} fits {} options of {tok}, so nothing was chosen and the list was closed; give a label only one of them fits, or if they share one, press {tok}, read_tree (the open list's options are MenuItems) and press the one you mean. They are: {}", quote(want), hits.len(), labels(&hits, 0))),
        Pick::One(o) if o.disabled => return refuse(b, &id, format!("error: unsupported: the option {} of {tok} is disabled; nothing was chosen", said(&o.label))),
        Pick::One(o) if o.submits => return refuse(b, &id, format!("error: unsupported: pressing the option {} would submit a form, so it was not pressed", said(&o.label))),
        Pick::One(o) if o.long => return refuse(b, &id, format!("error: unsupported: the option {} of {tok} has a label too long to read whole, so what pressing it does cannot be judged and it was not pressed. Ask the person", said(&o.label))),
        Pick::One(o) => o.clone(),
    };
    // right before the press: the same option, found again by its label, pinned so that the press itself is checked as it is made
    let press_id = match recheck(b, app, &mut id, &option, why) { Ok(p) => p, Err(e) => return refuse(b, &id, e.text) };
    let press = Action::Click(ElementId(press_id));
    if asks(b, app, &press) {
        return refuse(b, &id, format!("error: invalid_input: a rule asks a person before pressing the option {}, so it was not pressed and the list was closed. Make the steps one at a time: press {tok}, then press the option", said(&option.label)));
    }
    let r = run_action_plain(b, app, press, why);
    if r.is_error {
        let _ = read(b, app, &mut id.clone(), 0, true, why); // forget the listing and the pin: nothing else is checked against them
        return failed(r, &format!("pressing the option {}", said(&option.label)), &done);
    }
    done.push(format!("pressed the option {}", said(&option.label)));
    let mut after = match read(b, app, &mut id, 0, true, why) { Ok(s) => s, Err(e) => return failed(e, "reading what it shows", &done) };
    if after.open {
        let r = run_action_plain(b, app, escape, why);
        if !r.is_error {
            done.push("pressed Escape to close the list".into());
            if let Ok(s) = read(b, app, &mut id, 0, true, why) { after = s; }
        }
    }
    let value = after.value.unwrap_or_default();
    if !shows(&value, &option.label) {
        return ToolResult::err(format!("error: verify_failed: {tok} shows {}, not {} ({}): the page did not take the choice. Read it (browser_form_snapshot) before retrying", said(&value), said(&option.label), done.join(", ")));
    }
    ToolResult::ok(format!("chose {} in {tok} (a dropdown the page built: {}); verified\nbefore: {}\nafter:  {}", said(&option.label), done.join(", "), said(&before), said(&value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(labels: &[&str]) -> Vec<DropdownOption> {
        labels.iter().enumerate().map(|(i, l)| DropdownOption { id: format!("0.{i}"), label: l.to_string(), disabled: l.starts_with('~'), submits: false, long: false }).collect()
    }
    fn picked(o: &[DropdownOption], want: &str) -> Option<String> { match choose(o, want) { Pick::One(x) => Some(x.label.clone()), _ => None } }

    #[test]
    fn an_exact_label_in_any_case_wins_over_longer_ones() {
        let o = opts(&["New York", "New York City", "Newark"]);
        assert_eq!(picked(&o, "new  york"), Some("New York".into()));
        assert_eq!(picked(&o, " NEW YORK CITY "), Some("New York City".into()));
    }

    #[test]
    fn a_unique_prefix_then_a_unique_part_names_an_option() {
        let o = opts(&["California", "Colorado", "North Carolina", "South Carolina"]);
        assert_eq!(picked(&o, "cali"), Some("California".into()), "prefix");
        assert_eq!(picked(&o, "rado"), Some("Colorado".into()), "contains");
        assert!(matches!(choose(&o, "Carolina"), Pick::Ambiguous(h) if h.len() == 2), "two contain it");
        assert!(matches!(choose(&o, "C"), Pick::Ambiguous(h) if h.len() == 2), "a prefix two share is ambiguous even if one contains it too");
    }

    #[test]
    fn two_options_with_the_same_label_are_ambiguous_and_nothing_is_missing_but_reported() {
        let o = opts(&["Springfield", "springfield", "Shelbyville"]);
        assert!(matches!(choose(&o, "Springfield"), Pick::Ambiguous(h) if h.len() == 2));
        assert_eq!(choose(&o, "Ogdenville"), Pick::Missing);
        assert_eq!(choose(&o, "   "), Pick::Missing, "an empty label names nothing");
        assert_eq!(choose(&[], "x"), Pick::Missing);
    }

    #[test]
    fn a_disabled_option_is_still_found_so_it_can_be_refused_by_name() {
        let o = opts(&["Alaska", "~Hawaii"]);
        assert!(matches!(choose(&o, "~hawaii"), Pick::One(x) if x.disabled));
    }

    #[test]
    fn what_the_control_shows_must_hold_the_label() {
        assert!(shows("California", "california"));
        assert!(shows("State: California", "California"));
        assert!(!shows("Select...", "California"));
        assert!(!shows("Cal", "California"), "a part of the label is not the label");
        assert!(!shows("anything", ""), "an empty label proves nothing");
    }

    #[test]
    fn a_refusal_lists_at_most_twenty_labels_and_counts_the_rest() {
        let many: Vec<String> = (0..25).map(|i| format!("Option {i}")).collect();
        let o = opts(&many.iter().map(String::as_str).collect::<Vec<_>>());
        let all: Vec<&DropdownOption> = o.iter().collect();
        let s = labels(&all, 3);
        assert_eq!(s.matches("\"Option ").count(), 20);
        assert!(s.ends_with("(and 8 more not listed)"), "{s}");
        let d = opts(&["~Gone"]);
        assert_eq!(labels(&d.iter().collect::<Vec<_>>(), 0), "\"~Gone\" [disabled]");
        assert_eq!(labels(&[], 0), "(no options)");
    }
}
