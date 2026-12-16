//! deskhand-rpc: JSON-RPC 2.0 over a local socket, one JSON message per line.
//!
//! `protocol` is transport-free and testable; `server`/`client` add the socket.
//! Unix uses a filesystem socket; Windows uses `AF_UNIX` with a user-only ACL.
pub mod protocol;
mod client;
mod filelog;
mod server;
mod transport;

pub use protocol::{handle_line, ConnState, PROTOCOL_VERSION};
pub use client::{Client, ClientEvent};
pub use filelog::{default_audit_path, verify as verify_audit, FileLog};
pub use server::{default_socket_path, serve, serve_with, Extension};
pub use transport::{bind, is_owner_only, Listener, Stream};
