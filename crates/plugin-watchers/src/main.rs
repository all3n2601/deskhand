//! The `watchers` plugin.
use deskhand_core::EventKind;
use deskhand_plugin_sdk::{run_with, Delivered, Hooks, Kernel, PluginError};
use deskhand_plugin_workflows::{run as run_workflow, KernelApi};
use deskhand_plugin_watchers::{store, Decision, Rule, Then, Watchers};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

fn dir() -> PathBuf {
    std::env::var_os("DESKHAND_WATCHERS_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("watchers"))
}

fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0) }

#[derive(Default)]
struct State {
    watchers: Watchers,
    /// subscription id -> rule name
    subs: HashMap<String, String>,
}

fn subscribe(k: &mut Kernel, st: &mut State, rule: &Rule) -> Result<(), PluginError> {
    let kinds: Option<Vec<EventKind>> = rule.kinds.clone();
    let id = k.subscribe(&rule.app, kinds.as_deref())?;
    st.subs.insert(id, rule.name.clone());
    Ok(())
}

fn fire(k: &mut Kernel, st: &mut State, rule_name: &str, d: &Delivered) {
    let Some(rule) = st.watchers.get(rule_name).cloned() else { return };
    let started = now_ms();
    let (outcome, detail) = match &rule.then {
        Then::Log => ("logged", Value::Null),
        Then::Workflow { workflow, params } => match run_workflow(workflow, params, &mut KernelApi(k)) {
            Ok(r) if r.completed => ("workflow_completed", json!(r.results.len())),
            Ok(r) => ("workflow_failed", json!(r.results.last().map(|s| s.detail.clone()))),
            Err((code, m)) => ("workflow_refused", json!(format!("{code}: {m}"))),
        },
    };
    st.watchers.finished(rule_name, now_ms());
    store::log(&dir(), &json!({"ts_ms": started, "rule": rule_name, "outcome": outcome, "detail": detail, "event": d.event}));
}

fn main() -> std::io::Result<()> {
    let state = Rc::new(RefCell::new(State::default()));
    let (s_start, s_event, s_tool) = (Rc::clone(&state), Rc::clone(&state), Rc::clone(&state));

    let hooks = Hooks {
        on_start: Some(Box::new(move |k: &mut Kernel| {
            let (rules, bad) = store::load_all(&dir());
            for b in bad { store::log(&dir(), &json!({"ts_ms": now_ms(), "outcome": "rule_unreadable", "detail": b})); }
            let mut st = s_start.borrow_mut();
            for r in rules {
                if st.watchers.add(r.clone()).is_err() { continue; }
                if let Err(e) = subscribe(k, &mut st, &r) {
                    store::log(&dir(), &json!({"ts_ms": now_ms(), "rule": r.name, "outcome": "subscribe_failed", "detail": e.code}));
                }
            }
        })),
        on_event: Some(Box::new(move |k: &mut Kernel, d: Delivered| {
            let mut st = s_event.borrow_mut();
            let Some(name) = st.subs.get(&d.subscription).cloned() else { return };
            match st.watchers.decide(&name, &d.event, d.ts_ms, now_ms()) {
                Decision::Fire => fire(k, &mut st, &name, &d),
                Decision::RateLimited => store::log(&dir(), &json!({"ts_ms": now_ms(), "rule": name, "outcome": "rate_limited"})),
                Decision::Cooldown | Decision::NoMatch => {}
            }
        })),
    };

    run_with("watchers", env!("CARGO_PKG_VERSION"), move |k, tool, args| match tool {
        "add" => {
            let rule: Rule = serde_json::from_value(args.get("rule").cloned().unwrap_or(Value::Null)).map_err(|e| PluginError::invalid(format!("rule: {e}")))?;
            let mut st = s_tool.borrow_mut();
            st.watchers.add(rule.clone()).map_err(PluginError::invalid)?;
            if let Err(e) = subscribe(k, &mut st, &rule) {
                st.watchers.remove(&rule.name);
                return Err(e); // e.g. permission_denied, or the app is not allowed: nothing is saved
            }
            store::save(&dir(), &rule).map_err(|e| PluginError::new("unavailable", e))?;
            Ok(json!({"added": rule.name}))
        }
        "remove" => {
            let name = args.get("name").and_then(Value::as_str).ok_or_else(|| PluginError::invalid("missing name"))?.to_string();
            let mut st = s_tool.borrow_mut();
            let subs: Vec<String> = st.subs.iter().filter(|(_, n)| **n == name).map(|(s, _)| s.clone()).collect();
            for s in subs { let _ = k.unsubscribe(&s); st.subs.remove(&s); }
            let removed = st.watchers.remove(&name);
            store::delete(&dir(), &name).map_err(PluginError::invalid)?;
            Ok(json!({"removed": removed}))
        }
        "list" => {
            let st = s_tool.borrow();
            Ok(json!(st.watchers.rules().iter().map(|r| {
                let (fired, skipped) = st.watchers.counts(&r.name);
                json!({"name": r.name, "app": r.app, "kinds": r.kinds, "contains": r.contains, "cooldown_ms": r.cooldown_ms, "fired": fired, "skipped": skipped,
                       "then": match &r.then { Then::Log => json!("log"), Then::Workflow { workflow, .. } => json!({"workflow": workflow.name}) }})
            }).collect::<Vec<_>>()))
        }
        "log" => {
            let n = args.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 500) as usize;
            Ok(json!(store::tail(&dir(), n)))
        }
        other => Err(PluginError::new("not_found", format!("no tool {other:?}"))),
    }, hooks)
}
