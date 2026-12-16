use crate::protocol::{wire_action, APP_ERROR, INVALID_PARAMS, PROTOCOL_VERSION};
use deskhand_core::{Action, Api, Check, ErrorCode, Metrics, Node, Outcome};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

/// Blocking RPC client. Implements `Api`, so it can stand in for a local `Engine`.
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
}

impl Client {
    /// Connect and negotiate the protocol version.
    pub fn connect(path: &Path) -> Result<Self, ErrorCode> {
        let stream = UnixStream::connect(path).map_err(|_| ErrorCode::Unavailable)?;
        let writer = stream.try_clone().map_err(|_| ErrorCode::Unavailable)?;
        let mut c = Self { reader: BufReader::new(stream), writer, next_id: 1 };
        c.call("hello", json!({"protocol_version": PROTOCOL_VERSION}))?;
        Ok(c)
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, ErrorCode> {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.writer, "{req}").map_err(|_| ErrorCode::Unavailable)?;
        let mut line = String::new();
        if self.reader.read_line(&mut line).map_err(|_| ErrorCode::Unavailable)? == 0 {
            return Err(ErrorCode::Unavailable);
        }
        let resp: Value = serde_json::from_str(&line).map_err(|_| ErrorCode::Unavailable)?;
        if resp["id"] != json!(id) {
            return Err(ErrorCode::Unavailable);
        }
        if let Some(e) = resp.get("error") {
            return Err(decode_error(e));
        }
        resp.get("result").cloned().ok_or(ErrorCode::Unavailable)
    }

    fn typed<T: serde::de::DeserializeOwned>(&mut self, method: &str, params: Value) -> Result<T, ErrorCode> {
        let v = self.call(method, params)?;
        serde_json::from_value(v).map_err(|_| ErrorCode::Unavailable)
    }
}

fn decode_error(e: &Value) -> ErrorCode {
    if let Some(c) = e["data"]["code"].as_str().and_then(ErrorCode::from_code) {
        return c;
    }
    match e["code"].as_i64() {
        Some(INVALID_PARAMS) => ErrorCode::InvalidInput,
        Some(APP_ERROR) => ErrorCode::Unsupported,
        _ => ErrorCode::Unsupported,
    }
}

impl Api for Client {
    fn tree(&mut self, app: &str) -> Result<Node, ErrorCode> { self.typed("tree", json!({"app": app})) }

    fn act(&mut self, app: &str, action: &Action) -> Result<Outcome, ErrorCode> {
        self.typed("act", json!({"app": app, "action": wire_action(action)}))
    }

    fn diagnostics(&mut self) -> Result<Vec<Check>, ErrorCode> { self.typed("diagnostics", Value::Null) }

    fn metrics(&mut self) -> Result<Metrics, ErrorCode> { self.typed("metrics", Value::Null) }
}
