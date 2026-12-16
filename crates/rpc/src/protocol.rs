use deskhand_core::{Action, ElementId, ErrorCode, Hub, Platform, Policy};
use serde::Deserialize;
use serde_json::{json, Value};

/// Wire protocol version (semver). A client whose major differs is refused.
/// 0.2.0: every call except `hello` needs a session (`session.open`); `act` needs a lease.
pub const PROTOCOL_VERSION: &str = "0.2.0";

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
struct OpenParams {
    name: String,
    #[serde(default)]
    allow: Option<Vec<String>>,
    #[serde(default)]
    deny: Vec<String>,
}

#[derive(Deserialize)]
struct LeaseParams {
    app: String,
    #[serde(default)]
    ttl_ms: Option<u64>,
}

/// Per-connection state. The session belongs to the connection: when the
/// connection drops the server closes the session and frees its leases.
#[derive(Default)]
pub struct ConnState {
    pub session: Option<String>,
}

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
pub fn handle_line<P: Platform>(hub: &mut Hub<P>, conn: &mut ConnState, line: &str) -> Option<String> {
    let reply = handle_value(hub, conn, line)?;
    Some(reply.to_string())
}

fn handle_value<P: Platform>(hub: &mut Hub<P>, conn: &mut ConnState, line: &str) -> Option<Value> {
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

    let response = dispatch(hub, conn, reply_id, &method, p);
    if id.is_none() { None } else { Some(response) }
}

