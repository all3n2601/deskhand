//! The native-messaging host: a relay between the browser (length-prefixed JSON on stdio)
//! and the daemon's bridge socket (one JSON message per line). It holds no state and makes no
//! decisions: policy, leases and auditing all live in the daemon.
use deskhand_rpc::{read_bounded_line, Stream};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;

/// Chrome refuses native-host messages over 1 MiB, and so do we in the other direction.
pub const MAX_MESSAGE: usize = 1 << 20;
/// Messages from the extension can be bigger (page snapshots); cap them so a bug cannot exhaust memory.
pub const MAX_FROM_BROWSER: usize = 16 << 20;

/// Read one native-messaging frame: a 4-byte little-endian length, then that many bytes of JSON.
/// `Ok(None)` at a clean end of input before any byte of the header.
/// Allocates incrementally as bytes actually arrive, so a truncated 4-byte header claiming
/// `MAX_FROM_BROWSER` bytes never reserves 16 MiB up front.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read(&mut len[..1])? {
        0 => return Ok(None),
        _ => r.read_exact(&mut len[1..])?,
    }
    let n = u32::from_le_bytes(len) as usize;
    if n > MAX_FROM_BROWSER {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("message of {n} bytes is over the {MAX_FROM_BROWSER} limit")));
    }
    let mut buf = Vec::with_capacity(n.min(4096));
    r.take(n as u64).read_to_end(&mut buf)?;
    if buf.len() != n {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated native-messaging frame"));
    }
    Ok(Some(buf))
}

/// Read one daemon-to-browser line capped at `MAX_MESSAGE` bytes (audit B5).
/// Returns `Ok(None)` at EOF, or `io::ErrorKind::InvalidData` if the line exceeds `MAX_MESSAGE`.
pub fn read_daemon_line(r: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    read_bounded_line(r, MAX_MESSAGE).map_err(io::Error::from)
}

pub fn write_frame(w: &mut impl Write, body: &[u8]) -> io::Result<()> {
    if body.len() > MAX_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "message is over the 1 MiB native-messaging limit"));
    }
    w.write_all(&(body.len() as u32).to_le_bytes())?;
    w.write_all(body)?;
    w.flush()
}

/// Relay until either side closes. `to_browser` is normally stdout, `from_browser` stdin.
pub fn relay(
    mut from_browser: impl Read + Send + 'static,
    mut to_browser: impl Write + Send + 'static,
    daemon: Stream,
) -> io::Result<()> {
    let mut to_daemon = daemon.try_clone()?;
    let shutdown = daemon.try_clone()?;
    let shutdown_on_daemon_exit = daemon.try_clone()?;

    // daemon -> browser (bounded at MAX_MESSAGE bytes, audit B5)
    let t = std::thread::spawn(move || {
        let mut reader = BufReader::new(daemon);
        while let Ok(Some(line)) = read_daemon_line(&mut reader) {
            if write_frame(&mut to_browser, &line).is_err() {
                break;
            }
        }
        // Shut down both directions so the daemon peer sees the disconnect right away even if
        // the browser->daemon thread is still waiting on browser stdin.
        let _ = shutdown_on_daemon_exit.shutdown(std::net::Shutdown::Both);
    });

    // browser -> daemon
    let result = (|| {
        while let Some(frame) = read_frame(&mut from_browser)? {
            // one message per line, so reject anything that is not a single JSON value on one line
            if serde_json::from_slice::<serde_json::Value>(&frame).is_err() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "browser sent something that is not JSON"));
            }
            let mut line = frame;
            line.retain(|b| *b != b'\n' && *b != b'\r');
            line.push(b'\n');
            to_daemon.write_all(&line)?;
        }
        Ok(())
    })();
    let _ = shutdown.shutdown(std::net::Shutdown::Both);
    let _ = t.join();
    result
}

