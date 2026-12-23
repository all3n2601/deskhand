//! One session on a daemon, seen the way an agent sees it: MCP tool calls in, text answers out. The checks speak only
//! this, so the same check runs against the private daemon on a real desktop and, in the unit tests, against an engine
//! on the fake platform.
use deskhand_mcp::{handle, Backend};
use serde_json::{json, Value};

/// A tool's answer: its text (every text part joined), whether it was an error, and how many image parts came with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reply {
    pub text: String,
    pub error: bool,
    pub images: usize,
    /// Bytes of base64 image data, summed (a screenshot's size without keeping the picture).
    pub image_bytes: usize,
}

impl Reply {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn ok(text: impl Into<String>) -> Self { Self { text: text.into(), ..Self::default() } }
    pub fn err(text: impl Into<String>) -> Self { Self { text: text.into(), error: true, ..Self::default() } }
    /// The answer names this error code (`foreground_required`, `user_active`, `stopped`, ...).
    pub fn says(&self, code: &str) -> bool { self.text.contains(code) }
}

pub trait Desk {
    fn tool(&mut self, name: &str, args: Value) -> Reply;
    /// A call on the wire that no MCP tool makes (`lease.acquire` with a window). `Err` where the backend has none.
    fn rpc(&mut self, _method: &str, _params: Value) -> Result<Value, String> { Err("this backend has no raw daemon calls".into()) }
    /// Every tool name this session offers.
    fn tool_names(&mut self) -> Option<Vec<String>>;
}

/// The raw call, for the backends that have one.
pub trait Raw {
    fn raw(&mut self, method: &str, params: Value) -> Result<Value, String>;
}

impl Raw for deskhand_rpc::Client {
    fn raw(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.call_detailed(method, params).map_err(|(code, m)| format!("{code}: {m}"))
    }
}

impl<P: deskhand_core::Platform> Raw for deskhand_mcp::Local<P> {
    fn raw(&mut self, method: &str, _params: Value) -> Result<Value, String> {
        Err(format!("{method}: an in-process engine has no daemon"))
    }
}

/// Any MCP backend (a daemon `Client`, an in-process `Local`) as a `Desk`, through the same `handle` the stdio server uses.
pub struct McpDesk<B>(pub B);

fn call<B: Backend>(b: &mut B, method: &str, params: Value) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    handle(b, &req.to_string()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

/// What a call says when no answer came back.
pub const TRANSPORT: &str = "transport_failure";

/// Turn a `tools/call` answer into a `Reply`.
pub fn reply_of(v: &Value) -> Reply {
    if let Some(e) = v.get("error") {
        return Reply::err(e.get("message").and_then(Value::as_str).unwrap_or("error").to_string());
    }
    // no answer at all (the connection broke, or the answer did not parse) is an error, never an empty success
    if v.get("result").is_none_or(Value::is_null) {
        return Reply::err(format!("{TRANSPORT}: no answer from the daemon"));
    }
    let r = &v["result"];
    let mut out = Reply { error: r["isError"].as_bool().unwrap_or(false), ..Reply::default() };
    let mut texts = vec![];
    for c in r["content"].as_array().into_iter().flatten() {
        match c["type"].as_str() {
            Some("text") => texts.push(c["text"].as_str().unwrap_or_default().to_string()),
            Some("image") => {
                out.images += 1;
                out.image_bytes += c["data"].as_str().map_or(0, str::len);
            }
            _ => {}
        }
    }
    out.text = texts.join("\n");
    out
}

impl<B: Backend + Raw> Desk for McpDesk<B> {
    fn tool(&mut self, name: &str, args: Value) -> Reply {
        reply_of(&call(&mut self.0, "tools/call", json!({"name": name, "arguments": args})))
    }
    fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> { self.0.raw(method, params) }
    fn tool_names(&mut self) -> Option<Vec<String>> {
        let v = call(&mut self.0, "tools/list", json!({}));
        let tools = v["result"]["tools"].as_array()?;
        Some(tools.iter().filter_map(|t| t["name"].as_str().map(String::from)).collect())
    }
}

/// One line of a model's read: `  e8 TextArea "title" = "value"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub indent: usize,
    pub id: String,
    pub role: String,
    pub title: String,
    pub value: Option<String>,
}

