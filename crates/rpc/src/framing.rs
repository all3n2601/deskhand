//! Bounded line reading shared by every line-framed protocol (daemon RPC, browser bridge,
//! native-messaging host, MCP stdio, and the audit-log reader).
use std::fmt;
use std::io::{self, BufRead, Read};

/// Why reading a bounded line failed.
#[derive(Debug)]
pub enum LineError {
    /// More than `max` payload bytes arrived before `\n` (or EOF).
    /// Stream framing is lost: callers must close the stream or stop reading.
    Oversize { max: usize },
    /// Underlying I/O error.
    Io(io::Error),
}

impl fmt::Display for LineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Oversize { max } => write!(f, "line exceeds {max} byte limit"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Oversize { .. } => None,
            Self::Io(e) => Some(e),
        }
    }
}

impl From<io::Error> for LineError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<LineError> for io::Error {
    fn from(e: LineError) -> Self {
        match e {
            LineError::Oversize { max } => {
                io::Error::new(io::ErrorKind::InvalidData, format!("line exceeds {max} byte limit"))
            }
            LineError::Io(e) => e,
        }
    }
}

/// Read one `\n`-terminated line of at most `max` payload bytes (the trailing `\n` is stripped
/// and does not count toward `max`).
///
/// Returns `Ok(None)` on clean EOF before any byte is read. Never reads or allocates more than
/// `max + 1` bytes. A final line without a trailing `\n` is returned if its length is `<= max`.
pub fn read_bounded_line(r: &mut impl BufRead, max: usize) -> Result<Option<Vec<u8>>, LineError> {
    read_bounded_inner(r, max).map(|o| o.map(|(buf, _)| buf))
}

/// Like [`read_bounded_line`], but also reports whether a terminating `\n` was present.
/// Use this during handshakes (such as bridge auth/hello) where a truncated line at EOF must be
/// rejected instead of parsed.
pub fn read_bounded_line_with_terminator(
    r: &mut impl BufRead,
    max: usize,
) -> Result<Option<(Vec<u8>, bool)>, LineError> {
    read_bounded_inner(r, max)
}

/// Skip input up to and including the next `\n` (or EOF), holding no more than the reader's buffer in
/// memory. Use it after [`LineError::Oversize`] to resynchronise a protocol whose messages cannot contain
/// a raw newline (JSON-RPC over stdio): the rest of the oversize message is dropped, never parsed as a
/// new one. Gives up with `InvalidData` after `max_skip` bytes without a newline, so an endless line
/// cannot keep the loop busy for ever. Returns the number of bytes skipped.
pub fn discard_line(r: &mut impl BufRead, max_skip: u64) -> io::Result<u64> {
    let mut skipped = 0u64;
    loop {
        let chunk = match r.fill_buf() {
            Ok(c) => c,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok(skipped);
        }
        if let Some(i) = chunk.iter().position(|&b| b == b'\n') {
            r.consume(i + 1);
            return Ok(skipped + i as u64 + 1);
        }
        let n = chunk.len();
        r.consume(n);
        skipped += n as u64;
        if skipped > max_skip {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("line exceeds {max_skip} bytes without a newline")));
        }
    }
}

fn read_bounded_inner(
    r: &mut impl BufRead,
    max: usize,
) -> Result<Option<(Vec<u8>, bool)>, LineError> {
    let limit = (max as u64).saturating_add(1);
    let mut buf = Vec::new();
    let n = r.take(limit).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
        return Ok(Some((buf, true)));
    }
    if buf.len() > max {
        return Err(LineError::Oversize { max });
    }
    Ok(Some((buf, false)))
}
