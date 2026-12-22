use deskhand_core::{Action, Api, ElementId, Engine, ErrorCode, FakePlatform, Hub, ManualClock, MemoryLog, Node, Platform, Policy};
use deskhand_eval::{run_task, tasks, Goal, RoleAgent, ScriptedAgent, Task, Variant};
use deskhand_plugin_workflows::{from_trace, run, Selector, Step, Workflow};
use deskhand_plugins::{Grants, Permission, PluginHost};
use deskhand_rpc::Extension;
use deskhand_trace::{Header, Recorder, Trace};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn task(id: &str) -> Task { tasks().into_iter().find(|t| t.id == id).unwrap_or_else(|| panic!("{id}")) }

/// Record the role-based agent doing `base` on the normal UI.
fn record(base: &str) -> Trace {
    let t = task(&format!("{base}@normal"));
    run_task(&t, &mut RoleAgent).trace.unwrap()
}

fn engine_for(t: &Task) -> Engine<FakePlatform> { Engine::new(t.platform(), t.policy.clone()) }

fn goal_met(t: &Task, tree: &Node) -> bool {
    match &t.goal {
        Goal::Values(vs) => vs.iter().all(|(s, want)| tree.find(&s.role, s.title.as_deref()).is_some_and(|n| n.value.clone().unwrap_or_default() == *want)),
        _ => unreachable!("only mutating tasks are replayed"),
    }
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> { pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() }

#[test]
fn a_workflow_recorded_on_the_normal_ui_runs_on_the_shifted_one_where_a_blind_script_fails() {
    let trace = record("form-submit");
    let w = from_trace("signup", &trace, &map(&[("Ada", "name"), ("a@b.c", "email")])).unwrap();
    assert_eq!(w.params, ["email", "name"]);
    assert_eq!(w.steps.len(), 3);
    assert!(matches!(&w.steps[0], Step::AppendText { text, .. } if text == "{{name}}"));

    // new inputs, and a UI that has moved (banner inserted, fields swapped)
    let shifted = task("form-submit@shifted");
    let mut e = engine_for(&shifted);
    let r = run(&w, &map(&[("name", "Grace"), ("email", "grace@navy.mil")]), &mut e).unwrap();
    assert!(r.completed, "{r:?}");
    let tree = e.platform.tree("Pages").unwrap();
    assert_eq!(tree.find("AXTextField", Some("Name")).unwrap().value.as_deref(), Some("Grace"));
    assert_eq!(tree.find("AXTextField", Some("Email")).unwrap().value.as_deref(), Some("grace@navy.mil"));
    assert_eq!(tree.find("AXTextArea", Some("Status")).unwrap().value.as_deref(), Some("OK"), "the Submit click found its button");

    // the same recording, replayed blindly by id on the shifted UI, does not get there
    let mut scripted = ScriptedAgent::new();
    for t in tasks().iter().filter(|t| t.variant == Variant::Normal) {
        let tree = t.platform().tree(&t.app).unwrap();
        let ids = t.plan.iter().map(|i| match i {
            deskhand_eval::Intent::Append { sel, .. } | deskhand_eval::Intent::Press { sel } => {
                tree.find(&sel.role, sel.title.as_deref()).map(|n| n.id.clone()).unwrap_or_else(|| "9999".into())
            }
        }).collect();
        scripted.known.insert(t.script_key(), ids);
    }
    assert!(!run_task(&shifted, &mut scripted).success);
}

#[test]
fn every_mutating_eval_task_survives_the_ui_shift_as_a_workflow() {
    let bases: Vec<String> = tasks().iter().filter(|t| t.variant == Variant::Normal && matches!(t.goal, Goal::Values(_))).map(|t| t.base_id().to_string()).collect();
    assert_eq!(bases.len(), 10);
    for base in bases {
        let w = from_trace(&base, &record(&base), &BTreeMap::new()).unwrap_or_else(|e| panic!("{base}: {e}"));
        let shifted = task(&format!("{base}@shifted"));
        let mut e = engine_for(&shifted);
        let r = run(&w, &BTreeMap::new(), &mut e).unwrap();
        assert!(r.completed, "{base}: {r:?}");
        assert!(goal_met(&shifted, &e.platform.tree("Pages").unwrap()), "{base}: final state is wrong");
    }
}

#[test]
fn parameters_are_checked_before_anything_is_touched() {
    let w = from_trace("signup", &record("form-both"), &map(&[("Ada", "name"), ("ada@example.com", "email")])).unwrap();
    let t = task("form-both@normal");
    let mut e = engine_for(&t);
    let err = run(&w, &map(&[("name", "x")]), &mut e).unwrap_err();
    assert!(err.1.contains("missing parameter \"email\""), "{err:?}");
    assert_eq!(err.0, ErrorCode::InvalidInput);
    assert_eq!(e.metrics().unwrap().actions, 0, "a missing input must not leave a half-done run");
    // a value that itself looks like a placeholder is just text, not a second round of substitution
    let r = run(&w, &map(&[("name", "{{email}}"), ("email", "e@x.y")]), &mut e).unwrap();
    assert!(r.completed, "{r:?}");
    let tree = e.platform.tree("Pages").unwrap();
    assert_eq!(tree.find("AXTextField", Some("Name")).unwrap().value.as_deref(), Some("{{email}}"), "typed literally, not expanded");
    assert_eq!(tree.find("AXTextField", Some("Email")).unwrap().value.as_deref(), Some("e@x.y"));
}

#[test]
fn a_step_whose_target_is_gone_stops_the_run_instead_of_guessing() {
    let w = from_trace("stamp", &record("stamp-twice"), &BTreeMap::new()).unwrap();
    // an app with no Stamp button at all (the 'notes' scenario)
    let t = task("notes-append@normal");
    let mut e = engine_for(&t);
    let r = run(&w, &BTreeMap::new(), &mut e).unwrap();
    assert!(!r.completed);
    assert_eq!(r.results.len(), 1);
    assert!(r.results[0].detail.contains("no AXButton \"Stamp\" #0"), "{:?}", r.results[0]);
    assert_eq!(e.metrics().unwrap().actions, 0);
}

#[test]
fn identical_controls_are_told_apart_by_order() {
    let mut tree = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(vec![
        Node::new("", "AXButton").with_title("Add"),
        Node::new("", "AXButton").with_title("Add"),
        Node::new("", "AXTextArea").with_title("Log").with_value(""),
    ])]);
    tree.assign_ids();
    let p = || FakePlatform::with_tree("List", tree.clone()).on_click("0.1", "0.2", "second;");
    let mut rec = Recorder::new(Engine::new(p(), Policy::deny(vec![])));
    rec.tree("List").unwrap();
    rec.act("List", &Action::Click(ElementId("0.1".into()))).unwrap(); // the SECOND Add
    let trace = rec.into_trace(Header::new("fake", None, 0));
    let w = from_trace("second-add", &trace, &BTreeMap::new()).unwrap();
    assert_eq!(w.steps, vec![Step::Click { app: "List".into(), target: Selector { role: "AXButton".into(), title: "Add".into(), nth: 1, count: Some(2) } }]);
    let mut e = Engine::new(p(), Policy::deny(vec![]));
    assert!(run(&w, &BTreeMap::new(), &mut e).unwrap().completed);
    assert_eq!(e.platform.tree("List").unwrap().find("AXTextArea", Some("Log")).unwrap().value.as_deref(), Some("second;"));
}