/// Connect to the daemon's bridge, retrying briefly so a browser started at the same time as the daemon works.
pub fn connect(path: &Path, tries: u32) -> io::Result<Stream> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no attempts");
    for i in 0..tries {
        match Stream::connect(path) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
        if i + 1 < tries {
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
    Err(last)
}

/// [`connect`], then prove to the daemon that this is a host of its own user: the first line sent is the session
/// secret, read from the `0600` file the daemon wrote next to its socket (see `peer`). The secret is read after the
/// connection is made, so it is the one of the daemon that was reached. An unreadable, unsafe or missing secret is an
/// error: the host does not fall back to an unauthenticated connection (the daemon would refuse it anyway).
pub fn connect_authenticated(path: &Path, tries: u32) -> io::Result<Stream> {
    let mut stream = connect(path, tries)?;
    let secret = crate::peer::read_token(&crate::peer::token_path(path))?;
    stream.write_all(crate::peer::auth_line(&secret).as_bytes())?;
    stream.flush()?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn frames_round_trip() {
        let mut buf = vec![];
        write_frame(&mut buf, br#"{"a":1}"#).unwrap();
        write_frame(&mut buf, br#"{"b":2}"#).unwrap();
        assert_eq!(&buf[..4], &7u32.to_le_bytes());
        let mut c = Cursor::new(buf);
        assert_eq!(read_frame(&mut c).unwrap().unwrap(), br#"{"a":1}"#);
        assert_eq!(read_frame(&mut c).unwrap().unwrap(), br#"{"b":2}"#);
        assert!(read_frame(&mut c).unwrap().is_none(), "clean EOF");
    }

    #[test]
    fn truncated_and_oversize_frames_are_errors() {
        let mut c = Cursor::new(vec![9, 0, 0, 0, b'{']);
        assert!(read_frame(&mut c).is_err());
        let mut c = Cursor::new(u32::MAX.to_le_bytes().to_vec());
        assert!(read_frame(&mut c).is_err());
        assert!(write_frame(&mut vec![], &vec![b'x'; MAX_MESSAGE + 1]).is_err());
    }

    /// A `Read` fed from a channel, so a test controls when the "browser" sends and when it closes.
    struct ChanReader { rx: std::sync::mpsc::Receiver<Vec<u8>>, buf: Vec<u8> }
    impl Read for ChanReader {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.buf.is_empty() {
                match self.rx.recv() { Ok(b) => self.buf = b, Err(_) => return Ok(0) } // sender dropped = EOF
            }
            let n = out.len().min(self.buf.len());
            out[..n].copy_from_slice(&self.buf[..n]);
            self.buf.drain(..n);
            Ok(n)
        }
    }

    struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl Write for Sink {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> { self.0.lock().unwrap().extend_from_slice(b); Ok(b.len()) }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }

    #[test]
    fn relay_translates_framing_both_ways() {
        let (daemon_end, host_end) = Stream::pair().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let out = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let h = std::thread::spawn({
            let sink = Sink(out.clone());
            move || relay(ChanReader { rx, buf: vec![] }, sink, host_end)
        });
        let mut daemon_w = daemon_end.try_clone().unwrap();
        let mut lines = BufReader::new(daemon_end).lines();

        // browser -> daemon: each frame becomes exactly one line, even with newlines inside
        let mut f = vec![];
        write_frame(&mut f, br#"{"type":"hello","browser":"chrome"}"#).unwrap();
        tx.send(f).unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), r#"{"type":"hello","browser":"chrome"}"#);
        let mut f = vec![];
        write_frame(&mut f, b"{\"type\":\n\"event\"}").unwrap();
        tx.send(f).unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), r#"{"type":"event"}"#);

        // daemon -> browser: a line becomes a frame
        daemon_w.write_all(b"{\"id\":1,\"cmd\":\"tabs\"}\n").unwrap();
        let t0 = std::time::Instant::now();
        let got = loop {
            let g = out.lock().unwrap().clone();
            if !g.is_empty() { break g; }
            assert!(t0.elapsed().as_secs() < 3, "the command never reached the browser side");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(read_frame(&mut Cursor::new(got)).unwrap().unwrap(), br#"{"id":1,"cmd":"tabs"}"#);

        drop(tx); // the browser closes: the relay ends cleanly
        h.join().unwrap().unwrap();
    }

    #[test]
    fn relay_rejects_a_browser_that_sends_non_json() {
        let (_daemon_end, host_end) = Stream::pair().unwrap();
        let mut bad = vec![];
        write_frame(&mut bad, b"not json").unwrap();
        assert!(relay(Cursor::new(bad), io::sink(), host_end).is_err());
    }
}