fn dispatch<P: Platform>(hub: &mut Hub<P>, conn: &mut ConnState, id: Value, method: &str, p: Option<Value>) -> Value {
    macro_rules! parse {
        ($t:ty) => {
            match params::<$t>(p) {
                Ok(x) => x,
                Err(m) => return err(id, INVALID_PARAMS, &format!("invalid params: {m}"), None),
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
        "session.open" => {
            if conn.session.is_some() {
                return app_err(id, ErrorCode::InvalidInput, "a session is already open on this connection");
            }
            let o = parse!(OpenParams);
            if o.name.is_empty() || o.name.len() > 128 {
                return err(id, INVALID_PARAMS, "invalid params: name must be 1-128 bytes", None);
            }
            match hub.open_session(&o.name, Policy::new(o.allow, o.deny)) {
                Ok(sid) => {
                    conn.session = Some(sid.clone());
                    ok(id, json!({"session": sid}))
                }
                Err(c) => app_err(id, c, c.as_str()),
            }
        }
        "session.close" => {
            if let Some(sid) = conn.session.take() {
                hub.close_session(&sid);
            }
            ok(id, json!({}))
        }
        _ => {
            let Some(sid) = conn.session.clone() else {
                // unknown methods are still "method not found", not "no session"
                return match method {
                    "tree" | "act" | "diagnostics" | "metrics" | "lease.acquire" | "lease.release" => {
                        app_err(id, ErrorCode::NoSession, "open a session first (session.open)")
                    }
                    _ => err(id, METHOD_NOT_FOUND, &format!("unknown method {method}"), None),
                };
            };
            session_method(hub, &sid, id, method, p)
        }
    }
}

fn session_method<P: Platform>(hub: &mut Hub<P>, sid: &str, id: Value, method: &str, p: Option<Value>) -> Value {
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
        "tree" => {
            let a = parse!(AppParams);
            reply!(hub.tree(sid, &a.app))
        }
        "act" => {
            let a = parse!(ActParams);
            reply!(hub.act(sid, &a.app, &a.action.into()))
        }
        "lease.acquire" => {
            let l = parse!(LeaseParams);
            reply!(hub.lease(sid, &l.app, l.ttl_ms).map(|ms| json!({"ttl_ms": ms})))
        }
        "lease.release" => {
            let l = parse!(LeaseParams);
            reply!(hub.release(sid, &l.app).map(|()| json!({})))
        }
        "diagnostics" => reply!(hub.diagnostics(sid)),
        "metrics" => reply!(hub.metrics(sid)),
        _ => err(id, METHOD_NOT_FOUND, &format!("unknown method {method}"), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::{Engine, FakePlatform, ManualClock, MemoryLog};

    fn hub_with(policy: Policy) -> Hub<FakePlatform> {
        Hub::new(
            Engine::new(FakePlatform::new("TextEdit"), policy),
            Box::new(ManualClock::new(1_000)),
            Box::new(MemoryLog::new()),
        )
    }

    fn hub() -> Hub<FakePlatform> { hub_with(Policy::deny(vec![])) }

    fn call(h: &mut Hub<FakePlatform>, c: &mut ConnState, line: &str) -> Value {
        serde_json::from_str(&handle_line(h, c, line).expect("a reply")).unwrap()
    }

    fn opened() -> (Hub<FakePlatform>, ConnState) {
        let mut h = hub();
        let mut c = ConnState::default();
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"t"}}"#);
        assert!(r["result"]["session"].is_string(), "{r}");
        (h, c)
    }

    #[test]
    fn hello_ok_and_major_mismatch() {
        let (mut h, mut c) = (hub(), ConnState::default());
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol_version":"0.9.3"}}"#);
        assert_eq!(r["result"]["protocol_version"], PROTOCOL_VERSION);
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"hello","params":{"protocol_version":"1.0.0"}}"#);
        assert_eq!(r["error"]["data"]["code"], "unsupported");
        assert_eq!(r["error"]["data"]["supported"][0], PROTOCOL_VERSION);
    }

    #[test]
    fn calls_before_session_open_are_refused() {
        let (mut h, mut c) = (hub(), ConnState::default());
        for m in ["tree", "act", "metrics", "diagnostics", "lease.acquire", "lease.release"] {
            let r = call(&mut h, &mut c, &format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{m}","params":{{"app":"TextEdit"}}}}"#));
            assert_eq!(r["error"]["data"]["code"], "no_session", "{m}");
        }
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#);
        assert_eq!(r["error"]["code"], METHOD_NOT_FOUND);
    }

    #[test]
    fn lease_then_act_round_trip() {
        let (mut h, mut c) = opened();
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":"a","method":"tree","params":{"app":"TextEdit"}}"#);
        assert_eq!(r["id"], "a");
        assert_eq!(r["result"]["role"], "AXApplication");

        let act = r#"{"jsonrpc":"2.0","id":3,"method":"act","params":{"app":"TextEdit","action":{"type":"append_text","id":"0.1","text":"hi"}}}"#;
        assert_eq!(call(&mut h, &mut c, act)["error"]["data"]["code"], "no_lease");
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":4,"method":"lease.acquire","params":{"app":"TextEdit","ttl_ms":5000}}"#);
        assert_eq!(r["result"]["ttl_ms"], 5000);
        let r = call(&mut h, &mut c, act);
        assert_eq!(r["result"]["verified"], true);
        assert_eq!(r["result"]["after"], "hi");
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":5,"method":"lease.release","params":{"app":"TextEdit"}}"#);
        assert!(r["result"].is_object());
    }

    #[test]
    fn one_session_per_connection_and_close_resets() {
        let (mut h, mut c) = opened();
        let again = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"session.open","params":{"name":"x"}}"#);
        assert_eq!(again["error"]["data"]["code"], "invalid_input");
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"session.close"}"#);
        assert!(c.session.is_none());
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":3,"method":"metrics"}"#);
        assert_eq!(r["error"]["data"]["code"], "no_session");
    }

    #[test]
    fn session_policy_is_enforced_over_the_wire() {
        let (mut h, mut c) = (hub(), ConnState::default());
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"session.open","params":{"name":"narrow","allow":["Notes"]}}"#);
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"tree","params":{"app":"TextEdit"}}"#);
        assert_eq!(r["error"]["data"]["code"], "policy_blocked");
    }

    #[test]
    fn app_errors_carry_the_deskhand_code() {
        let mut h = hub_with(Policy::deny(vec!["TextEdit".into()]));
        let mut c = ConnState::default();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":0,"method":"session.open","params":{"name":"t"}}"#);
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"tree","params":{"app":"TextEdit"}}"#);
        assert_eq!(r["error"]["code"], APP_ERROR);
        assert_eq!(r["error"]["data"]["code"], "policy_blocked");
    }

    #[test]
    fn malformed_input_gets_standard_errors() {
        let (mut h, mut c) = opened();
        assert_eq!(call(&mut h, &mut c, "not json")["error"]["code"], PARSE_ERROR);
        assert_eq!(call(&mut h, &mut c, "[1,2]")["error"]["code"], INVALID_REQUEST);
        assert_eq!(call(&mut h, &mut c, r#"{"id":1,"method":"tree"}"#)["error"]["code"], INVALID_REQUEST);
        assert_eq!(call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"nope"}"#)["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"tree","params":{}}"#)["error"]["code"], INVALID_PARAMS);
        let bad = r#"{"jsonrpc":"2.0","id":1,"method":"act","params":{"app":"TextEdit","action":{"type":"explode"}}}"#;
        assert_eq!(call(&mut h, &mut c, bad)["error"]["code"], INVALID_PARAMS);
        let empty_name = r#"{"jsonrpc":"2.0","id":1,"method":"session.open","params":{"name":""}}"#;
        let (mut h2, mut c2) = (hub(), ConnState::default());
        assert_eq!(call(&mut h2, &mut c2, empty_name)["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn notifications_get_no_reply() {
        let (mut h, mut c) = opened();
        assert!(handle_line(&mut h, &mut c, r#"{"jsonrpc":"2.0","method":"metrics"}"#).is_none());
    }

    #[test]
    fn metrics_reflect_calls() {
        let (mut h, mut c) = opened();
        call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":1,"method":"tree","params":{"app":"TextEdit"}}"#);
        let r = call(&mut h, &mut c, r#"{"jsonrpc":"2.0","id":2,"method":"metrics"}"#);
        assert_eq!(r["result"]["reads"], 1);
    }
}