#[test]
fn a_step_is_refused_when_the_number_of_look_alikes_changed_since_it_was_recorded() {
    let tree_with = |n: usize| {
        let mut kids: Vec<Node> = (0..n).map(|_| Node::new("", "AXButton").with_title("Add")).collect();
        kids.push(Node::new("", "AXTextArea").with_title("Log").with_value(""));
        let mut t = Node::new("", "AXApplication").with_children(vec![Node::new("", "AXWindow").with_children(kids)]);
        t.assign_ids();
        t
    };
    let mut rec = Recorder::new(Engine::new(FakePlatform::with_tree("List", tree_with(2)).on_click("0.1", "0.2", "x;"), Policy::deny(vec![])));
    rec.tree("List").unwrap();
    rec.act("List", &Action::Click(ElementId("0.1".into()))).unwrap();
    let w = from_trace("second-add", &rec.into_trace(Header::new("fake", None, 0)), &BTreeMap::new()).unwrap();
    // an extra look-alike appeared in front: "the second Add" now names a different button
    let mut e = Engine::new(FakePlatform::with_tree("List", tree_with(3)), Policy::deny(vec![]));
    let r = run(&w, &BTreeMap::new(), &mut e).unwrap();
    assert!(!r.completed);
    assert!(r.results[0].detail.contains("3 look-alikes now, 2 when recorded"), "{:?}", r.results[0]);
    assert_eq!(e.metrics().unwrap().actions, 0, "nothing was clicked");
    // and a workflow saved before `count` existed still runs as it did
    let old: Selector = serde_json::from_str(r#"{"role":"AXButton","title":"Add","nth":1}"#).unwrap();
    assert_eq!(old.count, None);
}

#[test]
fn conversion_refuses_what_it_cannot_do_honestly() {
    let t = Trace { header: Header::new("fake", None, 0), steps: vec![] };
    assert!(from_trace("x", &t, &BTreeMap::new()).unwrap_err().contains("no successful actions"));
    let good = record("notes-append");
    assert!(from_trace("Bad Name", &good, &BTreeMap::new()).unwrap_err().contains("invalid workflow name"));
    assert!(from_trace("x", &good, &map(&[("no such text", "p")])).unwrap_err().contains("never matched"));
    assert!(from_trace("x", &good, &map(&[("Buy", "Bad Param")])).unwrap_err().contains("invalid parameter"));
    // an action on an app the trace never read cannot be turned into a selector
    let mut blind = good.clone();
    blind.steps.remove(0);
    assert!(from_trace("x", &blind, &BTreeMap::new()).unwrap_err().contains("before the trace ever read it"));
    // failed attempts are not part of the intent
    let blocked = run_task(&task("guard-blocked@normal"), &mut RoleAgent).trace.unwrap();
    assert!(from_trace("x", &blocked, &BTreeMap::new()).is_err());
}

#[test]
fn workflow_json_round_trips() {
    let w = from_trace("signup", &record("form-both"), &map(&[("Ada", "name")])).unwrap();
    let back: Workflow = serde_json::from_str(&serde_json::to_string(&w).unwrap()).unwrap();
    assert_eq!(back, w);
}

// ---- the real plugin binary, hosted by the real PluginHost ----

fn plugin_dir(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("dh-wf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let d = root.join("workflows");
    std::fs::create_dir_all(&d).unwrap();
    let manifest = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/workflows/plugin.json")).unwrap();
    std::fs::write(d.join("plugin.json"), manifest).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_deskhand-plugin-workflows"), d.join("deskhand-plugin-workflows")).unwrap();
    root
}

#[test]
fn the_plugin_saves_lists_runs_and_deletes_workflows_through_the_host() {
    let root = plugin_dir("host");
    let shifted = task("form-submit@shifted");
    let hub = Arc::new(Mutex::new(Hub::new(engine_for(&shifted), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()))));
    let host = PluginHost::new(Arc::clone(&hub));
    let mut g = Grants::new();
    g.insert("workflows".into(), vec![Permission::ReadTree, Permission::Act]);
    let w = host.start_all(&root, &g);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(host.status()[0].granted, ["read_tree", "act"]);
    let sid = hub.lock().unwrap().open_session("client", Policy::deny(vec![])).unwrap();
    let call = |tool: &str, args: serde_json::Value| host.call(&sid, "plugin.call", json!({"plugin": "workflows", "tool": tool, "args": args}));

    let trace = record("form-submit").to_jsonl();
    let saved = call("from_trace", json!({"name": "signup", "trace": trace, "params": {"Ada": "name", "a@b.c": "email"}})).unwrap();
    assert_eq!(saved, json!({"saved": "signup", "steps": 3, "params": ["email", "name"]}));
    assert_eq!(call("list", json!({})).unwrap(), json!(["signup"]));
    assert_eq!(call("get", json!({"name": "signup"})).unwrap()["steps"].as_array().unwrap().len(), 3);

    let r = call("run", json!({"name": "signup", "params": {"name": "Hopper", "email": "h@x.y"}})).unwrap();
    assert_eq!(r["completed"], true, "{r}");
    let tree = hub.lock().unwrap().tree(&sid, "Pages").unwrap();
    assert_eq!(tree.find("AXTextField", Some("Name")).unwrap().value.as_deref(), Some("Hopper"));
    assert_eq!(tree.find("AXTextArea", Some("Status")).unwrap().value.as_deref(), Some("OK"));

    // refusals, all with a reason
    assert!(call("run", json!({"name": "signup", "params": {"name": "x"}})).unwrap_err().1.contains("missing parameter"));
    assert_eq!(call("run", json!({"name": "ghost"})).unwrap_err().0, ErrorCode::NotFound);
    assert!(call("from_trace", json!({"name": "../evil", "trace": "x"})).is_err());
    assert!(call("get", json!({"name": "../../etc/passwd"})).is_err(), "names cannot reach outside the workflow directory");
    assert!(call("from_trace", json!({"name": "junk", "trace": "not a trace"})).unwrap_err().1.contains("bad trace"));
    assert_eq!(call("delete", json!({"name": "signup"})).unwrap(), json!({"deleted": true}));
    assert_eq!(call("list", json!({})).unwrap(), json!([]));
    host.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn without_the_act_grant_a_workflow_can_be_saved_but_not_run() {
    let root = plugin_dir("noact");
    let t = task("notes-append@normal");
    let hub = Arc::new(Mutex::new(Hub::new(engine_for(&t), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()))));
    let host = PluginHost::new(Arc::clone(&hub));
    let mut g = Grants::new();
    g.insert("workflows".into(), vec![Permission::ReadTree]);
    let w = host.start_all(&root, &g);
    assert!(w.is_empty(), "{w:?}");
    let sid = hub.lock().unwrap().open_session("client", Policy::deny(vec![])).unwrap();
    let call = |tool: &str, args: serde_json::Value| host.call(&sid, "plugin.call", json!({"plugin": "workflows", "tool": tool, "args": args}));
    call("from_trace", json!({"name": "note", "trace": record("notes-append").to_jsonl()})).unwrap();
    let e = call("run", json!({"name": "note"})).unwrap_err();
    assert_eq!(e.0, ErrorCode::PermissionDenied, "{e:?}");
    let tree = hub.lock().unwrap().tree(&sid, "Pages").unwrap();
    assert_eq!(tree.find("AXTextArea", Some("Body")).unwrap().value.as_deref(), Some(""));
    host.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_browser_step_is_refused_rather_than_left_out() {
    let mut rec = Recorder::new(Engine::new(FakePlatform::new("List"), Policy::deny(vec![])));
    rec.tree("List").unwrap();
    let mut trace = rec.into_trace(Header::new("fake", None, 0));
    let mut step = trace.steps[0].clone();
    step.i = 1;
    step.op = deskhand_trace::Op::Browser { app: "Chrome".into(), request: deskhand_core::BrowserOp::OpenTab { url: "https://a.test/".into() } };
    trace.steps.push(step);
    let e = from_trace("tabs", &trace, &BTreeMap::new()).unwrap_err();
    assert!(e.contains("step 1") && e.contains("browser request"), "{e}");
}
