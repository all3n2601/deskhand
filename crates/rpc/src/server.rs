use crate::framing::{read_bounded_line, LineError};
use crate::protocol::{app_err, event_notification, handle_line_shared, ok, overflow_notification, ConnState, MAX_LINE, PARSE_ERROR};
use crate::transport::{Listener, Stream};
use deskhand_core::ErrorCode;
use serde_json::Value;
use deskhand_core::{Hub, Item, Platform};
use std::io::{self, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// `$DESKHAND_SOCKET`, else `deskhand.sock` in [`crate::default_runtime_dir`]: `$XDG_RUNTIME_DIR`, else
/// (macOS) the user-private `$TMPDIR`, else a per-user `<tmp>/deskhand-<uid>/` that the daemon creates `0700` and
/// every client verifies. On Windows the file is an `AF_UNIX` socket (at most 107
/// bytes) whose ACL names only the current user.
pub fn default_socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("DESKHAND_SOCKET") {
        return PathBuf::from(p);
    }
    crate::default_runtime_dir().join("deskhand.sock")
}

/// Methods the daemon does not implement itself but an add-on does (plugins). `call` runs
/// **without** the hub lock held, because a plugin answering a call may call back into the hub.
/// Only reached on a connection that has an open session.
pub trait Extension: Send + Sync {
    fn handles(&self, method: &str) -> bool;
    fn call(&self, session: &str, method: &str, params: Value) -> Result<Value, (ErrorCode, String)>;
}

/// Connections served at once. Sessions are capped separately; this bounds threads from connections
/// that never open one.
const MAX_CONNECTIONS: usize = 64;
/// After an accept, keep polling fast for this long.
const BUSY_FOR: Duration = Duration::from_millis(500);

/// Accept connections until `stop` is set. One thread per connection; the
/// hub is shared behind a mutex, so requests are handled one at a time.
pub fn serve<P: Platform + Send + 'static>(
    listener: Listener,
    hub: Arc<Mutex<Hub<P>>>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    serve_with(listener, hub, stop, None)
}

