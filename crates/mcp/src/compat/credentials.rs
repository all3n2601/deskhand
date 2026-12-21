//! `browser_request_credentials` under its old name: the person types a password or a code into a small window of the browser
//! extension and it goes straight into the page's fields. The model gives the inputs by their `browser_snapshot` index and is told
//! which were filled, never what was typed (the values do not pass through the engine at all).
use super::{bad, current_tab, str_arg, CompatState};
use crate::backend::Backend;
use crate::browser_tools::{credentials, credentials_hint};
use crate::tools::ToolResult;
use deskhand_core::{CredentialField, CredentialOutcome};
use serde_json::Value;

const KINDS: [&str; 5] = ["username", "email", "password", "code", "text"];

/// `fields` as the engine takes them: each index is the ref `eN` of that element, turned into its position.
fn fields_of<B: Backend>(b: &mut B, app: &str, a: &Value) -> Result<Vec<CredentialField>, ToolResult> {
    let Some(list) = a.get("fields").and_then(Value::as_array).filter(|l| (1..=6).contains(&l.len())) else { return Err(bad("fields is 1 to 6 inputs, each with the index from browser_snapshot")) };
    let mut out: Vec<CredentialField> = Vec::new();
    for f in list {
        let Some(index) = f.get("index").and_then(Value::as_u64).filter(|i| *i >= 1 && *i < 1_000_000_000) else { return Err(bad("each field needs an index from browser_snapshot")) };
        let kind = match f.get("kind") {
            None | Some(Value::Null) => None,
            Some(k) => Some(k.as_str().filter(|k| KINDS.contains(k)).ok_or_else(|| bad("kind is username, email, password, code or text"))?.to_string()),
        };
        let name = format!("e{index}");
        let path = b.refs().resolve(&name, Some(app)).map(str::to_string).map_err(|_| ToolResult::err(format!("error: not_found: index {index} is not an element of the last browser_snapshot: take a new one")))?;
        if out.iter().any(|x| x.id == path) { return Err(bad("each field index may appear once")); }
        out.push(CredentialField { id: path, kind });
    }
    Ok(out)
}

pub(super) fn request<B: Backend>(b: &mut B, st: &CompatState, app: &str, a: &Value) -> ToolResult {
    let fields = match fields_of(b, app, a) { Ok(f) => f, Err(e) => return e };
    if let Err(e) = current_tab(b, st, app, a) { return e; }
    let tab = st.tabs.get(app).copied().unwrap_or_default();
    let timeout = a.get("timeout_seconds").and_then(Value::as_u64).map(|s| s.clamp(10, 600) as u32);
    let reason = str_arg(a, "reason").map(str::to_string);
    match credentials(b, app, fields, reason, timeout) {
        Err(mut e) => {
            if let Some(h) = credentials_hint(&e.text) { e.text.push_str(h); }
            e
        }
        Ok(r) => {
            // the old words, with the indices the model gave
            let index = |name: &str| name.trim_start_matches('e').to_string();
            let list = |v: &[String]| v.iter().map(|n| index(n)).collect::<Vec<_>>().join(", ");
            let origin = r.origin.clone();
            ToolResult::ok(match r.outcome {
                CredentialOutcome::Pending => format!("the sign-in prompt for {origin} is still open"),
                CredentialOutcome::TimedOut => format!("the user did not answer the sign-in prompt for {origin} in time; nothing was filled"),
                CredentialOutcome::Cancelled => format!("the user cancelled the sign-in prompt for {origin}; nothing was filled"),
                CredentialOutcome::Filled => {
                    let mut line = format!("the user filled {} field{} on {origin} in tab {tab} (index {}); the values are not shown to you. Submit the form yourself, for example by clicking its sign-in button.", r.filled.len(), if r.filled.len() == 1 { "" } else { "s" }, list(&r.filled));
                    if r.filled.is_empty() { line = format!("the user answered the sign-in prompt for {origin} in tab {tab}, but nothing was filled."); }
                    if !r.empty.is_empty() { line.push_str(&format!(" Index {} was left empty and not touched.", list(&r.empty))); }
                    if !r.gone.is_empty() { line.push_str(&format!(" Index {} had left the page, or was no longer the field the user was shown, and was not filled: take a new browser_snapshot.", list(&r.gone))); }
                    if !r.rejected.is_empty() { line.push_str(&format!(" The page wiped or rewrote what was typed in index {}, so it did not take it.", list(&r.rejected))); }
                    line
                }
            })
        }
    }
}
