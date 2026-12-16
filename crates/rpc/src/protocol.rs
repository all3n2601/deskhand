use deskhand_core::{Action, Api, ElementId, ErrorCode};
use serde::Deserialize;
use serde_json::{json, Value};

/// Wire protocol version (semver). A client whose major differs is refused.
pub const PROTOCOL_VERSION: &str = "0.1.0";

/// Largest accepted request line, in bytes.
pub const MAX_LINE: usize = 1 << 20;

// JSON-RPC 2.0 reserved codes, plus one for deskhand errors (details in `data.code`).
pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const APP_ERROR: i64 = -32000;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireAction {
    Click { id: String },
    AppendText { id: String, text: String },
}

impl From<WireAction> for Action {
    fn from(a: WireAction) -> Self {
        match a {
            WireAction::Click { id } => Action::Click(ElementId(id)),
            WireAction::AppendText { id, text } => Action::AppendText(ElementId(id), text),
        }
    }
}

pub fn wire_action(a: &Action) -> Value {
    match a {
        Action::Click(ElementId(id)) => json!({"type": "click", "id": id}),
        Action::AppendText(ElementId(id), text) => json!({"type": "append_text", "id": id, "text": text}),
    }
}

#[derive(Deserialize)]
struct AppParams { app: String }

#[derive(Deserialize)]
struct ActParams { app: String, action: WireAction }

#[derive(Deserialize)]
struct HelloParams { protocol_version: String }

fn major(v: &str) -> Option<u64> { v.split('.').next()?.parse().ok() }

fn ok(id: Value, result: Value) -> Value { json!({"jsonrpc": "2.0", "id": id, "result": result}) }

fn err(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut e = json!({"code": code, "message": message});
    if let Some(d) = data { e["data"] = d; }
    json!({"jsonrpc": "2.0", "id": id, "error": e})
}

fn app_err(id: Value, code: ErrorCode, message: &str) -> Value {
    err(id, APP_ERROR, message, Some(json!({"code": code.as_str()})))
}

fn params<T: serde::de::DeserializeOwned>(p: Option<Value>) -> Result<T, String> {
    serde_json::from_value(p.unwrap_or(Value::Null)).map_err(|e| e.to_string())
}

/// Handle one request line. Returns the response line, or `None` for a
/// notification (a request without an `id`), which gets no reply.
pub fn handle_line<A: Api>(api: &mut A, line: &str) -> Option<String> {
    let reply = handle_value(api, line)?;
    Some(reply.to_string())
}

fn handle_value<A: Api>(api: &mut A, line: &str) -> Option<Value> {
    let v: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Some(err(Value::Null, PARSE_ERROR, &format!("parse error: {e}"), None)),
    };
    let Some(obj) = v.as_object() else {
        return Some(err(Value::Null, INVALID_REQUEST, "request must be an object", None));
    };
    let id = obj.get("id").cloned();
    let reply_id = id.clone().unwrap_or(Value::Null);
    let method = match (obj.get("jsonrpc").and_then(Value::as_str), obj.get("method").and_then(Value::as_str)) {
        (Some("2.0"), Some(m)) => m.to_string(),
        _ => return Some(err(reply_id, INVALID_REQUEST, "need jsonrpc \"2.0\" and a string method", None)),
    };
    let p = obj.get("params").cloned();

    let response = dispatch(api, reply_id, &method, p);
    if id.is_none() { None } else { Some(response) }
}

