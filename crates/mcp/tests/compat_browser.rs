//! The old browser tool names under `--compat`: they work on the one tab the engine has as current, number the
//! snapshot as the old server did, and refuse what they cannot honour instead of acting on the wrong tab.
use deskhand_core::{Action, BrowserOp, CapResult, Capability, Engine, ElementId, ErrorCode, Image, Node, Outcome, Platform, Policy, TabInfo, TabOwner};
use deskhand_mcp::{handle, Compat, Local};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
struct Seen { actions: Vec<Action>, ops: Vec<BrowserOp> }

struct Browser { seen: Rc<RefCell<Seen>> }

impl Platform for Browser {
    fn tree(&self, app: &str) -> Result<Node, ErrorCode> {
        Ok(Node::new("", "AXApplication").with_title(app).with_children(vec![Node::new("0", "AXWebArea").with_title("page").with_children(vec![
            Node::new("0.0", "AXButton").with_title("Save"),
            Node::new("0.1", "AXPopUpButton").with_title("Plan").with_value("Pro"),
            Node::new("0.2", "AXTextField").with_title("Name").with_value(""),
        ])]))
    }
    fn act(&self, _: &str, a: &Action) -> Result<Outcome, ErrorCode> {
        self.seen.borrow_mut().actions.push(a.clone());
        Ok(Outcome::new("did it; effect not read back", false))
    }
    fn capability(&self, req: &Capability) -> Result<CapResult, ErrorCode> {
        let Capability::Browser { op, .. } = req else { return Err(ErrorCode::Unsupported) };
        self.seen.borrow_mut().ops.push(op.clone());
        let tab = |id, owner| TabInfo { id, title: Some("Page".into()), url: Some("https://a.test/".into()), active: false, owner, loading: false };
        Ok(match op {
            BrowserOp::Tabs => CapResult::Tabs { tabs: vec![tab(1, None), tab(7, Some(TabOwner::Created)), tab(8, Some(TabOwner::Adopted))] },
            BrowserOp::OpenTab { .. } => CapResult::Tab(tab(7, Some(TabOwner::Created))),
            BrowserOp::Navigate { .. } => CapResult::Tab(tab(7, Some(TabOwner::Created))),
            BrowserOp::SelectTab { tab: t } => CapResult::Tab(tab(*t, Some(TabOwner::Adopted))),
            BrowserOp::CloseTab { tab: t } => CapResult::Done { summary: format!("closed tab {t}"), verified: false },
            BrowserOp::Screenshot { .. } => CapResult::Image(Image { width_px: 10, height_px: 10, origin_x: 0.0, origin_y: 0.0, width_pt: 10.0, height_pt: 10.0, scale: 1.0, title: "Page".into(), png_b64: "AA==".into() }),
            _ => return Err(ErrorCode::Unsupported),
        })
    }
}

fn server() -> (Compat<Local<Browser>>, Rc<RefCell<Seen>>) {
    let seen = Rc::new(RefCell::new(Seen::default()));
    (Compat::new(Local(Engine::new(Browser { seen: seen.clone() }, Policy::deny(vec![])))), seen)
}

fn tool(b: &mut Compat<Local<Browser>>, name: &str, args: Value) -> (bool, String) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let r: Value = serde_json::from_str(&handle(b, &req.to_string()).expect("a reply")).unwrap();
    (r["result"]["isError"].as_bool().unwrap_or(false), r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
}

