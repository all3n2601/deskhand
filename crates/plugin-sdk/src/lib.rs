//! deskhand-plugin-sdk: write a deskhand plugin in Rust.
//!
//! A plugin is a program the daemon starts. It speaks JSON-RPC 2.0 over stdin/stdout, one message
//! per line. The daemon calls the plugin (`hello`, `tool.call`); while handling a tool call the
//! plugin may call back into the kernel (`kernel.tree`, `kernel.act`), subject to the permissions
//! the user granted it. Plugins in any language work; this crate is the Rust convenience.
//! Never print to stdout yourself: it is the protocol channel (use stderr for logs).
use deskhand_core::{Action, ElementId, Event, EventKind, Node, Outcome};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, Write};

pub const PROTOCOL_VERSION: &str = "1.0.0";

/// A failure to report to the caller. `code` is a short snake_case string (e.g. `not_found`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginError {
    pub code: String,
    pub message: String,
}

impl PluginError {
    pub fn new(code: &str, message: impl Into<String>) -> Self { Self { code: code.into(), message: message.into() } }
    pub fn invalid(message: impl Into<String>) -> Self { Self::new("invalid_input", message) }
}

/// An event the kernel pushed to the plugin (see `Kernel::subscribe`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivered {
    pub subscription: String,
    /// When the daemon saw it, in milliseconds since the unix epoch.
    pub ts_ms: u64,
    pub event: Event,
}

/// The plugin's handle on the kernel. Valid while a tool call, `on_start` or `on_event` is running.
pub struct Kernel<'a> {
    input: &'a mut dyn BufRead,
    output: &'a mut dyn Write,
    next: u64,
    /// Messages that arrived while we were waiting for a kernel answer (a tool call, an event).
    /// They are handled afterwards, in order, never dropped.
    stash: &'a mut VecDeque<String>,
}

