//! deskhand-rpc: JSON-RPC 2.0 over a unix socket, one JSON message per line.
//!
//! `protocol` is transport-free and testable; `server`/`client` add the socket.
pub mod protocol;
#[cfg(unix)]
mod client;
#[cfg(unix)]
mod filelog;
#[cfg(unix)]
mod server;

pub use protocol::{handle_line, ConnState, PROTOCOL_VERSION};
#[cfg(unix)]
pub use client::{Client, ClientEvent};
#[cfg(unix)]
pub use filelog::{default_audit_path, verify as verify_audit, FileLog};
#[cfg(unix)]
pub use server::{bind, default_socket_path, serve, serve_with, Extension};
