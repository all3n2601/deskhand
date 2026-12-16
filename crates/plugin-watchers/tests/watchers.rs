use deskhand_core::{Engine, ErrorCode, Event, EventKind, FakePlatform, Hub, ManualClock, MemoryLog, Policy};
use deskhand_eval::{run_task, tasks, RoleAgent};
use deskhand_plugin_workflows::from_trace;
use deskhand_plugins::{Grants, Permission, PluginHost};
use deskhand_rpc::Extension;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type TestHub = Arc<Mutex<Hub<FakePlatform>>>;

struct Rig {
    root: PathBuf,
    hub: TestHub,
    sid: String,
    host: Option<PluginHost<FakePlatform>>,
}

fn rig(name: &str, perms: &[Permission]) -> Rig {
    let root = std::env::temp_dir().join(format!("dh-watch-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let d = root.join("watchers");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::copy(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/watchers/plugin.json"), d.join("plugin.json")).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_deskhand-plugin-watchers"), d.join("deskhand-plugin-watchers")).unwrap();
    let t = tasks().into_iter().find(|t| t.id == "notes-append@normal").unwrap();
    let hub: TestHub = Arc::new(Mutex::new(Hub::new(Engine::new(t.platform(), Policy::deny(vec![])), Box::new(ManualClock::new(1_000)), Box::new(MemoryLog::new()))));
    let sid = hub.lock().unwrap().open_session("client", Policy::deny(vec![])).unwrap();
    let mut r = Rig { root, hub, sid, host: None };
    r.start(perms);
    r
}

impl Rig {
    fn start(&mut self, perms: &[Permission]) {
        let host = PluginHost::new(Arc::clone(&self.hub));
        let mut g = Grants::new();
        g.insert("watchers".into(), perms.to_vec());
        let w = host.start_all(&self.root, &g);
        assert!(w.is_empty(), "{w:?}");
        self.host = Some(host);
    }

    fn call(&self, tool: &str, args: Value) -> Result<Value, (ErrorCode, String)> {
        self.host.as_ref().unwrap().call(&self.sid, "plugin.call", json!({"plugin": "watchers", "tool": tool, "args": args}))
    }

    fn emit(&self, e: Event) { self.hub.lock().unwrap().platform().bus().emit(e); }

