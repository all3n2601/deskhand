use crate::protocol::{handle_line, ConnState, MAX_LINE};
use deskhand_core::{Hub, Platform};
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

/// Accept connections until `stop` is set. One thread per connection; the
/// hub is shared behind a mutex, so requests are handled one at a time.
pub fn serve<P: Platform + Send + 'static>(
    listener: UnixListener,
    hub: Arc<Mutex<Hub<P>>>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let hub = Arc::clone(&hub);
                std::thread::spawn(move || {
                    let mut conn = ConnState::default();
                    let _ = connection(stream, &hub, &mut conn);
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

fn connection<P: Platform>(stream: UnixStream, hub: &Mutex<Hub<P>>, conn: &mut ConnState) -> io::Result<()> {
    stream.set_nonblocking(false)?; // accepted sockets may inherit non-blocking
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        let n = (&mut reader).take(MAX_LINE as u64 + 1).read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        if line.len() > MAX_LINE {
            let r = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"request too large"}}"#;
            writeln!(writer, "{r}")?;
            return Ok(()); // framing is lost after an oversize line; drop the connection
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let reply = {
            let mut h = hub.lock().unwrap_or_else(|p| p.into_inner());
            handle_line(&mut *h, conn, line)
        };
        if let Some(r) = reply {
            writeln!(writer, "{r}")?;
        }
    }
}