#[test]
fn open_snapshot_click_close_with_the_old_names() {
    let (mut b, seen) = server();
    let (err, text) = tool(&mut b, "browser_open_tab", json!({"url": "https://a.test/", "browser": "chrome"}));
    assert!(!err && text.contains("tab 7"), "{text}");
    // the snapshot numbers elements in brackets, as the old server did
    let (err, snap) = tool(&mut b, "browser_snapshot", json!({"tab_id": 7}));
    assert!(!err && snap.contains("] Button \"Save\""), "{snap}");
    assert!(!snap.lines().any(|l| l.trim_start().starts_with('e') && l.contains("Button")), "no engine-style ids are left: {snap}");
    let save: u64 = snap.lines().find(|l| l.contains("Button \"Save\"")).and_then(|l| l.trim_start().strip_prefix('[')).and_then(|l| l.split(']').next()).unwrap().parse().unwrap();
    let (err, text) = tool(&mut b, "browser_click", json!({"tab_id": 7, "index": save, "expect_label": "save"}));
    assert!(!err, "{text}");
    assert!(seen.borrow().actions.iter().any(|a| matches!(a, Action::Click(ElementId(_)))), "{:?}", seen.borrow().actions);
    let (err, text) = tool(&mut b, "browser_click", json!({"tab_id": 7, "index": save, "expect_label": "delete everything", "return_state": true}));
    assert!(err && text.contains("nothing was clicked"), "{text}");
    assert_eq!(seen.borrow().actions.len(), 1, "a label that does not match clicks nothing");
    let (err, text) = tool(&mut b, "browser_close_tab", json!({"tab_id": 7}));
    assert!(!err && text.contains("closed tab 7"), "{text}");
    let (err, text) = tool(&mut b, "browser_snapshot", json!({"tab_id": 7}));
    assert!(err && text.contains("no tab yet"), "after the tab is closed there is none: {text}");
}

#[test]
fn another_tab_is_never_acted_on_by_mistake() {
    let (mut b, seen) = server();
    tool(&mut b, "browser_open_tab", json!({"url": "https://a.test/"}));
    let (err, text) = tool(&mut b, "browser_snapshot", json!({"tab_id": 99}));
    assert!(err && text.contains("browser_select_tab") && text.contains("99"), "{text}");
    let (err, text) = tool(&mut b, "browser_click", json!({"tab_id": 99, "index": 1}));
    assert!(err, "{text}");
    assert!(seen.borrow().actions.is_empty());
    let (err, text) = tool(&mut b, "browser_select_tab", json!({"tab_id": 8}));
    assert!(!err, "{text}");
    let (err, _) = tool(&mut b, "browser_snapshot", json!({"tab_id": 8}));
    assert!(!err, "after selecting it, tab 8 is the current one");
    let (err, text) = tool(&mut b, "browser_select_tab", json!({"index": 0}));
    assert!(err && text.contains("tab_id"), "{text}");
}

#[test]
fn what_cannot_be_honoured_is_refused_not_dropped() {
    let (mut b, _) = server();
    tool(&mut b, "browser_open_tab", json!({"url": "https://a.test/"}));
    for (n, args) in [
        ("browser_click", json!({"tab_id": 7, "x": 1, "y": 2})),
        ("browser_click", json!({"tab_id": 7})),
        ("browser_select_option", json!({"tab_id": 7, "index": 2, "values": ["a", "b"]})),
        ("browser_select_option", json!({"tab_id": 7, "index": 2, "values": []})),
        ("browser_open_tab", json!({"browser": "safari", "url": "https://a.test/"})),
        ("browser_open_tab", json!({})),
    ] {
        let (err, text) = tool(&mut b, n, args.clone());
        assert!(err && text.starts_with("error: "), "{n} {args}: {text}");
    }
    for n in ["browser_type", "browser_fill", "browser_press_key", "browser_read", "browser_form_snapshot", "browser_upload_file", "browser_handle_dialog"] {
        let (err, text) = tool(&mut b, n, json!({}));
        assert!(err && text.contains("unsupported"), "{n}: {text}");
    }
}

#[test]
fn list_close_all_and_screenshot_go_to_the_engine() {
    let (mut b, seen) = server();
    let (err, text) = tool(&mut b, "browser_list_tabs", json!({}));
    assert!(!err && text.contains("tab 7") && text.contains("[yours"), "{text}");
    let (err, text) = tool(&mut b, "browser_close_all_tabs", json!({}));
    assert!(!err && text.contains("closed 2"), "{text}");
    let closed: Vec<i64> = seen.borrow().ops.iter().filter_map(|o| if let BrowserOp::CloseTab { tab } = o { Some(*tab) } else { None }).collect();
    assert_eq!(closed, vec![7, 8], "only the tabs that are yours");
    tool(&mut b, "browser_open_tab", json!({"url": "https://a.test/"}));
    let r = tool(&mut b, "browser_screenshot", json!({"tab_id": 7}));
    assert!(!r.0, "{}", r.1);
}

#[test]
fn zen_means_the_firefox_family() {
    let (mut b, _) = server();
    let (err, text) = tool(&mut b, "browser_open_tab", json!({"browser": "zen", "url": "https://a.test/"}));
    assert!(!err, "{text}");
}