fn dispatch<A: Api>(api: &mut A, id: Value, method: &str, p: Option<Value>) -> Value {
    macro_rules! parse {
        ($t:ty) => {
            match params::<$t>(p) {
                Ok(x) => x,
                Err(m) => return err(id, INVALID_PARAMS, &format!("invalid params: {m}"), None),
            }
        };
    }
    macro_rules! reply {
        ($r:expr) => {
            match $r {
                Ok(v) => ok(id, serde_json::to_value(v).unwrap_or(Value::Null)),
                Err(c) => app_err(id, c, c.as_str()),
            }
        };
    }
    match method {
        "hello" => {
            let h = parse!(HelloParams);
            if major(&h.protocol_version).is_none() || major(&h.protocol_version) != major(PROTOCOL_VERSION) {
                return err(
                    id,
                    APP_ERROR,
                    &format!("unsupported protocol {}; server speaks {PROTOCOL_VERSION}", h.protocol_version),
                    Some(json!({"code": "unsupported", "supported": [PROTOCOL_VERSION]})),
                );
            }
            ok(id, json!({"protocol_version": PROTOCOL_VERSION, "server": "deskhand", "version": env!("CARGO_PKG_VERSION")}))
        }
        "tree" => {
            let a = parse!(AppParams);
            reply!(api.tree(&a.app))
        }
        "act" => {
            let a = parse!(ActParams);
            reply!(api.act(&a.app, &a.action.into()))
        }
        "diagnostics" => reply!(api.diagnostics()),
        "metrics" => reply!(api.metrics()),
        _ => err(id, METHOD_NOT_FOUND, &format!("unknown method {method}"), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::{Engine, FakePlatform, Policy};

    fn engine() -> Engine<FakePlatform> { Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec![])) }

    fn call(e: &mut Engine<FakePlatform>, line: &str) -> Value {
        serde_json::from_str(&handle_line(e, line).expect("a reply")).unwrap()
    }

    #[test]
    fn hello_ok_and_major_mismatch() {
        let mut e = engine();
        let r = call(&mut e, r#"{"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol_version":"0.9.3"}}"#);
        assert_eq!(r["result"]["protocol_version"], PROTOCOL_VERSION);
        let r = call(&mut e, r#"{"jsonrpc":"2.0","id":2,"method":"hello","params":{"protocol_version":"1.0.0"}}"#);
        assert_eq!(r["error"]["data"]["code"], "unsupported");
        assert_eq!(r["error"]["data"]["supported"][0], PROTOCOL_VERSION);
    }

    #[test]
    fn tree_and_act_round_trip() {
        let mut e = engine();
        let r = call(&mut e, r#"{"jsonrpc":"2.0","id":"a","method":"tree","params":{"app":"TextEdit"}}"#);
        assert_eq!(r["id"], "a");
        assert_eq!(r["result"]["role"], "AXApplication");
        let r = call(&mut e, r#"{"jsonrpc":"2.0","id":3,"method":"act","params":{"app":"TextEdit","action":{"type":"append_text","id":"0.1","text":"hi"}}}"#);
        assert_eq!(r["result"]["verified"], true);
        assert_eq!(r["result"]["after"], "hi");
    }

    #[test]
    fn app_errors_carry_the_deskhand_code() {
        let mut e = Engine::new(FakePlatform::new("TextEdit"), Policy::deny(vec!["TextEdit".into()]));
        let r = call(&mut e, r#"{"jsonrpc":"2.0","id":1,"method":"tree","params":{"app":"TextEdit"}}"#);
        assert_eq!(r["error"]["code"], APP_ERROR);
        assert_eq!(r["error"]["data"]["code"], "policy_blocked");
    }

    #[test]
    fn malformed_input_gets_standard_errors() {
        let mut e = engine();
        assert_eq!(call(&mut e, "not json")["error"]["code"], PARSE_ERROR);
        assert_eq!(call(&mut e, "[1,2]")["error"]["code"], INVALID_REQUEST);
        assert_eq!(call(&mut e, r#"{"id":1,"method":"tree"}"#)["error"]["code"], INVALID_REQUEST);
        assert_eq!(call(&mut e, r#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#)["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(call(&mut e, r#"{"jsonrpc":"2.0","id":1,"method":"tree","params":{}}"#)["error"]["code"], INVALID_PARAMS);
        let bad = r#"{"jsonrpc":"2.0","id":1,"method":"act","params":{"app":"TextEdit","action":{"type":"explode"}}}"#;
        assert_eq!(call(&mut e, bad)["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn notifications_get_no_reply() {
        let mut e = engine();
        assert!(handle_line(&mut e, r#"{"jsonrpc":"2.0","method":"metrics"}"#).is_none());
    }

    #[test]
    fn metrics_reflect_calls() {
        let mut e = engine();
        call(&mut e, r#"{"jsonrpc":"2.0","id":1,"method":"tree","params":{"app":"TextEdit"}}"#);
        let r = call(&mut e, r#"{"jsonrpc":"2.0","id":2,"method":"metrics"}"#);
        assert_eq!(r["result"]["reads"], 1);
    }
}
