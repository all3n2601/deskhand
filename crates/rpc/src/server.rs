use crate::protocol::{app_err, event_notification, handle_line, ok, overflow_notification, ConnState, MAX_LINE};
use deskhand_core::ErrorCode;
use serde_json::Value;
use deskhand_core::{Hub, Item, Platform};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// `$DESKHAND_SOCKET`, else `$XDG_RUNTIME_DIR/deskhand.sock`, else `<tmpdir>/deskhand.sock`.
/// On macOS the tmpdir is private to the user; on shared `/tmp` prefer setting
/// `DESKHAND_SOCKET` (real auth arrives with sessions in M2b).
pub fn default_socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("DESKHAND_SOCKET") {
        return PathBuf::from(p);
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join("deskhand.sock")
}

/// Bind the socket at `path` with mode 0600. Refuses to replace a live daemon
/// or a path that is not a socket; removes a stale socket left by a crash.
pub fn bind(path: &Path) -> io::Result<UnixListener> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if !meta.file_type().is_socket() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} exists and is not a socket", path.display())));
        }
        if UnixStream::connect(path).is_ok() {
            return Err(io::Error::new(io::ErrorKind::AddrInUse, format!("a daemon is already listening on {}", path.display())));
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Methods the daemon does not implement itself but an add-on does (plugins). `call` runs
/// **without** the hub lock held, because a plugin answering a call may call back into the hub.
/// Only reached on a connection that has an open session.
pub trait Extension: Send + Sync {
    fn handles(&self, method: &str) -> bool;
    fn call(&self, session: &str, method: &str, params: Value) -> Result<Value, (ErrorCode, String)>;
}

/// Accept connections until `stop` is set. One thread per connection; the
/// hub is shared behind a mutex, so requests are handled one at a time.
pub fn serve<P: Platform + Send + 'static>(
    listener: UnixListener,
    hub: Arc<Mutex<Hub<P>>>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    serve_with(listener, hub, stop, None)
}

/// Like `serve`, with an `Extension` that answers extra methods.
pub fn serve_with<P: Platform + Send + 'static>(
    listener: UnixListener,
    hub: Arc<Mutex<Hub<P>>>,
    stop: Arc<AtomicBool>,
    ext: Option<Arc<dyn Extension>>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let hub = Arc::clone(&hub);
                let ext = ext.clone();
                std::thread::spawn(move || {
                    let mut conn = ConnState::default();
                    let _ = connection(stream, &hub, &mut conn, ext.as_deref());
                    // however the connection ended, its session (and leases) end with it
                    if let Some(sid) = conn.session.take() {
                        hub.lock().unwrap_or_else(|p| p.into_inner()).close_session(&sid);
                    }
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Write one message as a single `write_all` under the connection's lock, so
/// responses and event notifications never interleave mid-line.
fn send(w: &Mutex<UnixStream>, line: &str) -> io::Result<()> {
    let mut buf = Vec::with_capacity(line.len() + 1);
    buf.extend_from_slice(line.as_bytes());
    buf.push(b'\n');
    w.lock().unwrap_or_else(|p| p.into_inner()).write_all(&buf)
}

fn connection<P: Platform>(stream: UnixStream, hub: &Mutex<Hub<P>>, conn: &mut ConnState, ext: Option<&dyn Extension>) -> io::Result<()> {
    stream.set_nonblocking(false)?; // accepted sockets may inherit non-blocking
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
    reader: &mut BufReader<UnixStream>,
    writer: &Arc<Mutex<UnixStream>>,
    hub: &Mutex<Hub<P>>,
    conn: &mut ConnState,
    ext: Option<&dyn Extension>,
) -> io::Result<()> {
    loop {
        let mut line = String::new();
        let n = reader.take(MAX_LINE as u64 + 1).read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        if line.len() > MAX_LINE {
            let r = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"request too large"}}"#;
            send(writer, r)?;
            return Ok(()); // framing is lost after an oversize line; drop the connection
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(ext) = ext {
            if let Some(reply) = extension_reply(ext, conn, line) {
                send(writer, &reply)?;
                continue;
            }
        }
        let reply = {
            let mut h = hub.lock().unwrap_or_else(|p| p.into_inner());
            handle_line(&mut *h, conn, line)
        };
        if let Some(r) = reply {
            send(writer, &r)?;
        }
    }
}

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