    fn log(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.root.join("watchers/watchers/triggers.jsonl")).unwrap_or_default();
        text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }

    fn wait_for(&self, what: &str, f: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let t0 = Instant::now();
        loop {
            let l = self.log();
            if f(&l) { return l; }
            assert!(t0.elapsed() < Duration::from_secs(5), "never saw {what}; log: {l:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn body(&self) -> String {
        let mut h = self.hub.lock().unwrap();
        h.tree(&self.sid, "Pages").unwrap().find("AXTextArea", Some("Body")).unwrap().value.clone().unwrap_or_default()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(h) = self.host.take() { h.shutdown(); }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn rule(name: &str, then: Value) -> Value {
    json!({"name": name, "app": "Pages", "kinds": ["value_changed"], "contains": "milk", "cooldown_ms": 3000, "then": then})
}

fn ev(v: &str) -> Event { Event::new("Pages", EventKind::ValueChanged).with_value(v) }

const ALL: &[Permission] = &[Permission::SubscribeEvents, Permission::ReadTree, Permission::Act];

#[test]
fn a_matching_event_is_logged_and_a_non_matching_one_is_not() {
    let r = rig("log", ALL);
    assert_eq!(r.call("add", json!({"rule": rule("milk-watch", json!({"do": "log"}))})).unwrap(), json!({"added": "milk-watch"}));
    r.emit(ev("nothing to see"));
    r.emit(Event::new("Elsewhere", EventKind::ValueChanged).with_value("milk"));
    r.emit(Event::new("Pages", EventKind::TitleChanged).with_title("milk"));
    r.emit(ev("Buy MILK today"));
    let log = r.wait_for("the match", |l| l.iter().any(|x| x["outcome"] == "logged"));
    let hits: Vec<_> = log.iter().filter(|x| x["outcome"] == "logged").collect();
    assert_eq!(hits.len(), 1, "{log:?}");
    assert_eq!(hits[0]["rule"], "milk-watch");
    assert_eq!(hits[0]["event"]["value"], "Buy MILK today");
    let listed = r.call("list", json!({})).unwrap();
    assert_eq!((listed[0]["fired"].as_u64(), listed[0]["skipped"].as_u64()), (Some(1), Some(0)));
    assert_eq!(r.call("log", json!({"limit": 5})).unwrap().as_array().unwrap().len(), 1);
}

#[test]
fn rules_survive_a_restart_and_resubscribe() {
    let mut r = rig("restart", ALL);
    r.call("add", json!({"rule": rule("keep", json!({"do": "log"}))})).unwrap();
    r.host.take().unwrap().shutdown();
    r.start(ALL);
    assert_eq!(r.call("list", json!({})).unwrap()[0]["name"], "keep");
    r.emit(ev("milk again"));
    r.wait_for("a match after the restart", |l| l.iter().any(|x| x["outcome"] == "logged"));
    // and removing it removes it for good: no file, no subscription, no more triggers
    assert_eq!(r.call("remove", json!({"name": "keep"})).unwrap(), json!({"removed": true}));
    assert!(!r.root.join("watchers/watchers/rules/keep.json").exists());
    let before = r.log().len();
    r.emit(ev("milk once more"));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.log().len(), before);
}

#[test]
fn a_rule_that_runs_a_workflow_does_not_trigger_itself() {
    let r = rig("loop", ALL);
    // a workflow that types "Buy milk": its own typing produces an event that contains "milk"
    let t = tasks().into_iter().find(|t| t.id == "notes-append@normal").unwrap();
    let wf = from_trace("buy-milk", &run_task(&t, &mut RoleAgent).trace.unwrap(), &BTreeMap::new()).unwrap();
    r.call("add", json!({"rule": rule("auto", json!({"do": "workflow", "workflow": wf, "params": {}}))})).unwrap();

    // the real engine emits an event when text is appended, exactly as an app would
    r.emit(ev("please add milk"));
    r.wait_for("the workflow", |l| l.iter().any(|x| x["outcome"] == "workflow_completed"));
    std::thread::sleep(Duration::from_millis(800)); // plenty of time for a feedback loop to show itself
    let log = r.log();
    assert_eq!(log.iter().filter(|x| x["outcome"] == "workflow_completed").count(), 1, "{log:?}");
    assert_eq!(r.body(), "Buy milk", "typed exactly once");
    let listed = r.call("list", json!({})).unwrap();
    assert_eq!(listed[0]["fired"], 1);
    assert!(listed[0]["skipped"].as_u64().unwrap() >= 1, "the echo of its own typing was seen and ignored: {listed}");
}

#[test]
fn without_act_the_rule_can_log_but_its_workflow_is_refused_and_says_so() {
    let r = rig("noact", &[Permission::SubscribeEvents]);
    let t = tasks().into_iter().find(|t| t.id == "notes-append@normal").unwrap();
    let wf = from_trace("buy-milk", &run_task(&t, &mut RoleAgent).trace.unwrap(), &BTreeMap::new()).unwrap();
    r.call("add", json!({"rule": rule("ambitious", json!({"do": "workflow", "workflow": wf}))})).unwrap();
    r.emit(ev("milk"));
    let log = r.wait_for("the refusal", |l| l.iter().any(|x| x["outcome"] == "workflow_refused"));
    assert!(log.iter().any(|x| x["outcome"] == "workflow_refused" && x["detail"].as_str().unwrap().contains("permission_denied")), "{log:?}");
    assert_eq!(r.body(), "", "nothing was typed");
}

#[test]
fn without_the_subscribe_grant_nothing_is_saved_or_watched() {
    let r = rig("nosub", &[Permission::ReadTree]);
    let e = r.call("add", json!({"rule": rule("x", json!({"do": "log"}))})).unwrap_err();
    assert_eq!(e.0, ErrorCode::PermissionDenied, "{e:?}");
    assert_eq!(r.call("list", json!({})).unwrap(), json!([]));
    assert!(!r.root.join("watchers/watchers/rules/x.json").exists());
}

#[test]
fn bad_rules_are_rejected_with_a_reason() {
    let r = rig("bad", ALL);
    let bad = |v: Value| r.call("add", json!({"rule": v})).unwrap_err();
    assert!(bad(json!({"name": "x"})).1.contains("rule:"), "missing fields");
    assert!(bad(rule("Bad Name", json!({"do": "log"}))).1.contains("invalid rule name"));
    let mut no_kinds = rule("x", json!({"do": "log"}));
    no_kinds["kinds"] = json!([]);
    assert!(bad(no_kinds).1.contains("kinds must not be empty"));
    r.call("add", json!({"rule": rule("dup", json!({"do": "log"}))})).unwrap();
    assert!(bad(rule("dup", json!({"do": "log"}))).1.contains("already exists"));
    // an app the daemon's policy forbids cannot be watched, and the failed rule is not kept
    let mut gone = rule("nope", json!({"do": "log"}));
    gone["app"] = json!("NoSuchApp");
    assert_eq!(bad(gone).0, ErrorCode::NotFound);
    assert_eq!(r.call("list", json!({})).unwrap().as_array().unwrap().len(), 1);
}
