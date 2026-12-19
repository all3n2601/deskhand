//! deskhand-mcp: a thin Model Context Protocol adapter over the native API.
//!
//! Speaks MCP over stdio (one JSON message per line), in both protocol eras: the older
//! `initialize` handshake and the newer stateless form (`server/discover`, per-request
//! `_meta`). It adds no capabilities of its own: every tool is one call into the engine
//! (in-process) or into a running daemon (sessions, leases, audit log).
mod app_tools;
mod backend;
mod browser_tools;
mod compat;
mod conditions;
mod legacy;
mod protocol;
mod schema;
mod tools;
// ---- wave3/windows ----
mod window_tools;
// ---- end wave3/windows ----

pub use backend::{Backend, Compat, Legacy, Local};
pub use tools::{check_steps, MAX_STEPS, STEP_TOOLS};
pub use protocol::{handle, serve_stdio, SUPPORTED_VERSIONS};
