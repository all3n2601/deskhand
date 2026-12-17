//! The plugin host against real plugin processes (Python), with the fake desktop backend.
use deskhand_core::{Action, ElementId, Engine, FakePlatform, Hub, ManualClock, MemoryLog, Policy};
use deskhand_plugins::{Grants, Permission, PluginHost};
use deskhand_rpc::Extension;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn python_available() -> bool {
    std::process::Command::new("python3").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

fn examples() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins") }

type TestHub = Arc<Mutex<Hub<FakePlatform>>>;

fn hub() -> (TestHub, MemoryLog) {
    let log = MemoryLog::new();
    let h = Hub::new(Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])), Box::new(ManualClock::new(1_000)), Box::new(log.clone()));
    (Arc::new(Mutex::new(h)), log)
}

fn grant(name: &str, perms: &[Permission]) -> Grants {
    let mut g = Grants::new();
    g.insert(name.into(), perms.to_vec());
    g
}

/// A session standing in for the client that calls `plugin.call`.
fn client(h: &TestHub) -> String { h.lock().unwrap().open_session("client", Policy::deny(vec![])).unwrap() }

fn type_text(h: &TestHub, text: &str) {
    let s = client(h);
    let mut hub = h.lock().unwrap();
    hub.lease(&s, "TextEdit", None).unwrap();
    hub.act(&s, "TextEdit", &Action::AppendText(ElementId("0.1".into()), text.into())).unwrap();
}

fn call(host: &PluginHost<FakePlatform>, sid: &str, plugin: &str, tool: &str, args: Value) -> Result<Value, (deskhand_core::ErrorCode, String)> {
    host.call(sid, "plugin.call", json!({"plugin": plugin, "tool": tool, "args": args}))
}

