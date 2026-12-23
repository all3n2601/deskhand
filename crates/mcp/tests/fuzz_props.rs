//! Deterministic property and seed-corpus tests for MCP JSON-RPC, stdio framing,
//! and tool-argument parsing (roadmap R4.7).
use deskhand_core::{
    Api, AppInfo, Base, CapResult, Capability, Check, Engine, ErrorCode, Event, EventKind,
    FakePlatform, Metrics, Node, Outcome, Plan, Policy, RefTable, SettleConfig, SettleReport,
    TreeRead,
};
use deskhand_mcp::{call_tool, check_steps, handle, serve_stdio, Backend, Local, ToolResult, MAX_LINE};
use serde_json::{json, Value};
use std::io::{self, BufRead, Cursor, Read};
use std::path::PathBuf;
use std::time::Duration;

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn usize(&mut self, upper: usize) -> usize {
        if upper == 0 { 0 } else { (self.next_u64() as usize) % upper }
    }
    fn bytes(&mut self, max_len: usize, alphabet: &[u8]) -> Vec<u8> {
        let len = self.usize(max_len + 1);
        (0..len).map(|_| alphabet[self.usize(alphabet.len())]).collect()
    }
}

struct FastBackend(Local<FakePlatform>);
impl FastBackend {
    fn new() -> Self {
        Self(Local(Engine::new(
            FakePlatform::new("TextEdit"),
            Policy::allow_only(vec!["TextEdit".into()]),
        )))
    }
}
fn clamp_waits(name: &str, v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, val) in map {
                let next = match k.as_str() {
                    "timeout_seconds" if val.is_number() => Value::from(0.0),
                    "wait_timeout_ms" | "wait_for_window_ms" | "settle_ms" | "quiet_ms"
                        if val.is_number() =>
                    {
                        Value::from(0)
                    }
                    "steps" => clamp_waits("", val),
                    _ => val.clone(),
                };
                out.insert(k.clone(), next);
            }
            if name == "wait_for" && !out.contains_key("timeout_seconds") {
                out.insert("timeout_seconds".into(), Value::from(0.0));
            }
            if out.contains_key("wait_for_selector") && !out.contains_key("wait_timeout_ms") {
                out.insert("wait_timeout_ms".into(), Value::from(0));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(|x| clamp_waits("", x)).collect()),
        other => other.clone(),
    }
}
impl Api for FastBackend {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { self.0.tree(app) }
    fn tree_view(&mut self, app: &str, menus: bool) -> Result<Node, ErrorCode> { self.0.tree_view(app, menus) }
    fn tree_read(&mut self, app: &str, menus: bool, since: Option<Base>) -> Result<TreeRead, ErrorCode> { self.0.tree_read(app, menus, since) }
    fn act(&mut self, app: &str, a: &deskhand_core::Action) -> Result<Outcome, ErrorCode> { self.0.act(app, a) }
    fn plan(&mut self, app: &str, a: &deskhand_core::Action) -> Result<Plan, ErrorCode> { self.0.plan(app, a) }
    fn act_settled(&mut self, app: &str, a: &deskhand_core::Action, _cfg: &SettleConfig) -> Result<(Outcome, SettleReport), ErrorCode> {
        self.0.act(app, a).map(|o| (o, SettleReport::off()))
    }
    fn settle(&mut self, _app: &str, _cfg: &SettleConfig) -> Result<SettleReport, ErrorCode> { Ok(SettleReport::off()) }
    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { self.0.diagnostics() }
    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { self.0.metrics() }
    fn apps(&mut self) -> Result<Vec<String>, ErrorCode> { self.0.apps() }
    fn app_infos(&mut self) -> Result<Vec<AppInfo>, ErrorCode> { self.0.app_infos() }
    fn capability(&mut self, r: &Capability) -> Result<CapResult, ErrorCode> { self.0.capability(r) }
    fn resume(&mut self) -> Result<(), ErrorCode> { self.0.resume() }
    fn error_detail(&mut self) -> Option<String> { self.0.error_detail() }
    fn set_approval_id(&mut self, id: Option<String>) { self.0.set_approval_id(id) }
    fn approval_notice(&mut self) -> Option<deskhand_core::ApprovalNotice> { self.0.approval_notice() }
}
impl Backend for FastBackend {
    fn watch(&mut self, _app: &str, _kinds: Option<Vec<EventKind>>, _max: usize, _window: Duration) -> Result<Vec<Event>, ErrorCode> {
        Ok(vec![])
    }
    fn refs(&mut self) -> &mut RefTable { self.0.refs() }
    fn tool_call(&mut self, name: &str, arguments: &Value) -> Option<ToolResult> {
        let fast = clamp_waits(name, arguments);
        call_tool(self, name, &fast)
    }
}

fn corpus_files(target: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz/corpus")
        .join(target);
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("missing corpus dir {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .collect();
    entries.sort();
    assert!(!entries.is_empty(), "corpus dir {} must not be empty", dir.display());
    entries.into_iter().map(|p| { let d = std::fs::read(&p).unwrap(); (p, d) }).collect()
}

struct Endless(u8, usize);
impl Read for Endless {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(self.0);
        self.1 += buf.len();
        Ok(buf.len())
    }
}