/// The first quoted string at the start of `s` (`"a \"b\""` reads as `a "b"`), and what follows it.
fn quoted(s: &str) -> Option<(String, &str)> {
    let s = s.strip_prefix('"')?;
    let mut out = String::new();
    let mut esc = false;
    for (i, ch) in s.char_indices() {
        if esc {
            out.push(match ch { 'n' => '\n', 't' => '\t', c => c });
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == '"' {
            return Some((out, &s[i + 1..]));
        } else {
            out.push(ch);
        }
    }
    None
}

/// Parse a read_tree answer into its element lines; anything else (notes, counts) is left out.
pub fn lines(tree: &str) -> Vec<Line> {
    let mut out = vec![];
    for l in tree.lines() {
        let indent = l.len() - l.trim_start().len();
        let mut parts = l.trim_start().splitn(3, ' ');
        let (Some(id), Some(role)) = (parts.next(), parts.next()) else { continue };
        let id_ok = (id.starts_with('e') && id.len() > 1 && id[1..].chars().all(|c| c.is_ascii_digit()))
            || (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit() || c == '.'));
        if !id_ok || !role.chars().next().is_some_and(char::is_alphabetic) {
            continue;
        }
        let rest = parts.next().unwrap_or("");
        // an element with no title has none on its line: `e3 TextArea = "text"`
        let (title, after) = quoted(rest).unwrap_or((String::new(), rest));
        let value = after.trim_start().strip_prefix("= ").and_then(|v| quoted(v).map(|(v, _)| v));
        out.push(Line { indent, id: id.to_string(), role: role.to_string(), title, value });
    }
    out
}

/// The first element of `role` inside the window whose title contains `window_has` (the scratch document's token).
pub fn in_window<'a>(ls: &'a [Line], window_has: &str, role: &str) -> Option<&'a Line> {
    let w = ls.iter().position(|l| l.role == "Window" && l.title.contains(window_has))?;
    let depth = ls[w].indent;
    ls[w + 1..].iter().take_while(|l| l.indent > depth).find(|l| l.role == role)
}


/// One window of a list_windows answer: `[0] "title" @x,y wxh main focused`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Win {
    pub id: String,
    pub title: String,
    /// x, y, w, h in screen points.
    pub bounds: Option<(i32, i32, i32, i32)>,
}

pub fn windows(text: &str) -> Vec<Win> {
    let mut out = vec![];
    for l in text.lines() {
        let Some(rest) = l.strip_prefix('[') else { continue };
        let Some((id, rest)) = rest.split_once("] ") else { continue };
        let Some((title, after)) = quoted(rest) else { continue };
        let bounds = after.trim_start().strip_prefix('@').and_then(|b| {
            let mut it = b.split_whitespace();
            let (xy, wh) = (it.next()?, it.next()?);
            let (x, y) = xy.split_once(',')?;
            let (w, h) = wh.split_once('x')?;
            Some((x.parse().ok()?, y.parse().ok()?, w.parse().ok()?, h.parse().ok()?))
        });
        out.push(Win { id: id.to_string(), title, bounds });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_parses_into_lines_and_finds_an_element_by_its_window() {
        let t = "version 3\ne1 Application \"TextEdit\"\n  e2 Window \"Untitled\"\n    e3 TextArea \"\" = \"other\"\n  e4 Window \"deskhand-selftest-ab12.txt\"\n    e5 ScrollArea \"\"\n      e6 TextArea = \"line \\\"one\\\"\"\n(2 lines not shown)\n";
        let ls = lines(t);
        assert_eq!(ls.len(), 6);
        let ta = in_window(&ls, "ab12", "TextArea").unwrap();
        assert_eq!(ta.id, "e6");
        assert_eq!(ta.value.as_deref(), Some("line \"one\""));
        assert!(in_window(&ls, "nope", "TextArea").is_none());
    }

    #[test]
    fn a_window_list_parses_with_ids_titles_and_bounds() {
        let w = windows("2 windows of TextEdit (ids are positions: list again after one opens or closes)\n[0] \"Untitled\" @10,20 300x200 main\n[1] \"deskhand-selftest-ab.txt\" (no position)\n");
        assert_eq!(w.len(), 2);
        assert_eq!(w[0], Win { id: "0".into(), title: "Untitled".into(), bounds: Some((10, 20, 300, 200)) });
        assert_eq!(w[1].bounds, None);
    }
}
