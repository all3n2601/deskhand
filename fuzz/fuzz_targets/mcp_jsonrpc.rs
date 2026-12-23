#![no_main]
use deskhand_core::{
    Api, AppInfo, Base, CapResult, Capability, Check, Engine, ErrorCode, Event, EventKind,
    FakePlatform, Metrics, Node, Outcome, Plan, Policy, RefTable, SettleConfig, SettleReport,
    TreeRead,
};
use deskhand_mcp::{call_tool, check_steps, handle, serve_stdio, Backend, Local, ToolResult, MAX_LINE};
use libfuzzer_sys::fuzz_target;
use serde_json::Value;
use std::time::Duration;

/// Fast in-process backend for fuzzing: parses every tool's real arguments without sleeping on
/// `watch_events`, `wait_for`, `launch_app`, `settle`, or `wait_for_selector`.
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
            // If libFuzzer mutated or omitted `timeout_seconds` on `wait_for`, force 0.0 so the
            // parser is exercised without sleeping for DEFAULT_TIMEOUT_S.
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
        let fast_args = clamp_waits(name, arguments);
        call_tool(self, name, &fast_args)
    }
}

fuzz_target!(|data: &[u8]| {
    // 1. stdio framing parser (handles invalid UTF-8 and oversize lines cleanly).
    if data.len() <= MAX_LINE + 64 {
        let mut backend = FastBackend::new();
        let mut out = Vec::new();
        let _ = serve_stdio(&mut backend, data, &mut out);
    }

    // 2. Direct JSON-RPC envelope and tool-argument parsing.
    if let Ok(text) = std::str::from_utf8(data) {
        let mut backend = FastBackend::new();
        let reply = handle(&mut backend, text);
        if text.len() > MAX_LINE {
            let r = reply.expect("oversize request must return -32600");
            assert!(r.contains("-32600"));
        }
        // 3. `check_steps` directly on valid JSON arrays.
        if let Ok(Value::Array(steps)) = serde_json::from_str::<Value>(text) {
            let _ = check_steps(Some("TextEdit"), &steps);
        }
    }
});