#[test]
fn mcp_corpus_seeds_never_panic() {
    for (_path, data) in corpus_files("mcp_jsonrpc") {
        let mut b = FastBackend::new();
        let mut out = Vec::new();
        let _ = serve_stdio(&mut b, Cursor::new(&data), &mut out);
        if let Ok(text) = std::str::from_utf8(&data) {
            let mut b2 = FastBackend::new();
            let _ = handle(&mut b2, text);
            if let Ok(Value::Array(steps)) = serde_json::from_str::<Value>(text) {
                let _ = check_steps(Some("TextEdit"), &steps);
            }
        }
    }
}

#[test]
fn mcp_stdio_rejects_oversize_lines_with_typed_error_and_handles_bad_utf8() {
    // Endless input with no newline must stop near MAX_LINE and emit -32600 + InvalidData.
    let mut b = FastBackend::new();
    let mut out = Vec::new();
    let mut input = io::BufReader::new(Endless(b'a', 0));
    let err = serve_stdio(&mut b, &mut input, &mut out).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(input.get_ref().1 <= MAX_LINE + 16_384, "read {} bytes", input.get_ref().1);
    let reply: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(reply["error"]["code"], -32600, "{reply}");

    // Direct handle() also rejects oversize input with -32600.
    let big = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":"{}"}}"#, "x".repeat(MAX_LINE));
    let reply: Value = serde_json::from_str(&handle(&mut b, &big).unwrap()).unwrap();
    assert_eq!(reply["error"]["code"], -32600, "{reply}");

    // Invalid UTF-8 line produces -32700 parse error and keeps serving subsequent lines.
    let mut mixed = Vec::new();
    mixed.extend_from_slice(b"\xff\xfe\n");
    mixed.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n");
    let mut out = Vec::new();
    serve_stdio(&mut b, Cursor::new(mixed), &mut out).unwrap();
    let lines: Vec<String> = out.lines().map(|l| l.unwrap()).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    let r0: Value = serde_json::from_str(&lines[0]).unwrap();
    let r1: Value = serde_json::from_str(&lines[1]).unwrap();
    assert_eq!(r0["error"]["code"], -32700);
    assert_eq!(r1["id"], 7);
}

#[test]
fn mcp_deterministic_fuzz_never_panics_and_emits_valid_single_line_json() {
    let mut rng = Rng(0x2026_0407_abcd_0002);
    let tool_names = [
        "list_apps", "read_tree", "press", "append_text", "set_value", "element_at", "screenshot",
        "ocr", "clipboard_read", "clipboard_write", "open_resource", "find", "read_text",
        "run_steps", "launch_app", "activate_app", "type_text", "type_secret", "press_key",
        "perform", "menu_list", "menu_action", "undo", "click_at", "hover", "drag", "scroll",
        "watch_events", "wait_for", "doctor", "metrics", "browser_tabs", "browser_open_tab",
        "browser_select_tab", "browser_navigate", "browser_fill", "browser_read",
        "browser_upload_file", "browser_request_credentials", "list_windows", "manage_window",
        "zoom", "quit_app", "list_displays", "file_picker_choose", "media_control", "unknown_tool",
    ];
    let raw_alpha = b"{}[]:,\"\\0123456789abcdef\n\r\t\x00\x1b\xff\x80 ";

    for iter in 0..700 {
        let line = match iter % 4 {
            0 => {
                // Randomised tools/call with wild argument types.
                let name = tool_names[rng.usize(tool_names.len())];
                let args = match rng.usize(6) {
                    0 => json!({}),
                    1 => json!({"app": "TextEdit", "id": "e1", "text": "hello\u{202e}\n"}),
                    2 => json!({"app": 42, "steps": [{"tool": "press_key", "key": "bad"}], "max_lines": -1}),
                    3 => json!({"app": "TextEdit", "condition": "element_appears", "role": "Button", "timeout_seconds": 999999.0}),
                    4 => json!({"app": "TextEdit", "seconds": 9999, "max_events": 9999, "kinds": ["bad", "value_changed"]}),
                    _ => json!(["not", "an", "object"]),
                };
                json!({"jsonrpc":"2.0","id":iter,"method":"tools/call","params":{"name":name,"arguments":args}}).to_string()
            }
            1 => {
                let b = rng.bytes(200, raw_alpha);
                String::from_utf8_lossy(&b).into_owned()
            }
            2 => {
                // Check protocol version negotiation edge cases.
                let ver = match rng.usize(4) {
                    0 => "2026-07-28",
                    1 => "2025-03-26",
                    2 => "9999-99-99",
                    _ => "",
                };
                json!({"jsonrpc":"2.0","id":iter,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":ver}}}).to_string()
            }
            _ => {
                // Check `check_steps` directly.
                let step = json!({
                    "tool": tool_names[rng.usize(tool_names.len())],
                    "app": "TextEdit",
                    "id": "0.1",
                    "verb": if rng.usize(2) == 0 { "select:0:1" } else { "bad" },
                    "key": if rng.usize(2) == 0 { "Return" } else { "hyper+z" },
                });
                let steps = vec![step; rng.usize(24)];
                let _ = check_steps(Some("TextEdit"), &steps);
                serde_json::to_string(&steps).unwrap()
            }
        };
        let mut b = FastBackend::new();
        if let Some(reply) = handle(&mut b, &line) {
            assert!(!reply.contains('\n'), "iter {iter}: multi-line reply");
            let v: Value = serde_json::from_str(&reply)
                .unwrap_or_else(|e| panic!("iter {iter}: invalid JSON reply {reply:?}: {e}"));
            assert_eq!(v["jsonrpc"], "2.0", "iter {iter}: {v}");
        }
    }
}
