//! deskhand-plugin-sdk: write a deskhand plugin in Rust.
//!
//! A plugin is a program the daemon starts. It speaks JSON-RPC 2.0 over stdin/stdout, one message
//! per line. The daemon calls the plugin (`hello`, `tool.call`); while handling a tool call the
//! plugin may call back into the kernel (`kernel.tree`, `kernel.act`), subject to the permissions
//! the user granted it. Plugins in any language work; this crate is the Rust convenience.
//! Never print to stdout yourself: it is the protocol channel (use stderr for logs).
use deskhand_core::{Action, ElementId, Node, Outcome};
use serde_json::{json, Value};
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

/// The plugin's handle on the kernel while it is handling a tool call.
pub struct Kernel<'a> {
    input: &'a mut dyn BufRead,
    output: &'a mut dyn Write,
    next: u64,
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
            if v["id"] != json!(id) { continue; } // the host serializes calls, so anything else is noise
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
        };
        let v = self.call("kernel.act", json!({"app": app, "action": wire}))?;
        serde_json::from_value(v).map_err(|e| PluginError::new("unavailable", e.to_string()))
    }
}

/// Serve one plugin session on `input`/`output` until the daemon closes the pipe.
/// `handler(kernel, tool, args)` runs each tool call.
pub fn serve<F>(name: &str, version: &str, mut input: impl BufRead, mut output: impl Write, mut handler: F) -> std::io::Result<()>
where
    F: FnMut(&mut Kernel, &str, Value) -> Result<Value, PluginError>,
{
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let Ok(req) = serde_json::from_str::<Value>(&line) else { continue };
        let Some(method) = req["method"].as_str() else { continue };
        let id = req["id"].clone();
        let reply = match method {
            "hello" => Ok(json!({"name": name, "version": version, "protocol_version": PROTOCOL_VERSION})),
            "tool.call" => {
                let tool = req["params"]["tool"].as_str().unwrap_or("").to_string();
                let args = req["params"]["args"].clone();
                let mut k = Kernel { input: &mut input, output: &mut output, next: 1 };
                handler(&mut k, &tool, args)
            }
            other => Err(PluginError::new("unsupported", format!("unknown method {other}"))),
        };
        if id.is_null() { continue; } // a notification
        let msg = match reply {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": e.message, "data": {"code": e.code}}}),
        };
        writeln!(output, "{msg}")?;
        output.flush()?;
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
}
