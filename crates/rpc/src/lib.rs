//! deskhand-rpc: JSON-RPC 2.0 over a local socket, one JSON message per line.
//!
//! `protocol` is transport-free and testable; `server`/`client` add the socket.
//! Unix uses a filesystem socket; Windows uses `AF_UNIX` with a user-only ACL.
pub mod protocol;
mod client;
mod filelog;
mod framing;
mod server;
mod transport;

pub use protocol::{handle_line, handle_line_shared, ConnState, PROTOCOL_VERSION, TAKE_BACK_WAIT};
pub use client::{unreachable_message, Client, ClientEvent, EventWait};
pub use filelog::{cut_torn_tail_bytes, default_audit_path, export as export_audit, log_files as audit_log_files, follow as follow_audit, scan_audit_bytes, verify as verify_audit, verify_chain as verify_audit_chain, Break as AuditBreak, FileLog, Options as AuditOptions, Report as AuditReport, DEFAULT_KEEP as AUDIT_DEFAULT_KEEP, DEFAULT_MAX_BYTES as AUDIT_DEFAULT_MAX_BYTES, MAX_RECORD_LINE as AUDIT_MAX_RECORD_LINE};
pub use framing::{discard_line, read_bounded_line, read_bounded_line_with_terminator, LineError};
pub use server::{default_socket_path, serve, serve_with, Extension};
pub use transport::{bind, current_uid, default_runtime_dir, is_owner_only, make_private, process_exe, Listener, PeerCred, ProcessExe, Stream};
