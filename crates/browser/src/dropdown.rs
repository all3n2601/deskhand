//! A dropdown the page built, as the page agent describes it (`BrowserOp::Dropdown`), made safe to hand on: the words are the
//! page's. Characters a person cannot see are dropped, every length and count is capped, a secret keeps nothing but the fact that
//! it is one, and an option's position is built only from a well-formed path. Pure functions over the extension's answer.
use crate::pagetext::clean;
use deskhand_core::{parse_path, DropdownOption, DropdownState};
use serde_json::Value;

/// The most options passed on, and characters of a label or a value. A label is kept whole up to `MAX_LABEL` (as the extension reads
/// it), so that it is matched and judged (the risky words) on all it says; one longer than that is flagged `long` and never chosen. Only
/// what is shown to the model is shortened, by the tool.
pub const MAX_OPTIONS: usize = 200;
pub const MAX_LABEL: usize = 1000;
const MAX_VALUE: usize = 200;

fn whole(v: &Value, k: &str) -> String {
    clean(v.get(k).and_then(Value::as_str).unwrap_or_default()).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn text(v: &Value, k: &str, max: usize) -> String { whole(v, k).chars().take(max).collect() }

fn flag(v: &Value, k: &str) -> bool { v.get(k).and_then(Value::as_bool) == Some(true) }

/// The extension's answer for the tab at `tab_index`.
pub fn state(answer: &Value, tab_index: usize) -> DropdownState {
    let kind = match answer.get("kind").and_then(Value::as_str) { Some(k @ ("select" | "custom")) => k.to_string(), _ => "none".to_string() };
    if kind != "custom" { return DropdownState { kind, ..Default::default() }; }
    if flag(answer, "secret") { return DropdownState { kind, secret: true, ..Default::default() }; }
    let list = answer.get("options").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let mut options: Vec<DropdownOption> = list.iter().filter_map(|o| {
        let path = o.get("id")?.as_str()?;
        parse_path(path)?;
        let all = whole(o, "label");
        if all.is_empty() { return None; }
        let long = flag(o, "long") || all.chars().count() > MAX_LABEL;
        let label = all.chars().take(MAX_LABEL).collect();
        Some(DropdownOption { id: format!("{tab_index}.{path}"), label, disabled: flag(o, "disabled"), submits: flag(o, "submits"), long })
    }).collect();
    let mut more = answer.get("more").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
    if options.len() > MAX_OPTIONS {
        more = more.saturating_add(u32::try_from(options.len() - MAX_OPTIONS).unwrap_or(u32::MAX));
        options.truncate(MAX_OPTIONS);
    }
    // a pin names one of the options listed, or nothing
    let pinned = answer.get("pinned").and_then(Value::as_str).filter(|p| parse_path(p).is_some()).map(|p| format!("{tab_index}.{p}")).filter(|p| options.iter().any(|o| &o.id == p));
    DropdownState {
        kind,
        typeahead: flag(answer, "typeahead"),
        secret: false,
        locked: flag(answer, "locked"),
        submits: flag(answer, "submits"),
        open: flag(answer, "open"),
        value: Some(text(answer, "value", MAX_VALUE)),
        options,
        more,
        control: answer.get("control").and_then(Value::as_str).filter(|p| parse_path(p).is_some()).map(|p| format!("{tab_index}.{p}")),
        cut: flag(answer, "cut"),
        pinned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn options_get_tab_positions_and_clean_labels() {
        let s = state(&json!({"kind": "custom", "open": true, "typeahead": true, "value": "Pick\u{200b} one", "options": [
            {"id": "3.1", "label": "  New\u{200b}  York "}, {"id": "3.2", "label": "Ohio", "disabled": true}, {"id": "../x", "label": "bad path"}, {"id": "3.4", "label": "\u{200b}"}, {"label": "no id"}
        ], "more": 5, "control": "1.4"}), 2);
        assert_eq!(s.kind, "custom");
        assert!(s.open && s.typeahead && !s.secret);
        assert_eq!(s.value.as_deref(), Some("Pick one"));
        assert_eq!(s.options, vec![
            DropdownOption { id: "2.3.1".into(), label: "New York".into(), disabled: false, submits: false, long: false },
            DropdownOption { id: "2.3.2".into(), label: "Ohio".into(), disabled: true, submits: false, long: false },
        ]);
        assert_eq!(s.more, 5);
        assert_eq!(s.control.as_deref(), Some("2.1.4"), "the control's own position, in the same tab");
        assert_eq!(state(&json!({"kind": "custom", "control": "../x"}), 0).control, None, "a path that is not one is dropped");
    }

    #[test]
    fn a_secret_keeps_nothing_but_that_it_is_one() {
        let s = state(&json!({"kind": "custom", "secret": true, "value": "hunter2", "options": [{"id": "1", "label": "hunter2"}]}), 0);
        assert!(s.secret);
        assert!(s.value.is_none() && s.options.is_empty());
        assert!(!serde_json::to_string(&s).unwrap().contains("hunter2"));
    }

    #[test]
    fn anything_but_a_known_kind_is_none_and_carries_nothing() {
        assert_eq!(state(&json!({"kind": "select", "options": [{"id": "1", "label": "x"}]}), 0), DropdownState { kind: "select".into(), ..Default::default() });
        assert_eq!(state(&json!({"kind": "evil"}), 0).kind, "none");
        assert_eq!(state(&json!({}), 0).kind, "none");
    }

    #[test]
    fn lengths_and_counts_are_capped() {
        let many: Vec<Value> = (0..(MAX_OPTIONS + 7)).map(|i| json!({"id": format!("{i}"), "label": "x".repeat(MAX_LABEL + 50)})).collect();
        let s = state(&json!({"kind": "custom", "open": true, "options": many, "value": "v".repeat(900), "cut": true}), 0);
        assert_eq!(s.options.len(), MAX_OPTIONS);
        assert_eq!(s.more, 7);
        assert!(s.options.iter().all(|o| o.label.chars().count() == MAX_LABEL && o.long), "cut to the bound and flagged");
        assert_eq!(s.value.unwrap().chars().count(), MAX_VALUE);
        assert!(s.cut);
    }

    #[test]
    fn a_label_is_kept_whole_up_to_the_bound_so_its_last_words_are_judged() {
        let label = format!("{}and delete my account", "Premium plan, billed yearly, ".repeat(6));
        assert!(label.chars().count() > 120);
        let s = state(&json!({"kind": "custom", "open": true, "options": [{"id": "1", "label": label}, {"id": "2", "label": "short", "long": true}]}), 0);
        assert_eq!(s.options[0].label, label.trim());
        assert!(!s.options[0].long && s.options[1].long, "the extension's own flag is kept");
    }

    #[test]
    fn a_pin_names_one_of_the_listed_options_or_nothing() {
        let s = state(&json!({"kind": "custom", "open": true, "options": [{"id": "3.1", "label": "Ohio"}], "pinned": "3.1"}), 1);
        assert_eq!(s.pinned.as_deref(), Some("1.3.1"));
        assert_eq!(state(&json!({"kind": "custom", "open": true, "options": [{"id": "3.1", "label": "Ohio"}], "pinned": "3.9"}), 1).pinned, None, "not listed");
        assert_eq!(state(&json!({"kind": "custom", "open": true, "options": [{"id": "3.1", "label": "Ohio"}], "pinned": "../3.1"}), 1).pinned, None);
    }
}