impl Kernel<'_> {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, PluginError> {
        let id = format!("k{}", self.next);
        self.next += 1;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.output, "{req}").and_then(|()| self.output.flush()).map_err(|e| PluginError::new("unavailable", e.to_string()))?;
        loop {
            let mut line = String::new();
            if self.input.read_line(&mut line).map_err(|e| PluginError::new("unavailable", e.to_string()))? == 0 {
                return Err(PluginError::new("unavailable", "the daemon closed the connection"));
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if v["id"] != json!(id) || v.get("method").is_some() {
                self.stash.push_back(line); // not our answer: keep it for the main loop
                continue;
            }
            if let Some(e) = v.get("error") {
                let code = e["data"]["code"].as_str().unwrap_or("unsupported");
                return Err(PluginError::new(code, e["message"].as_str().unwrap_or("")));
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// Read an app's element tree. Needs the `read_tree` permission.
    pub fn tree(&mut self, app: &str) -> Result<Node, PluginError> {
        let v = self.call("kernel.tree", json!({"app": app}))?;
        serde_json::from_value(v).map_err(|e| PluginError::new("unavailable", e.to_string()))
    }

    /// Act on an element. Needs the `act` permission. The kernel takes the lease for you.
    pub fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, PluginError> {
        let wire = match action {
            Action::Click(ElementId(id)) => json!({"type": "click", "id": id}),
            Action::AppendText(ElementId(id), text) => json!({"type": "append_text", "id": id, "text": text}),
            Action::SetValue(ElementId(id), text) => json!({"type": "set_value", "id": id, "text": text}),
            Action::Perform(ElementId(id), v) => json!({"type": "perform", "id": id, "verb": v.label()}),
            Action::TypeText(text) => json!({"type": "type_text", "text": text}),
            Action::TypeSecret { name } => json!({"type": "type_secret", "name": name}), // r4.5 secrets
            Action::Key(key) => json!({"type": "key", "key": key}),
            Action::Launch { activate } => json!({"type": "launch", "activate": activate}),
            Action::Activate => json!({"type": "activate"}),
            Action::Quit => json!({"type": "quit"}), // zoom and quit_app
            Action::Menu { path } => json!({"type": "menu", "path": path}),
            Action::Undo => json!({"type": "undo"}),
            Action::Pointer(p) => {
                let mut v = serde_json::to_value(p.args()).unwrap_or(Value::Null);
                v["type"] = json!("pointer");
                v
            }
            // ---- wave3/windows ----
            Action::Window { id, op, .. } => {
                let mut v = serde_json::to_value(op.args()).unwrap_or(Value::Null);
                v["type"] = json!("window");
                v["id"] = json!(id);
                v
            }
            // ---- end wave3/windows ----
        };
        let v = self.call("kernel.act", json!({"app": app, "action": wire}))?;
        serde_json::from_value(v).map_err(|e| PluginError::new("unavailable", e.to_string()))
    }

    /// Start receiving `app`'s change events (all kinds, or only `kinds`) through `Hooks::on_event`.
    /// Needs the `subscribe_events` permission. Returns the subscription id.
    pub fn subscribe(&mut self, app: &str, kinds: Option<&[EventKind]>) -> Result<String, PluginError> {
        let v = self.call("kernel.subscribe", json!({"app": app, "kinds": kinds}))?;
        v["subscription"].as_str().map(String::from).ok_or_else(|| PluginError::new("unavailable", "no subscription id"))
    }

    pub fn unsubscribe(&mut self, subscription: &str) -> Result<(), PluginError> {
        self.call("kernel.unsubscribe", json!({"subscription": subscription})).map(|_| ())
    }
}

/// A callback that gets the kernel handle.
type StartFn<'h> = Box<dyn FnMut(&mut Kernel) + 'h>;
type EventFn<'h> = Box<dyn FnMut(&mut Kernel, Delivered) + 'h>;

/// Optional callbacks besides tool calls.
#[derive(Default)]
pub struct Hooks<'h> {
    /// Runs once, right after the handshake. Subscribe here.
    pub on_start: Option<StartFn<'h>>,
    /// Runs for every event delivered to one of the plugin's subscriptions.
    pub on_event: Option<EventFn<'h>>,
}

/// Serve one plugin session on `input`/`output` until the daemon closes the pipe.
/// `handler(kernel, tool, args)` runs each tool call.
pub fn serve<F>(name: &str, version: &str, input: impl BufRead, output: impl Write, handler: F) -> std::io::Result<()>
where
    F: FnMut(&mut Kernel, &str, Value) -> Result<Value, PluginError>,
{
    serve_with(name, version, input, output, handler, Hooks::default())
}

pub fn serve_with<F>(name: &str, version: &str, mut input: impl BufRead, mut output: impl Write, mut handler: F, mut hooks: Hooks) -> std::io::Result<()>
where
    F: FnMut(&mut Kernel, &str, Value) -> Result<Value, PluginError>,
{
    let mut stash: VecDeque<String> = VecDeque::new();
    let mut started = false;
    loop {
        let line = match stash.pop_front() {
            Some(l) => l,
            None => {
                let mut l = String::new();
                if input.read_line(&mut l)? == 0 {
                    return Ok(());
                }
                l
            }
        };
        let Ok(req) = serde_json::from_str::<Value>(&line) else { continue };
        let Some(method) = req["method"].as_str() else { continue };
        let id = req["id"].clone();
        let reply = match method {
            "hello" => Ok(json!({"name": name, "version": version, "protocol_version": PROTOCOL_VERSION})),
            "tool.call" => {
                let tool = req["params"]["tool"].as_str().unwrap_or("").to_string();
                let args = req["params"]["args"].clone();
                let mut k = Kernel { input: &mut input, output: &mut output, next: 1, stash: &mut stash };
                handler(&mut k, &tool, args)
            }
            "event" => {
                let p = &req["params"];
                if let (Some(f), Ok(event)) = (hooks.on_event.as_mut(), serde_json::from_value::<Event>(p["event"].clone())) {
                    let d = Delivered { subscription: p["subscription"].as_str().unwrap_or("").to_string(), ts_ms: p["ts_ms"].as_u64().unwrap_or(0), event };
                    let mut k = Kernel { input: &mut input, output: &mut output, next: 1000, stash: &mut stash };
                    f(&mut k, d);
                }
                continue;
            }
            other => Err(PluginError::new("unsupported", format!("unknown method {other}"))),
        };
        if !id.is_null() {
            let msg = match reply {
                Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
                Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": e.message, "data": {"code": e.code}}}),
            };
            writeln!(output, "{msg}")?;
            output.flush()?;
        }
        if method == "hello" && !started {
            started = true;
            if let Some(f) = hooks.on_start.as_mut() {
                let mut k = Kernel { input: &mut input, output: &mut output, next: 2000, stash: &mut stash };
                f(&mut k);
            }
        }
    }
}

/// `serve` on the process's stdin and stdout.
pub fn run<F>(name: &str, version: &str, handler: F) -> std::io::Result<()>
where
    F: FnMut(&mut Kernel, &str, Value) -> Result<Value, PluginError>,
{
    let stdin = std::io::stdin();
    serve(name, version, stdin.lock(), std::io::stdout().lock(), handler)
}

/// `serve_with` on the process's stdin and stdout.
pub fn run_with<F>(name: &str, version: &str, handler: F, hooks: Hooks) -> std::io::Result<()>
where
    F: FnMut(&mut Kernel, &str, Value) -> Result<Value, PluginError>,
{
    let stdin = std::io::stdin();
    serve_with(name, version, stdin.lock(), std::io::stdout().lock(), handler, hooks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn run_script(input: &str, handler: impl FnMut(&mut Kernel, &str, Value) -> Result<Value, PluginError>) -> Vec<Value> {
        let mut out = vec![];
        serve("t", "1.2.3", Cursor::new(input.as_bytes().to_vec()), &mut out, handler).unwrap();
        String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn hello_and_tool_calls() {
        let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"hello\",\"params\":{}}\n\
                     {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tool.call\",\"params\":{\"tool\":\"echo\",\"args\":{\"x\":1}}}\n\
                     {\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tool.call\",\"params\":{\"tool\":\"boom\",\"args\":null}}\n\
                     {\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"nope\"}\n";
        let r = run_script(input, |_, tool, args| match tool {
            "echo" => Ok(args),
            _ => Err(PluginError::new("not_found", "no such thing")),
        });
        assert_eq!(r[0]["result"]["name"], "t");
        assert_eq!(r[0]["result"]["protocol_version"], PROTOCOL_VERSION);
        assert_eq!(r[1]["result"], json!({"x": 1}));
        assert_eq!(r[2]["error"]["data"]["code"], "not_found");
        assert_eq!(r[3]["error"]["data"]["code"], "unsupported");
    }

    #[test]
    fn a_tool_can_call_the_kernel_and_gets_the_answer_or_the_refusal() {
        // the "daemon" answers the plugin's kernel.tree request (id k1) in the middle of the tool call
        let tree = json!({"id": "", "role": "AXApplication", "children": [{"id": "0", "role": "AXButton", "title": "OK"}]});
        let input = format!(
            "{}\n{}\n{}\n",
            json!({"jsonrpc": "2.0", "id": 1, "method": "tool.call", "params": {"tool": "t", "args": {}}}),
            json!({"jsonrpc": "2.0", "id": "k1", "result": tree}),
            json!({"jsonrpc": "2.0", "id": "k2", "error": {"code": -32000, "message": "denied", "data": {"code": "permission_denied"}}}),
        );
        let r = run_script(&input, |k, _, _| {
            let t = k.tree("X")?;
            assert_eq!(t.children[0].title, "OK");
            let e = k.act("X", &Action::Click(ElementId("0".into()))).unwrap_err();
            Ok(json!({"denied": e.code}))
        });
        assert_eq!(r[0]["method"], "kernel.tree");
        assert_eq!(r[1]["method"], "kernel.act");
        assert_eq!(r[1]["params"]["action"], json!({"type": "click", "id": "0"}));
        assert_eq!(r[2]["result"], json!({"denied": "permission_denied"}));
    }

    #[test]
    fn requests_and_events_that_arrive_mid_call_are_kept_not_dropped() {
        // while the plugin waits for k1, the daemon sends an event and another tool call
        let input = format!(
            "{}\n{}\n{}\n{}\n",
            json!({"jsonrpc": "2.0", "id": 1, "method": "tool.call", "params": {"tool": "ask", "args": {}}}),
            json!({"jsonrpc": "2.0", "method": "event", "params": {"subscription": "s1", "ts_ms": 5, "event": {"app": "A", "kind": "value_changed"}}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tool.call", "params": {"tool": "other", "args": {}}}),
            json!({"jsonrpc": "2.0", "id": "k1", "result": {"id": "", "role": "AXApplication", "children": []}}),
        );
        let seen = std::cell::RefCell::new(vec![]);
        let mut out = vec![];
        serve_with("t", "1", Cursor::new(input.into_bytes()), &mut out, |k, tool, _| {
            seen.borrow_mut().push(format!("tool:{tool}"));
            if tool == "ask" { k.tree("A")?; }
            Ok(json!(tool))
        }, Hooks { on_start: None, on_event: Some(Box::new(|_, d: Delivered| seen.borrow_mut().push(format!("event:{}:{}", d.subscription, d.ts_ms)))) }).unwrap();
        // order is preserved: the ask finishes, then the event that arrived during it, then the other call
        assert_eq!(*seen.borrow(), ["tool:ask", "event:s1:5", "tool:other"]);
        let replies: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(replies.iter().filter(|r| r["id"] == 2).count(), 1, "the queued tool call was answered");
    }

    #[test]
    fn on_start_runs_after_the_handshake_and_can_subscribe() {
        let input = format!(
            "{}\n{}\n",
            json!({"jsonrpc": "2.0", "id": 1, "method": "hello", "params": {}}),
            json!({"jsonrpc": "2.0", "id": "k2000", "result": {"subscription": "s1"}}),
        );
        let mut out = vec![];
        let got = std::cell::RefCell::new(String::new());
        serve_with("t", "1", Cursor::new(input.into_bytes()), &mut out, |_, _, _| Ok(Value::Null), Hooks {
            on_start: Some(Box::new(|k: &mut Kernel| { *got.borrow_mut() = k.subscribe("A", Some(&[EventKind::ValueChanged])).unwrap(); })),
            on_event: None,
        }).unwrap();
        assert_eq!(*got.borrow(), "s1");
        let lines: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines[0]["result"]["name"], "t", "hello is answered first");
        assert_eq!(lines[1]["method"], "kernel.subscribe");
        assert_eq!(lines[1]["params"]["kinds"], json!(["value_changed"]));
    }
}