/// Write a throwaway plugin directory containing `plugin.json` and a Python script.
fn temp_plugin(root: &Path, name: &str, manifest_extra: &str, script: &str) {
    let d = root.join(name);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("plugin.json"), format!(
        r#"{{"name":"{name}","version":"0.0.1","protocol":1,"command":["python3","main.py"],"tools":[{{"name":"t"}}]{manifest_extra}}}"#)).unwrap();
    std::fs::write(d.join("main.py"), script).unwrap();
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dh-pluginhost-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

const ECHO_ENV: &str = r#"
import json, sys, os
def send(m): sys.stdout.write(json.dumps(m)+"\n"); sys.stdout.flush()
for line in sys.stdin:
    r = json.loads(line)
    if r["method"] == "hello": send({"jsonrpc":"2.0","id":r["id"],"result":{"name":NAME}})
    else: send({"jsonrpc":"2.0","id":r["id"],"result":{"env": sorted(os.environ.keys()), "cwd": os.getcwd()}})
"#;

#[test]
fn the_example_plugin_reads_the_tree_with_a_grant_and_counts_words() {
    if !python_available() { eprintln!("SKIPPED: python3 not installed"); return; }
    let (h, log) = hub();
    type_text(&h, "one two three");
    let host = PluginHost::new(Arc::clone(&h));
    let warnings = host.start_all(&examples(), &grant("word-count", &[Permission::ReadTree]));
    assert!(warnings.is_empty(), "{warnings:?}");
    let s = client(&h);
    let r = call(&host, &s, "word-count", "count_words", json!({"app": "TextEdit"})).unwrap();
    assert_eq!(r, json!({"id": "0.1", "words": 3}));
    let st = &host.status()[0];
    assert_eq!((st.name.as_str(), st.running, st.granted.clone(), st.requested.clone()), ("word-count", true, vec!["read_tree".to_string()], vec!["read_tree".to_string()]));
    // audited under the plugin's own session, and the caller's session records the call (never its arguments)
    let recs = log.records();
    let plugin_session = recs.iter().find(|r| r.event == "session.open" && r.detail.as_deref() == Some("name=plugin:word-count")).expect("the plugin has its own session").session.clone();
    assert_ne!(plugin_session, s);
    assert!(recs.iter().any(|r| r.event == "tree" && r.session == plugin_session && r.app.as_deref() == Some("TextEdit")), "the plugin's read is audited under its own session");
    let call = recs.iter().find(|r| r.event == "plugin.call").unwrap();
    assert_eq!((call.session.as_str(), call.detail.as_deref()), (s.as_str(), Some("word-count/count_words")));
    assert!(!format!("{recs:?}").contains("one two three"), "text must not be logged");
    host.shutdown();
}

#[test]
fn without_a_grant_the_plugin_gets_nothing_even_though_it_asked() {
    if !python_available() { return; }
    let (h, log) = hub();
    let host = PluginHost::new(Arc::clone(&h));
    host.start_all(&examples(), &Grants::new());
    assert_eq!(host.status()[0].granted, Vec::<String>::new());
    let s = client(&h);
    let e = call(&host, &s, "word-count", "count_words", json!({"app": "TextEdit"})).unwrap_err();
    assert_eq!(e.0, deskhand_core::ErrorCode::PermissionDenied, "{e:?}");
    assert!(log.records().iter().any(|r| r.event == "plugin.denied" && r.result == "permission_denied"), "the refusal is audited");
    host.shutdown();
}

#[test]
fn a_plugin_cannot_use_a_permission_it_did_not_declare_even_if_the_user_granted_it() {
    if !python_available() { return; }
    let (h, _) = hub();
    let host = PluginHost::new(Arc::clone(&h));
    // the user grants act, but the manifest only requests read_tree: the intersection is read_tree
    host.start_all(&examples(), &grant("word-count", &[Permission::ReadTree, Permission::Act]));
    assert_eq!(host.status()[0].granted, ["read_tree"]);
    let s = client(&h);
    let e = call(&host, &s, "word-count", "peek_and_type", json!({"app": "TextEdit", "text": "pwned"})).unwrap_err();
    assert_eq!(e.0, deskhand_core::ErrorCode::PermissionDenied, "{e:?}");
    let t = h.lock().unwrap().tree(&s, "TextEdit").unwrap();
    assert_eq!(t.find_by_id("0.1").unwrap().value.as_deref(), Some(""), "nothing was written");
    host.shutdown();
}

#[test]
fn errors_from_the_plugin_keep_their_meaning() {
    if !python_available() { return; }
    let (h, _) = hub();
    let host = PluginHost::new(Arc::clone(&h));
    host.start_all(&examples(), &grant("word-count", &[Permission::ReadTree]));
    let s = client(&h);
    let e = call(&host, &s, "word-count", "count_words", json!({"app": "TextEdit", "role": "AXSlider"})).unwrap_err();
    assert_eq!(e.0, deskhand_core::ErrorCode::NotFound);
    assert!(e.1.contains("no matching element"), "{e:?}");
    // an app the plugin did not declare is refused by policy before anyone looks for it
    let e = call(&host, &s, "word-count", "count_words", json!({"app": "Nope"})).unwrap_err();
    assert_eq!(e.0, deskhand_core::ErrorCode::PolicyBlocked);
    // unknown plugin / unknown tool never reach a process
    assert_eq!(call(&host, &s, "ghost", "t", json!({})).unwrap_err().0, deskhand_core::ErrorCode::NotFound);
    assert_eq!(call(&host, &s, "word-count", "format_disk", json!({})).unwrap_err().0, deskhand_core::ErrorCode::NotFound);
    assert_eq!(host.call(&s, "plugin.call", json!({"tool": "x"})).unwrap_err().0, deskhand_core::ErrorCode::InvalidInput);
    host.shutdown();
}

/// A plugin that reads TextEdit's tree when asked, with the given `apps` line in its manifest.
fn reader_with(apps: &str) -> Result<serde_json::Value, (deskhand_core::ErrorCode, String)> {
    let root = tmp("reader");
    temp_plugin(&root, "reader", &format!(r#","permissions":["read_tree"]{apps}"#), &ECHO_ENV.replace("NAME", "\"reader\""));
    std::fs::write(root.join("reader/main.py"), r#"
import json, sys
def send(m): sys.stdout.write(json.dumps(m)+"\n"); sys.stdout.flush()
for line in sys.stdin:
    r = json.loads(line)
    if r["method"] == "hello": send({"jsonrpc":"2.0","id":r["id"],"result":{"name":"reader"}}); continue
    send({"jsonrpc":"2.0","id":"k1","method":"kernel.tree","params":{"app":"TextEdit"}})
    k = json.loads(sys.stdin.readline())
    if "error" in k: send({"jsonrpc":"2.0","id":r["id"],"error":{"code":-32000,"message":k["error"]["message"],"data":k["error"]["data"]}})
    else: send({"jsonrpc":"2.0","id":r["id"],"result":"read it"})
"#).unwrap();
    let (h, _) = hub();
    let host = PluginHost::new(Arc::clone(&h));
    assert!(host.start_all(&root, &grant("reader", &[Permission::ReadTree])).is_empty());
    let s = client(&h);
    let r = call(&host, &s, "reader", "t", json!({}));
    host.shutdown();
    let _ = std::fs::remove_dir_all(&root);
    r
}

#[test]
fn a_manifest_that_names_no_apps_gets_none_and_a_star_means_whatever_the_daemon_allows() {
    if !python_available() { return; }
    let none = reader_with("").unwrap_err();
    assert_eq!(none.0, deskhand_core::ErrorCode::PolicyBlocked, "no `apps` means no apps: {none:?}");
    assert!(reader_with(r#","apps":["*"]"#).is_ok(), "an explicit star defers to the daemon's policy");
    assert!(reader_with(r#","apps":["TextEdit"]"#).is_ok());
    assert_eq!(reader_with(r#","apps":[]"#).unwrap_err().0, deskhand_core::ErrorCode::PolicyBlocked);
}

#[test]
fn the_manifest_can_narrow_a_plugin_to_some_apps() {
    if !python_available() { return; }
    let root = tmp("apps");
    temp_plugin(&root, "narrow", r#","permissions":["read_tree"],"apps":["Notes"]"#,
        &ECHO_ENV.replace("NAME", "\"narrow\""));
    // a plugin that reads the tree on request
    std::fs::write(root.join("narrow/main.py"), r#"
import json, sys
def send(m): sys.stdout.write(json.dumps(m)+"\n"); sys.stdout.flush()
for line in sys.stdin:
    r = json.loads(line)
    if r["method"] == "hello": send({"jsonrpc":"2.0","id":r["id"],"result":{"name":"narrow"}}); continue
    send({"jsonrpc":"2.0","id":"k1","method":"kernel.tree","params":{"app":"TextEdit"}})
    k = json.loads(sys.stdin.readline())
    if "error" in k: send({"jsonrpc":"2.0","id":r["id"],"error":{"code":-32000,"message":k["error"]["message"],"data":k["error"]["data"]}})
    else: send({"jsonrpc":"2.0","id":r["id"],"result":"read it"})
"#).unwrap();
    let (h, _) = hub();
    let host = PluginHost::new(Arc::clone(&h));
    assert!(host.start_all(&root, &grant("narrow", &[Permission::ReadTree])).is_empty());
    let s = client(&h);
    let e = call(&host, &s, "narrow", "t", json!({})).unwrap_err();
    assert_eq!(e.0, deskhand_core::ErrorCode::PolicyBlocked, "TextEdit is outside the plugin's declared apps: {e:?}");
    host.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn plugins_run_with_a_minimal_environment_in_their_own_directory() {
    if !python_available() { return; }
    let root = tmp("env");
    temp_plugin(&root, "envy", "", &ECHO_ENV.replace("NAME", "\"envy\""));
    std::env::set_var("DESKHAND_TEST_SECRET", "hunter2");
    let (h, _) = hub();
    let host = PluginHost::new(Arc::clone(&h));
    assert!(host.start_all(&root, &Grants::new()).is_empty());
    let s = client(&h);
    let r = call(&host, &s, "envy", "t", json!({})).unwrap();
    let keys: Vec<String> = r["env"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    // Windows environment names are case-insensitive and Python reports them upper-cased (SYSTEMROOT)
    let same = |a: &str, b: &str| if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b };
    let has = |name: &str| keys.iter().any(|k| same(k, name));
    assert!(has("PATH") && has("DESKHAND_PLUGIN"));
    #[cfg(windows)]
    assert!(has("SystemRoot"), "Windows cannot start a process without SystemRoot: {keys:?}");
    assert!(!keys.contains(&"DESKHAND_TEST_SECRET".to_string()), "the daemon's environment must not leak: {keys:?}");
    let allowed = [
        "PATH", "DESKHAND_PLUGIN", "LC_CTYPE", "__CF_USER_TEXT_ENCODING",
        "SystemRoot", "WINDIR", "PATHEXT", "COMSPEC", "SystemDrive", "TEMP", "TMP",
    ];
    assert!(keys.iter().all(|k| allowed.iter().any(|a| same(a, k))), "{keys:?}");
    let cwd = r["cwd"].as_str().unwrap().replace('\\', "/");
    assert!(cwd.ends_with("/envy"), "{cwd}");
    host.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn broken_plugins_are_skipped_with_a_reason_and_the_rest_still_start() {
    if !python_available() { return; }
    let root = tmp("broken");
    temp_plugin(&root, "good", "", &ECHO_ENV.replace("NAME", "\"good\""));
    temp_plugin(&root, "liar", "", &ECHO_ENV.replace("NAME", "\"someone-else\"")); // answers hello with a different name
    temp_plugin(&root, "mute", "", "import sys, time\ntime.sleep(60)\n"); // never answers hello
    let d = root.join("nobinary");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("plugin.json"), r#"{"name":"nobinary","version":"1","protocol":1,"command":["./does-not-exist"]}"#).unwrap();
    std::fs::create_dir_all(root.join("badjson")).unwrap();
    std::fs::write(root.join("badjson/plugin.json"), "{").unwrap();
    let (h, _) = hub();
    let host = PluginHost::new(Arc::clone(&h));
    let t0 = std::time::Instant::now();
    let w = host.start_all(&root, &Grants::new());
    assert!(t0.elapsed().as_secs() < 30);
    assert_eq!(host.status().iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["good"]);
    let all = w.join("\n");
    assert!(all.contains("called itself") && all.contains("handshake failed") && all.contains("cannot start") && all.contains("badjson"), "{all}");
    host.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_dead_plugin_is_reported_and_frees_what_it_held() {
    if !python_available() { return; }
    let root = tmp("dead");
    // takes the lease via kernel.act then exits on the next call
    temp_plugin(&root, "mortal", r#","permissions":["act"]"#, r#"
import json, sys
def send(m): sys.stdout.write(json.dumps(m)+"\n"); sys.stdout.flush()
for line in sys.stdin:
    r = json.loads(line)
    if r["method"] == "hello": send({"jsonrpc":"2.0","id":r["id"],"result":{"name":"mortal"}}); continue
    send({"jsonrpc":"2.0","id":"k1","method":"kernel.act","params":{"app":"TextEdit","action":{"type":"click","id":"0.0"}}})
    sys.stdin.readline()
    send({"jsonrpc":"2.0","id":r["id"],"result":"done"})
    sys.exit(0)
"#);
    let (h, _) = hub();
    let host = PluginHost::new(Arc::clone(&h));
    host.start_all(&root, &grant("mortal", &[Permission::Act]));
    let s = client(&h);
    assert_eq!(call(&host, &s, "mortal", "t", json!({})).unwrap(), json!("done"));
    let t0 = std::time::Instant::now();
    while host.status()[0].running {
        assert!(t0.elapsed().as_secs() < 5, "exit never noticed");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(call(&host, &s, "mortal", "t", json!({})).unwrap_err().0, deskhand_core::ErrorCode::Unavailable);
    assert_eq!(h.lock().unwrap().lease_holder("TextEdit"), None, "the plugin's lease went with it");
    host.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}