/// Like `serve`, with an `Extension` that answers extra methods.
pub fn serve_with<P: Platform + Send + 'static>(
    listener: Listener,
    hub: Arc<Mutex<Hub<P>>>,
    stop: Arc<AtomicBool>,
    ext: Option<Arc<dyn Extension>>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let open = Arc::new(AtomicUsize::new(0));
    // Poll quickly while connections are arriving (a script makes several in a row) and slowly when idle.
    // `Instant` counts from boot on some systems, so a plain subtraction would panic in the first moments after one
    let mut last_accept = Instant::now().checked_sub(BUSY_FOR).unwrap_or_else(Instant::now);
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok(stream) => {
                last_accept = Instant::now();
                if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                    open.fetch_sub(1, Ordering::SeqCst);
                    continue; // over the cap: closed without being served (dropping `stream` hangs up)
                }
                let hub = Arc::clone(&hub);
                let ext = ext.clone();
                let open = Arc::clone(&open);
                std::thread::spawn(move || {
                    let mut conn = ConnState::default();
                    let _ = connection(stream, &hub, &mut conn, ext.as_deref());
                    // however the connection ended, its session (and leases) end with it
                    if let Some(sid) = conn.session.take() {
                        deskhand_core::hold(&hub, deskhand_core::lockhold::path::SESSION).close_session(&sid);
                    }
                    // an approver that is gone can no longer be asked (r4.2 approvals): `ask` fails closed again
                    if let Some(who) = conn.approver.take() {
                        deskhand_core::hold(&hub, deskhand_core::lockhold::path::APPROVALS).detach_approver(&who);
                    }
                    open.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let busy = last_accept.elapsed() < BUSY_FOR;
                std::thread::sleep(Duration::from_millis(if busy { 1 } else { 20 }));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Write one message as a single `write_all` under the connection's lock, so
/// responses and event notifications never interleave mid-line.
fn send(w: &Mutex<Stream>, line: &str) -> io::Result<()> {
    let mut buf = Vec::with_capacity(line.len() + 1);
    buf.extend_from_slice(line.as_bytes());
    buf.push(b'\n');
    w.lock().unwrap_or_else(|p| p.into_inner()).write_all(&buf)
}

fn connection<P: Platform>(stream: Stream, hub: &Mutex<Hub<P>>, conn: &mut ConnState, ext: Option<&dyn Extension>) -> io::Result<()> {
    stream.set_nonblocking(false)?; // accepted sockets may inherit non-blocking
    conn.peer_pid = stream.peer_pid(); // the kernel's word for who is on the other end (zoom and quit_app)
    let writer = Arc::new(Mutex::new(stream.try_clone()?));
    let mut reader = BufReader::new(stream);

    // Forward this connection's events as they arrive. Stops when the queue closes.
    let forwarder = {
        let (queue, w) = (Arc::clone(&conn.events), Arc::clone(&writer));
        std::thread::spawn(move || {
            while !queue.is_closed() {
                let line = match queue.pop(Duration::from_millis(100)) {
                    Some(Item::Event(d)) => event_notification(&d),
                    Some(Item::Overflow(n)) => overflow_notification(n),
                    None => continue,
                };
                if send(&w, &line).is_err() {
                    queue.close();
                }
            }
        })
    };
    let result = request_loop(&mut reader, &writer, hub, conn, ext);
    conn.events.close();
    let _ = forwarder.join();
    result
}

fn request_loop<P: Platform>(
    reader: &mut BufReader<Stream>,
    writer: &Arc<Mutex<Stream>>,
    hub: &Mutex<Hub<P>>,
    conn: &mut ConnState,
    ext: Option<&dyn Extension>,
) -> io::Result<()> {
    loop {
        let buf = match read_bounded_line(reader, MAX_LINE) {
            Ok(Some(b)) => b,
            Ok(None) => return Ok(()),
            Err(LineError::Oversize { .. }) => {
                let r = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"request too large"}}"#;
                send(writer, r)?;
                return Ok(()); // framing is lost after an oversize line; drop the connection
            }
            Err(LineError::Io(e)) => return Err(e),
        };
        let line = match std::str::from_utf8(&buf) {
            Ok(s) => s.trim(),
            Err(e) => {
                let r = serde_json::json!({"jsonrpc":"2.0","id":null,"error":{"code":PARSE_ERROR,"message":format!("parse error: {e}")}}).to_string();
                send(writer, &r)?;
                continue;
            }
        };
        if line.is_empty() {
            continue;
        }
        // `LOCAL_PEERPID` is the last process to operate on the socket, which can have been handed on: ask again for every
        // request, now that this one has been read, and keep the old answer when the kernel gives none (zoom and quit_app)
        conn.peer_pid = fresh_peer(conn.peer_pid, reader.get_ref().peer_pid());
        if let Some(ext) = ext {
            if let Some(reply) = extension_reply(ext, conn, line) {
                send(writer, &reply)?;
                continue;
            }
        }
        // the hub lock is taken inside, and not held while a `tree` read waits for a backend that can read without it (R5.5)
        let reply = handle_line_shared(hub, conn, line);
        if let Some(r) = reply {
            send(writer, &r)?;
        }
    }
}

/// The peer to use for a request: what the kernel names now, else what it named before.
fn fresh_peer(before: Option<u32>, now: Option<u32>) -> Option<u32> { now.or(before) }

/// If `line` is a request for a method the extension handles, answer it (outside the hub lock).
/// `None` means "not ours": carry on with the normal protocol.
fn extension_reply(ext: &dyn Extension, conn: &ConnState, line: &str) -> Option<String> {
    let v: Value = serde_json::from_str(line).ok()?;
    let method = v.get("method")?.as_str()?;
    if !ext.handles(method) {
        return None;
    }
    let id = v.get("id").cloned()?; // a notification gets no answer
    let Some(sid) = conn.session.as_deref() else {
        return Some(app_err(id, ErrorCode::NoSession, "open a session first (session.open)").to_string());
    };
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    Some(match ext.call(sid, method, params) {
        Ok(r) => ok(id, r),
        Err((code, msg)) => app_err(id, code, &msg),
    }.to_string())
}

#[cfg(test)]
mod tests {
    use super::fresh_peer;

    #[test]
    fn the_peer_is_the_one_the_kernel_names_now_and_a_silent_kernel_keeps_the_last() {
        assert_eq!(fresh_peer(Some(1), Some(2)), Some(2));
        assert_eq!(fresh_peer(Some(1), None), Some(1));
        assert_eq!(fresh_peer(None, Some(2)), Some(2));
        assert_eq!(fresh_peer(None, None), None);
    }
}
