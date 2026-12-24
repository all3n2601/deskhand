//! deskhand-mcp: a thin Model Context Protocol adapter over the native API.
//!
//! Speaks MCP over stdio (one JSON message per line), in both protocol eras: the older
//! `initialize` handshake and the newer stateless form (`server/discover`, per-request
//! `_meta`). It adds no capabilities of its own: every tool is one call into the engine
//! (in-process) or into a running daemon (sessions, leases, audit log).
mod app_tools;
mod backend;
mod browser_tools;

/// For tests: divide every wait of `browser_request_credentials` (its polling pace and its backstop) by `divisor`, so that waiting for
/// a person that is not there takes milliseconds. Not for use outside them.
#[doc(hidden)]
pub fn set_credentials_pace(divisor: u32) { browser_tools::CREDENTIALS_PACE_DIVISOR.store(divisor.max(1), std::sync::atomic::Ordering::Relaxed); }
mod conditions;
mod custom_select;
mod desktop_tools;
mod elicitation;
mod form_fill;
mod media_tools;
mod protocol;
mod rollback;
mod schema;
mod selector_wait;
mod tools;
// ---- wave3/windows ----
mod window_tools;
// ---- end wave3/windows ----

pub use backend::{Backend, Local};
pub use elicitation::{
    build_request as build_elicitation_request, client_supports_form as client_supports_form_elicitation,
    cut_middle as cut_elicitation_summary, parse_response as parse_elicitation_response, ApprovalDecider,
    ElicitConfig, ElicitMode, ElicitOutcome, ElicitResolution, RemoteDecider, ELICITATION_CLIENT, MAX_SUMMARY_CHARS,
};
pub use tools::{call as call_tool, check_steps, ToolResult, MAX_STEPS, STEP_TOOLS};
pub use protocol::{handle, serve_stdio, serve_stdio_eliciting, serve_stdio_eliciting_with, serve_stdio_with, MAX_LINE, SUPPORTED_VERSIONS};
