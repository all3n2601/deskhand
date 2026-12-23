//! Argument schemas that many tools share, each written once and as short as it can be while staying true.
//!
//! Every session pays for `tools/list` in tokens, so a repeated argument gets a few words here and its full
//! explanation lives once in the server `INSTRUCTIONS` (sent once per session, `protocol.rs`) and in
//! `docs/tools.md`. A new tool should call these helpers instead of writing its own text for `app`, `id`,
//! `return_state`, `state_mode`, `settle_ms`, `expect` or `dry_run`.
use serde_json::{json, Value};

/// `app`: the exact name `list_apps` gives. No description here: the server instructions say so once, and the
/// name says the rest (a browser tool names its browser instead, see `browser_tools.rs`).
pub(crate) fn app() -> Value { json!({"type": "string"}) }

/// `id`: an element name from `read_tree` (said once in the server instructions).
pub(crate) fn id() -> Value { json!({"type": "string"}) }

/// `dry_run`: plan only. The name says it; the server instructions give the rest.
pub(crate) fn dry_run() -> Value { json!({"type": "boolean"}) }

/// `return_state`: append a fresh read of the app to the result.
pub(crate) fn return_state() -> Value { json!({"type": "boolean", "description": "Append a fresh read"}) }

/// `state_mode`: with `return_state`, the whole read or only what changed.
pub(crate) fn state_mode() -> Value { json!({"type": "string", "enum": ["full", "delta"]}) }

/// `settle_ms`: how long a quiet app is waited for before `return_state` or `expect` look.
pub(crate) fn settle_ms() -> Value { json!({"type": "integer", "minimum": 0, "maximum": 2000, "description": "Default 250"}) }

/// `expect`: a check on the result once the app settles. The three conditions are described in `INSTRUCTIONS`.
pub(crate) fn expect() -> Value {
    json!({"type": "object", "description": "Fails the call if unmet once settled",
        "properties": {
            "value_contains": {"type": "object", "properties": {"text": {"type": "string"}, "id": {"type": "string"}, "role": {"type": "string"}, "title": {"type": "string"}}, "required": ["text"]},
            "element_exists": {"type": "object", "properties": {"role": {"type": "string"}, "title": {"type": "string"}, "text": {"type": "string"}}},
            "element_absent": {"type": "object", "properties": {"role": {"type": "string"}, "title": {"type": "string"}, "text": {"type": "string"}}}
        }})
}

/// `wait_for_selector` and `wait_timeout_ms` (a browser tab only): wait until something the page shows matches a CSS selector. Said once in the
/// server instructions and in `docs/tools.md` (the limits, 1 to 2000 characters and 0 to 8000 ms with a default of 5000, are
/// checked by `selector_wait::parse`); here only what a model needs to call it.
pub(crate) fn wait_for_selector() -> Value { json!({"type": "string", "description": "Browser: CSS selector to wait for"}) }
pub(crate) fn wait_timeout_ms() -> Value { json!({"type": "integer", "minimum": 0, "maximum": 8000}) }

/// A bare 0 to 1 fraction, and a bare count of points: pointer arguments whose meaning the tool text gives.
pub(crate) fn frac() -> Value { json!({"type": "number", "minimum": 0, "maximum": 1}) }
pub(crate) fn pts() -> Value { json!({"type": "integer", "minimum": 0}) }
