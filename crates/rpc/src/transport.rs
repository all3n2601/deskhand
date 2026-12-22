//! Local socket for the daemon and the browser bridge.
//!
//! Unix keeps a `0600` filesystem socket, created that way: `bind` runs under `umask(0o177)`, so the socket
//! never exists with wider permissions. Windows uses the same path as an `AF_UNIX` socket and replaces the
//! inherited ACL with one that names only the current user. Windows has no way to hand `bind()` a security
//! descriptor (the socket file is made by the AFD driver with the parent directory's inherited ACL), so the
//! ACL goes on right after `bind()`; the per-user `%TEMP%` default directory is what keeps that window closed.
//! Callers still pass a filesystem path (`DESKHAND_SOCKET`, the runtime dir, ...).
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};

pub struct Listener {
    inner: imp::Listener,
}

pub struct Stream {
    inner: imp::Stream,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Listener")
    }
}

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Stream")
    }
}

impl Listener {
    pub fn accept(&self) -> io::Result<Stream> {
        self.inner.accept().map(|inner| Stream { inner })
    }

    pub fn set_nonblocking(&self, yes: bool) -> io::Result<()> {
        self.inner.set_nonblocking(yes)
    }
}

impl Stream {
    pub fn connect(path: &Path) -> io::Result<Self> {
        check_path(path)?;
        check_connect_parent(path)?;
        imp::Stream::connect(path).map(|inner| Self { inner })
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        self.inner.try_clone().map(|inner| Self { inner })
    }

    /// The process on the other end of the socket, as the kernel says (macOS: `LOCAL_PEERPID`). `None` where the platform
    /// cannot say; never a number the peer chose.
    pub fn peer_pid(&self) -> Option<u32> {
        self.inner.peer_pid()
    }

    pub fn set_nonblocking(&self, yes: bool) -> io::Result<()> {
        self.inner.set_nonblocking(yes)
    }

    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        self.inner.shutdown(how)
    }

    /// Two already-connected ends, for tests that have no filesystem socket.
    pub fn pair() -> io::Result<(Self, Self)> {
        let (a, b) = imp::pair()?;
        Ok((Self { inner: a }, Self { inner: b }))
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl Read for &Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for &Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Bind `path` for a daemon. Refuses to replace a live listener or a path that is
/// not a socket; removes a stale socket left by a crash, but only one that is a real
/// socket (never a symlink) owned by the current user. The result is private to the
/// current user (mode `0600` from the moment it exists, or a user-only ACL on Windows).
/// When `path` sits in the per-user fallback directory (see [`default_runtime_dir`]) that
/// directory is created `0700` or, if it exists, verified; a wrong owner or mode is an error.
pub fn bind(path: &Path) -> io::Result<Listener> {
    check_path(path)?;
    prepare_parent(path)?;
    imp::clear_stale(path)?;
    imp::bind_private(path).map(|inner| Listener { inner })
}

/// Where a socket goes when the caller gave no path: `$XDG_RUNTIME_DIR` (systemd makes it `0700`
/// and user-owned); else, on macOS, `$TMPDIR` (the OS makes it user-private); else a per-user directory
/// `<tmp>/deskhand-<uid>` that [`bind`] creates `0700` and that [`Stream::connect`] verifies. Never the bare
/// shared temp dir, where another user could pre-bind the predictable name.
pub fn default_runtime_dir() -> PathBuf {
    runtime_dir_from(std::env::var_os("XDG_RUNTIME_DIR"), std::env::var_os("TMPDIR"))
}

fn runtime_dir_from(xdg: Option<OsString>, tmpdir: Option<OsString>) -> PathBuf {
    if let Some(x) = xdg.filter(|x| !x.is_empty()) {
        return PathBuf::from(x);
    }
    if cfg!(target_os = "macos") && tmpdir.is_some_and(|t| !t.is_empty()) {
        return std::env::temp_dir();
    }
    imp::fallback_dir().unwrap_or_else(std::env::temp_dir)
}

/// Create the per-user fallback directory (`0700`) or verify it, when `path` lives directly in it.
fn prepare_parent(path: &Path) -> io::Result<()> {
    if let (Some(fallback), Some(parent)) = (imp::fallback_dir(), path.parent()) {
        if parent == fallback {
            imp::ensure_private_dir(&fallback)?;
        }
    }
    Ok(())
}

/// Before connecting, verify the per-user fallback directory the socket lives in (owner, mode, not a
/// symlink): an attacker may have created `<tmp>/deskhand-<uid>` first. Fails closed; a missing directory is
/// left to `connect` to report.
fn check_connect_parent(path: &Path) -> io::Result<()> {
    verify_parent_in(path, imp::fallback_dir())
}

fn verify_parent_in(path: &Path, fallback: Option<PathBuf>) -> io::Result<()> {
    if let (Some(fallback), Some(parent)) = (fallback, path.parent()) {
        if parent == fallback {
            return imp::verify_private_dir(&fallback);
        }
    }
    Ok(())
}

/// Restrict `path` to the current user. `unix_mode` is the mode on Unix (`0o600` for a
/// file or socket, `0o700` for a directory). On Windows the ACL grants only that user,
/// with inheritance from the parent removed.
pub(crate) fn make_private(path: &Path, unix_mode: u32) -> io::Result<()> {
    imp::make_private(path, unix_mode)
}

/// True when the current user is the only principal granted access.
pub fn is_owner_only(path: &Path) -> bool {
    imp::is_owner_only(path)
}

fn check_path(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let text = path.to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "socket path is not UTF-8")
        })?;
        // `sockaddr_un::sun_path` is 108 bytes and must hold a trailing NUL.
        if text.len() >= 108 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "socket path is {} bytes; Windows AF_UNIX allows at most 107. Set DESKHAND_SOCKET to a shorter path",
                    text.len()
                ),
            ));
        }
    }
    let _ = path;
    Ok(())
}

#[cfg(unix)]
mod imp {
    use std::io::{self, Read, Write};
    use std::net::Shutdown;
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    pub struct Listener(UnixListener);
    pub struct Stream(UnixStream);

    impl Listener {
        pub fn accept(&self) -> io::Result<Stream> {
            self.0.accept().map(|(s, _)| Stream(s))
        }
        pub fn set_nonblocking(&self, yes: bool) -> io::Result<()> {
            self.0.set_nonblocking(yes)
        }
    }

    impl Stream {
        pub fn connect(path: &Path) -> io::Result<Self> {
            UnixStream::connect(path).map(Stream)
        }
        pub fn try_clone(&self) -> io::Result<Self> {
            self.0.try_clone().map(Stream)
        }
        /// `getsockopt(SOL_LOCAL, LOCAL_PEERPID)`: the kernel's record of which process connected this socket.
        #[cfg(target_os = "macos")]
        pub fn peer_pid(&self) -> Option<u32> {
            use std::os::fd::AsRawFd;
            use std::ffi::{c_int, c_void};
            extern "C" { fn getsockopt(fd: c_int, level: c_int, name: c_int, value: *mut c_void, len: *mut u32) -> c_int; }
            const SOL_LOCAL: c_int = 0;
            const LOCAL_PEERPID: c_int = 2;
            let mut pid: c_int = 0;
            let mut len = std::mem::size_of::<c_int>() as u32;
            // SAFETY: the call writes at most `len` bytes into `pid`, which is that big.
            let rc = unsafe { getsockopt(self.0.as_raw_fd(), SOL_LOCAL, LOCAL_PEERPID, (&mut pid as *mut c_int).cast(), &mut len) };
            (rc == 0 && pid > 0).then_some(pid as u32)
        }
        #[cfg(not(target_os = "macos"))]
        pub fn peer_pid(&self) -> Option<u32> { None }
        pub fn set_nonblocking(&self, yes: bool) -> io::Result<()> {
            self.0.set_nonblocking(yes)
        }
        pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
            self.0.shutdown(how)
        }
        pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
            (&self.0).read(buf)
        }
        pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
            (&self.0).write(buf)
        }
        pub fn flush(&self) -> io::Result<()> {
            (&self.0).flush()
        }
    }

    pub fn pair() -> io::Result<(Stream, Stream)> {
        let (a, b) = UnixStream::pair()?;
        Ok((Stream(a), Stream(b)))
    }

    /// `umask` is per process, so two umask-narrowed binds must not interleave their save/restore.
    pub(super) static UMASK: Mutex<()> = Mutex::new(());

    pub fn euid() -> u32 {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() }
    }

    /// Bind so that the socket is `0600` from the instant it exists, never reachable by anyone else.
    ///
    /// Normally: make a private staging directory (`0700`) next to `path`, bind inside it (nobody else can
    /// reach into it, whatever mode the socket is born with), `chmod 0600` the socket there, then `rename` it onto
    /// `path` and remove the staging directory. A bound socket keeps working across a rename, and nothing in the
    /// process-wide `umask` is touched, so threads creating files and directories at the same moment are unaffected.
    ///
    /// When the staging path would not fit in `sun_path` (long paths), fall back to `bind` under
    /// `umask(0o177)`, which gives the same guarantee but narrows the umask of every thread for that instant.
    pub fn bind_raw(path: &Path) -> io::Result<Listener> {
        let (Some(parent), Some(_)) = (path.parent(), path.file_name()) else { return bind_umask(path) };
        let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let stage = parent.join(format!(".dh-bind-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let staged = stage.join("s");
        if staged.as_os_str().len() >= sun_path_len() {
            return bind_umask(path);
        }
        std::fs::DirBuilder::new().mode(0o700).create(&stage)?;
        let result = (|| {
            // mkdir's mode is only ever narrowed by a umask: confirm it is ours and closed to everyone else
            let md = std::fs::symlink_metadata(&stage)?;
            if !md.is_dir() || md.uid() != euid() || md.mode() & 0o077 != 0 {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{} is not a private directory", stage.display())));
            }
            let listener = UnixListener::bind(&staged)?;
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600))?;
            std::fs::rename(&staged, path)?;
            Ok(Listener(listener))
        })();
        // the staged name is gone after a successful rename; on failure remove what we made, only inside our own directory
        let _ = std::fs::remove_file(&staged);
        let _ = std::fs::remove_dir(&stage);
        result
    }

    /// Room in `sockaddr_un::sun_path`, with its trailing NUL.
    fn sun_path_len() -> usize {
        // SAFETY: an all-zero sockaddr_un is valid; only the array length is read.
        unsafe { std::mem::zeroed::<libc::sockaddr_un>() }.sun_path.len()
    }

    /// `bind()` with `umask(0o177)`, so the socket file is created `0600`. Any file another thread creates in this
    /// window is also made owner-only: the safe direction, but a directory would come out `0600` and unusable.
    pub(super) fn bind_umask(path: &Path) -> io::Result<Listener> {
        let _guard = UMASK.lock().unwrap_or_else(|p| p.into_inner());
        // SAFETY: umask has no preconditions and cannot fail.
        let old = unsafe { libc::umask(0o177) };
        let bound = UnixListener::bind(path);
        unsafe { libc::umask(old) };
        bound.map(Listener)
    }

    /// Bind, then check what was created (by `lstat`, so nothing is followed): a socket, ours, `0600`.
    pub fn bind_private(path: &Path) -> io::Result<Listener> {
        let listener = bind_raw(path)?;
        let md = std::fs::symlink_metadata(path)?;
        let euid = euid();
        let bad = if !md.file_type().is_socket() || md.uid() != euid {
            Some("is no longer the socket this process created".to_string())
        } else if md.mode() & 0o777 != 0o600 {
            Some(format!("was created with mode {:o}, not 0600", md.mode() & 0o777))
        } else {
            None
        };
        if let Some(why) = bad {
            drop(listener);
            // only ever remove what is verifiably our own socket
            if md.file_type().is_socket() && md.uid() == euid {
                let _ = std::fs::remove_file(path);
            }
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{} {why}", path.display())));
        }
        Ok(listener)
    }

    /// Whether the entry found at a socket path may be cleaned up as a stale socket. `md` is from
    /// `symlink_metadata`, so a symlink is seen as a symlink. Nothing that is not a socket of ours is
    /// ever removed.
    pub(super) fn check_removable_socket(path: &Path, md: &std::fs::Metadata, euid: u32) -> io::Result<()> {
        use io::ErrorKind::{AlreadyExists, PermissionDenied};
        let ft = md.file_type();
        if ft.is_symlink() {
            return Err(io::Error::new(PermissionDenied, format!("{} is a symbolic link; refusing to follow or remove it", path.display())));
        }
        if !ft.is_socket() {
            return Err(io::Error::new(AlreadyExists, format!("{} exists and is not a socket", path.display())));
        }
        if md.uid() != euid {
            return Err(io::Error::new(
                PermissionDenied,
                format!("{} is a socket owned by uid {}, not by this user (uid {euid}); refusing to remove it", path.display(), md.uid()),
            ));
        }
        Ok(())
    }

    /// Remove a stale socket left by a crash. Looks with `lstat`; removes only a socket of this user's that
    /// nobody is listening on; and re-checks that it is the same file immediately before the `unlink`.
    pub fn clear_stale(path: &Path) -> io::Result<()> {
        let first = match std::fs::symlink_metadata(path) {
            Ok(md) => md,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        check_removable_socket(path, &first, euid())?;
        if Stream::connect(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("a daemon is already listening on {}", path.display()),
            ));
        }
        let now = match std::fs::symlink_metadata(path) {
            Ok(md) => md,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        if now.dev() != first.dev() || now.ino() != first.ino() || !now.file_type().is_socket() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} changed while it was being checked; refusing to remove it", path.display()),
            ));
        }
        std::fs::remove_file(path)
    }

    /// `<tmp>/deskhand-<uid>`: the directory a socket goes in when neither `$XDG_RUNTIME_DIR` nor a
    /// user-private `$TMPDIR` exists.
    pub fn fallback_dir() -> Option<PathBuf> {
        Some(std::env::temp_dir().join(format!("deskhand-{}", euid())))
    }

    /// A directory that may hold the socket: a real directory (not a symlink), owned by `euid`, mode `0700`.
    pub(super) fn check_private_dir(dir: &Path, md: &std::fs::Metadata, euid: u32) -> io::Result<()> {
        use io::ErrorKind::{AlreadyExists, PermissionDenied};
        if md.file_type().is_symlink() {
            return Err(io::Error::new(PermissionDenied, format!("{} is a symbolic link; refusing to use it for the deskhand socket", dir.display())));
        }
        if !md.is_dir() {
            return Err(io::Error::new(AlreadyExists, format!("{} exists and is not a directory", dir.display())));
        }
        if md.uid() != euid {
            return Err(io::Error::new(
                PermissionDenied,
                format!("{} is owned by uid {}, not by this user (uid {euid}); refusing to use it for the deskhand socket. Set DESKHAND_SOCKET / DESKHAND_BRIDGE to a private path", dir.display(), md.uid()),
            ));
        }
        if md.mode() & 0o777 != 0o700 {
            return Err(io::Error::new(
                PermissionDenied,
                format!("{} has mode {:o}, not 0700; refusing to use it for the deskhand socket (chmod 700 it, or set DESKHAND_SOCKET / DESKHAND_BRIDGE)", dir.display(), md.mode() & 0o777),
            ));
        }
        Ok(())
    }

    pub fn verify_private_dir(dir: &Path) -> io::Result<()> {
        match std::fs::symlink_metadata(dir) {
            Ok(md) => check_private_dir(dir, &md, euid()),
            // nothing there yet: let the connect report that the daemon is not running
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Create `dir` with mode `0700`, or verify the one that is there. Looks with `lstat` and re-checks after
    /// creating, so a directory someone else made first is refused, never adopted.
    pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
        match std::fs::symlink_metadata(dir) {
            Ok(md) => check_private_dir(dir, &md, euid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // a umask can only narrow the 0700 asked for here; the check below fails closed if it narrowed it
                let made = std::fs::DirBuilder::new().mode(0o700).create(dir);
                match made {
                    Ok(()) => {}
                    // lost a race with another creator: judge what is there, not who made it
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
                let md = std::fs::symlink_metadata(dir)?;
                check_private_dir(dir, &md, euid())
            }
            Err(e) => Err(e),
        }
    }

    pub fn make_private(path: &Path, unix_mode: u32) -> io::Result<()> {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(unix_mode))
    }

    pub fn is_owner_only(path: &Path) -> bool {
        std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o777 == 0o600)
            .unwrap_or(false)
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::net::Shutdown;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, Once};
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, INVALID_HANDLE_VALUE, WIN32_ERROR};
    use windows_sys::Win32::Networking::WinSock::{
        accept, bind as win_bind, closesocket, connect as win_connect, ioctlsocket, listen, recv, send, shutdown,
        socket as win_socket, WSADuplicateSocketW, WSAGetLastError, WSAPoll, WSASocketW, WSAStartup, AF_UNIX, FIONBIO,
        INVALID_SOCKET, POLLERR, POLLHUP, POLLIN, POLLNVAL, SD_BOTH, SOCKADDR, SOCKADDR_UN, SOCKET, SOCK_STREAM,
        SOCKET_ERROR, WSA_FLAG_OVERLAPPED, WSADATA, WSAPOLLFD, WSAPROTOCOL_INFOW,
    };
    use windows_sys::Win32::Security::Authorization::{
        GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W, GRANT_ACCESS,
        NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{
        CopySid, EqualSid, GetAce, GetAclInformation, GetLengthSid, GetTokenInformation,
        ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation, DACL_SECURITY_INFORMATION,
        NO_INHERITANCE, PROTECTED_DACL_SECURITY_INFORMATION, PSID, TOKEN_USER, TokenUser,
        TOKEN_QUERY,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandleEx, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileAttributeTagInfo, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken};
    use windows_sys::core::{PSTR, PWSTR};

    /// `IO_REPARSE_TAG_AF_UNIX` from the Windows headers.
    const IO_REPARSE_TAG_AF_UNIX: u32 = 0x8000_0023;
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

    struct Owned(SOCKET);

    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe { closesocket(self.0) };
        }
    }

    pub struct Listener {
        sock: Owned,
    }

    /// Every handle created by `try_clone` for one connection end.
    ///
    /// Windows AF_UNIX `shutdown` does not cancel a `recv` that has already completed
    /// once, so `read` waits in `WSAPoll` and also watches `closed`.
    struct Handles {
        sockets: Mutex<Vec<SOCKET>>,
        closed: AtomicBool,
    }

    struct Conn {
        sock: SOCKET,
        peers: Arc<Handles>,
    }

    impl Drop for Conn {
        fn drop(&mut self) {
            if let Ok(mut guard) = self.peers.sockets.lock() {
                guard.retain(|sock| *sock != self.sock);
            }
            unsafe { closesocket(self.sock) };
        }
    }

    pub struct Stream {
        sock: Arc<Conn>,
    }

    impl Stream {
        pub fn peer_pid(&self) -> Option<u32> { None }

        fn from_socket(sock: SOCKET) -> Self {
            let peers = Arc::new(Handles { sockets: Mutex::new(vec![sock]), closed: AtomicBool::new(false) });
            Self { sock: Arc::new(Conn { sock, peers }) }
        }
    }

    fn startup() -> io::Result<()> {
        static ONCE: Once = Once::new();
        static FAILED: AtomicBool = AtomicBool::new(false);
        ONCE.call_once(|| {
            let mut data = unsafe { std::mem::zeroed::<WSADATA>() };
            let rc = unsafe { WSAStartup(0x0202, &mut data) };
            if rc != 0 {
                FAILED.store(true, Ordering::Relaxed);
            }
        });
        if FAILED.load(Ordering::Relaxed) {
            Err(io::Error::other("WSAStartup failed"))
        } else {
            Ok(())
        }
    }

    fn last_error() -> io::Error {
        let code = unsafe { WSAGetLastError() };
        let err = io::Error::from_raw_os_error(code);
        // `WSAEWOULDBLOCK`. The accept loop treats this as "try again".
        if code == 10035 && err.kind() != io::ErrorKind::WouldBlock {
            io::Error::new(io::ErrorKind::WouldBlock, err)
        } else {
            err
        }
    }

    fn addr(path: &Path) -> io::Result<SOCKADDR_UN> {
        let text = path.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "socket path is not UTF-8"))?;
        let bytes = text.as_bytes();
        let mut addr: SOCKADDR_UN = unsafe { std::mem::zeroed() };
        addr.sun_family = AF_UNIX;
        for (i, b) in bytes.iter().enumerate() {
            addr.sun_path[i] = *b as i8;
        }
        Ok(addr)
    }

    fn new_socket() -> io::Result<Owned> {
        startup()?;
        let s = unsafe { win_socket(AF_UNIX as i32, SOCK_STREAM, 0) };
        if s == INVALID_SOCKET {
            return Err(last_error());
        }
        Ok(Owned(s))
    }

    impl Listener {
        pub fn accept(&self) -> io::Result<Stream> {
            let mut storage: SOCKADDR_UN = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<SOCKADDR_UN>() as i32;
            let s = unsafe { accept(self.sock.0, &mut storage as *mut SOCKADDR_UN as *mut SOCKADDR, &mut len) };
            if s == INVALID_SOCKET {
                return Err(last_error());
            }
            Ok(Stream::from_socket(s))
        }

        pub fn set_nonblocking(&self, yes: bool) -> io::Result<()> {
            set_nonblocking(self.sock.0, yes)
        }
    }

    impl Stream {
        pub fn connect(path: &Path) -> io::Result<Self> {
            let sock = new_socket()?;
            let addr = addr(path)?;
            let rc = unsafe {
                win_connect(sock.0, &addr as *const SOCKADDR_UN as *const SOCKADDR, std::mem::size_of::<SOCKADDR_UN>() as i32)
            };
            if rc == SOCKET_ERROR {
                return Err(last_error());
            }
            let raw = sock.0;
            std::mem::forget(sock);
            Ok(Self::from_socket(raw))
        }

        pub fn try_clone(&self) -> io::Result<Self> {
            // A second handle. Winsock will not send on a SOCKET that is already blocked
            // in recv on that same handle, and the bridge relay reads on one thread while
            // it writes on another. The new handle joins `peers` so `shutdown` on any
            // clone also shuts down the one blocked in `recv` (what `Client`'s Drop needs).
            let sock = duplicate_socket(self.sock.sock)?;
            self.sock.peers.sockets.lock().unwrap_or_else(|p| p.into_inner()).push(sock);
            let peers = Arc::clone(&self.sock.peers);
            Ok(Self { sock: Arc::new(Conn { sock, peers }) })
        }

        pub fn set_nonblocking(&self, yes: bool) -> io::Result<()> {
            set_nonblocking(self.sock.sock, yes)
        }

        pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
            let how = match how {
                Shutdown::Read => 0,
                Shutdown::Write => 1,
                Shutdown::Both => SD_BOTH,
            };
            self.sock.peers.closed.store(true, Ordering::SeqCst);
            let sockets = self.sock.peers.sockets.lock().unwrap_or_else(|p| p.into_inner()).clone();
            let mut first_error = None;
            let mut any_ok = false;
            for sock in sockets {
                if unsafe { shutdown(sock, how) } == SOCKET_ERROR {
                    if first_error.is_none() {
                        first_error = Some(last_error());
                    }
                } else {
                    any_ok = true;
                }
            }
            if any_ok {
                Ok(())
            } else {
                Err(first_error.unwrap_or_else(|| io::Error::other("socket is already closed")))
            }
        }

        pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            loop {
                if self.sock.peers.closed.load(Ordering::SeqCst) {
                    let _ = set_nonblocking(self.sock.sock, true);
                    return match recv_once(self.sock.sock, buf) {
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
                        other => other,
                    };
                }
                if wait_readable(self.sock.sock, 50)? {
                    return recv_once(self.sock.sock, buf);
                }
            }
        }

        pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let len = buf.len().min(i32::MAX as usize) as i32;
            let n = unsafe { send(self.sock.sock, buf.as_ptr(), len, 0) };
            if n == SOCKET_ERROR {
                Err(last_error())
            } else {
                Ok(n as usize)
            }
        }

        pub fn flush(&self) -> io::Result<()> {
            Ok(())
        }
    }

    fn duplicate_socket(sock: SOCKET) -> io::Result<SOCKET> {
        unsafe {
            let mut info: WSAPROTOCOL_INFOW = std::mem::zeroed();
            if WSADuplicateSocketW(sock, GetCurrentProcessId(), &mut info) == SOCKET_ERROR {
                return Err(last_error());
            }
            let duplicated = WSASocketW(
                info.iAddressFamily,
                info.iSocketType,
                info.iProtocol,
                &info,
                0,
                WSA_FLAG_OVERLAPPED,
            );
            if duplicated == INVALID_SOCKET {
                Err(last_error())
            } else {
                Ok(duplicated)
            }
        }
    }

    fn recv_once(sock: SOCKET, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(i32::MAX as usize) as i32;
        let n = unsafe { recv(sock, buf.as_mut_ptr() as PSTR, len, 0) };
        if n == SOCKET_ERROR {
            Err(last_error())
        } else {
            Ok(n as usize)
        }
    }

    /// `Ok(true)` when a read would not block, `Ok(false)` on timeout.
    fn wait_readable(sock: SOCKET, timeout_ms: i32) -> io::Result<bool> {
        let mut fd = WSAPOLLFD { fd: sock, events: POLLIN, revents: 0 };
        let rc = unsafe { WSAPoll(&mut fd, 1, timeout_ms) };
        if rc == SOCKET_ERROR {
            return Err(last_error());
        }
        if rc == 0 {
            return Ok(false);
        }
        Ok(fd.revents & (POLLIN | POLLERR | POLLHUP | POLLNVAL) != 0)
    }

    fn set_nonblocking(sock: SOCKET, yes: bool) -> io::Result<()> {
        let mut nb = u32::from(yes);
        if unsafe { ioctlsocket(sock, FIONBIO, &mut nb) } == SOCKET_ERROR {
            Err(last_error())
        } else {
            Ok(())
        }
    }

    pub fn pair() -> io::Result<(Stream, Stream)> {
        use std::sync::atomic::AtomicU64;
        static N: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "dh-pair-{}-{}.sock",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        let listener = super::bind(&path)?;
        listener.set_nonblocking(true)?;
        // `connect` can block until `accept`, so it runs on another thread. The accept
        // loop stops if that connect fails, instead of waiting forever.
        let path_for_client = path.clone();
        let connecting = std::thread::spawn(move || Stream::connect(&path_for_client));
        let started = std::time::Instant::now();
        let server = loop {
            match listener.inner.accept() {
                Ok(stream) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if connecting.is_finished() {
                        let err = match connecting.join() {
                            Ok(Err(e)) => e,
                            Ok(Ok(_)) => io::Error::other("connect returned before accept"),
                            Err(_) => io::Error::other("connect thread panicked"),
                        };
                        drop(listener);
                        let _ = std::fs::remove_file(&path);
                        return Err(err);
                    }
                    if started.elapsed() > std::time::Duration::from_secs(2) {
                        drop(listener);
                        let _ = std::fs::remove_file(&path);
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "AF_UNIX pair timed out"));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => {
                    drop(listener);
                    let _ = std::fs::remove_file(&path);
                    let _ = connecting.join();
                    return Err(e);
                }
            }
        };
        // The accepted socket inherited nonblocking from the listener on some stacks.
        server.set_nonblocking(false)?;
        let client = connecting.join().map_err(|_| io::Error::other("connect thread panicked"))??;
        client.set_nonblocking(false)?;
        drop(listener);
        let _ = std::fs::remove_file(&path);
        Ok((server, client))
    }

    pub fn bind_raw(path: &Path) -> io::Result<Listener> {
        let sock = new_socket()?;
        let addr = addr(path)?;
        let rc = unsafe {
            win_bind(sock.0, &addr as *const SOCKADDR_UN as *const SOCKADDR, std::mem::size_of::<SOCKADDR_UN>() as i32)
        };
        if rc == SOCKET_ERROR {
            return Err(last_error());
        }
        if unsafe { listen(sock.0, 128) } == SOCKET_ERROR {
            return Err(last_error());
        }
        Ok(Listener { sock })
    }

    /// Remove a stale socket left by a crash; refuse a live listener and anything that is not a socket.
    pub fn clear_stale(path: &Path) -> io::Result<()> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => {
                if !is_socket_file(path)? {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!("{} exists and is not a socket", path.display()),
                    ));
                }
                if Stream::connect(path).is_ok() {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!("a daemon is already listening on {}", path.display()),
                    ));
                }
                std::fs::remove_file(path)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Bind, then replace the inherited ACL with one naming only this user. `bind()` cannot take a security
    /// descriptor, so this is after the fact; the socket is removed again if the ACL cannot be set.
    pub fn bind_private(path: &Path) -> io::Result<Listener> {
        let listener = bind_raw(path)?;
        if let Err(e) = make_private(path, 0o600) {
            drop(listener);
            let _ = std::fs::remove_file(path);
            return Err(e);
        }
        Ok(listener)
    }

    /// Windows has no per-user fallback directory: the temp dir is already per user.
    pub fn fallback_dir() -> Option<std::path::PathBuf> {
        None
    }

    pub fn ensure_private_dir(_dir: &Path) -> io::Result<()> {
        Ok(())
    }

    pub fn verify_private_dir(_dir: &Path) -> io::Result<()> {
        Ok(())
    }

    fn is_socket_file(path: &Path) -> io::Result<bool> {
        let wide = wide(path);
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut info = FILE_ATTRIBUTE_TAG_INFO { FileAttributes: 0, ReparseTag: 0 };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileAttributeTagInfo,
                &mut info as *mut FILE_ATTRIBUTE_TAG_INFO as *mut _,
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        unsafe { CloseHandle(handle) };
        if ok == 0 {
            // A regular file has no reparse tag to report. It is not a socket.
            return Ok(false);
        }
        Ok(info.ReparseTag == IO_REPARSE_TAG_AF_UNIX)
    }

    pub fn make_private(path: &Path, _unix_mode: u32) -> io::Result<()> {
        let sid = current_user_sid()?;
        set_user_only(path, sid.as_ptr() as PSID)
    }

    pub fn is_owner_only(path: &Path) -> bool {
        let Ok(mine) = current_user_sid() else { return false };
        unsafe {
            let wide = wide(path);
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let mut sd: PSID = std::ptr::null_mut();
            let err = GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut sd,
            );
            if err != 0 || dacl.is_null() {
                if !sd.is_null() {
                    LocalFree(sd as HANDLE);
                }
                return false;
            }
            let mut info = ACL_SIZE_INFORMATION { AceCount: 0, AclBytesInUse: 0, AclBytesFree: 0 };
            let got = GetAclInformation(
                dacl,
                &mut info as *mut ACL_SIZE_INFORMATION as *mut _,
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            );
            let mut only_us = got != 0 && info.AceCount > 0;
            if only_us {
                for i in 0..info.AceCount {
                    let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
                    if GetAce(dacl, i, &mut ace) == 0 {
                        only_us = false;
                        break;
                    }
                    let header = &*(ace as *const ACE_HEADER);
                    if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
                        continue;
                    }
                    // ACCESS_ALLOWED_ACE: header (4) + mask (4) + SID.
                    let sid = (ace as *mut u8).add(8) as PSID;
                    if EqualSid(sid, mine.as_ptr() as PSID) == 0 {
                        only_us = false;
                        break;
                    }
                }
            }
            LocalFree(sd as HANDLE);
            only_us
        }
    }

    fn current_user_sid() -> io::Result<Vec<u8>> {
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut needed = 0u32;
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
            let mut buf = vec![0u8; needed as usize];
            let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as *mut _, needed, &mut needed);
            if ok == 0 {
                CloseHandle(token);
                return Err(io::Error::last_os_error());
            }
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let len = GetLengthSid(user.User.Sid);
            let mut sid = vec![0u8; len as usize];
            let copied = CopySid(len, sid.as_mut_ptr() as PSID, user.User.Sid);
            CloseHandle(token);
            if copied == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(sid)
        }
    }

    fn set_user_only(path: &Path, sid: PSID) -> io::Result<()> {
        let wide = wide(path);
        unsafe {
            let entry = EXPLICIT_ACCESS_W {
                grfAccessPermissions: windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS,
                grfAccessMode: GRANT_ACCESS,
                grfInheritance: NO_INHERITANCE,
                Trustee: TRUSTEE_W {
                    pMultipleTrustee: std::ptr::null_mut(),
                    MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_USER,
                    ptstrName: sid as PWSTR,
                },
            };
            let mut acl: *mut ACL = std::ptr::null_mut();
            let err = SetEntriesInAclW(1, &entry, std::ptr::null(), &mut acl);
            if err != 0 {
                return Err(win32(err));
            }
            let err = SetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                acl,
                std::ptr::null_mut(),
            );
            LocalFree(acl as HANDLE);
            if err != 0 {
                Err(win32(err))
            } else {
                Ok(())
            }
        }
    }

    /// Grant the socket only to BUILTIN\Guests, who we are not. Used to prove the
    /// kernel actually consults the DACL on connect.
    #[cfg(test)]
    pub fn allow_only_guests(path: &Path) -> io::Result<()> {
        unsafe {
            use windows_sys::Win32::Security::{CreateWellKnownSid, WinBuiltinGuestsSid};
            let mut bytes = 0u32;
            CreateWellKnownSid(WinBuiltinGuestsSid, std::ptr::null_mut(), std::ptr::null_mut(), &mut bytes);
            let mut sid = vec![0u8; bytes as usize];
            if CreateWellKnownSid(WinBuiltinGuestsSid, std::ptr::null_mut(), sid.as_mut_ptr() as PSID, &mut bytes) == 0 {
                return Err(io::Error::last_os_error());
            }
            set_user_only(path, sid.as_ptr() as PSID)
        }
    }

    fn wide(path: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn win32(code: WIN32_ERROR) -> io::Error {
        io::Error::from_raw_os_error(code as i32)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_socket_acl_names_only_the_current_user_and_is_enforced() {
        let path = std::env::temp_dir().join(format!("dh-acl-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = bind(&path).expect("bind");
        assert!(is_owner_only(&path), "the DACL must grant only the current user");
        Stream::connect(&path).expect("the owner can connect");
        imp::allow_only_guests(&path).expect("replace the DACL");
        let denied = Stream::connect(&path);
        drop(listener);
        let _ = std::fs::remove_file(&path);
        assert!(denied.is_err(), "BUILTIN\\Guests is not us, so connect must fail");
    }

    #[test]
    fn one_handle_can_write_while_another_is_blocked_reading() {
        use std::io::{Read, Write};
        use std::time::Duration;
        let (mut peer, local) = Stream::pair().expect("pair");
        let mut writer = local.try_clone().expect("clone");
        let reader = std::thread::spawn(move || {
            let mut buf = [0u8; 8];
            let mut local = local;
            local.read(&mut buf).map(|n| buf[..n].to_vec())
        });
        std::thread::sleep(Duration::from_millis(50));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let writing = std::thread::spawn(move || {
            let result = writer.write_all(b"hello\n");
            let _ = done_tx.send(());
            result
        });
        assert!(
            done_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "a write on a cloned handle blocked behind a read on the original"
        );
        writing.join().unwrap().unwrap();
        let mut got = [0u8; 8];
        let n = peer.read(&mut got).unwrap();
        assert_eq!(&got[..n], b"hello\n");
        // The blocked read is waiting on `peer`. Closing that end must unblock it.
        drop(peer);
        let read = reader.join().unwrap();
        assert!(read.is_ok(), "the blocked read should wake when the peer closes: {read:?}");
    }

    #[test]
    fn shutdown_after_a_successful_read_wakes_the_next_read() {
        use std::io::{Read, Write};
        use std::net::Shutdown;
        use std::time::Duration;
        let (mut peer, local) = Stream::pair().expect("pair");
        let wake = local.try_clone().expect("clone");
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (second_tx, second_rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut local = local;
            let mut buf = [0u8; 8];
            let n = local.read(&mut buf).expect("first read");
            let _ = ready_tx.send(n);
            let second = local.read(&mut buf);
            let _ = second_tx.send(second.map(|_| ()));
        });
        peer.write_all(b"x").unwrap();
        assert!(ready_rx.recv_timeout(Duration::from_secs(2)).is_ok(), "first read never finished");
        std::thread::sleep(Duration::from_millis(100));
        let (shut_tx, shut_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = wake.shutdown(Shutdown::Both);
            let _ = shut_tx.send(result);
        });
        assert!(shut_rx.recv_timeout(Duration::from_secs(2)).is_ok(), "shutdown blocked behind the read");
        assert!(second_rx.recv_timeout(Duration::from_secs(2)).is_ok(), "shutdown did not wake the blocked read");
        let _ = reader.join();
        drop(peer);
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;
    use std::os::unix::fs::{symlink, DirBuilderExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixListener;

    /// Tests that set the process umask themselves run one at a time (binds in other tests are already serialized
    /// by `imp::UMASK`, and put back whatever umask they found).
    static WIDE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn set_umask(mask: libc::mode_t) -> libc::mode_t {
        let _g = imp::UMASK.lock().unwrap_or_else(|p| p.into_inner());
        // SAFETY: umask has no preconditions and cannot fail.
        unsafe { libc::umask(mask) }
    }

    /// `mkdir` with mode 0700 whatever umask another test's bind has set at that instant.
    fn mkdir700(dir: &Path) {
        std::fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// A fresh private scratch directory (0700) for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dh-tr-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        mkdir700(&dir);
        dir
    }

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path).unwrap().mode() & 0o777
    }

    /// A socket file nobody listens on, as a crashed daemon leaves.
    fn stale_socket(path: &Path) {
        drop(UnixListener::bind(path).unwrap());
        assert!(path.exists());
    }

    #[test]
    fn the_socket_is_created_0600_even_under_a_permissive_umask() {
        let _wide = WIDE.lock().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("umask");
        let path = dir.join("s.sock");
        let before = set_umask(0);
        // `bind_raw` is the call itself, with no chmod after it on the real path: a socket wider than 0600
        // here is the old race window (the old code gave 0755 under the usual umask, 0777 under 0)
        let l = imp::bind_raw(&path).unwrap();
        assert_eq!(mode(&path), 0o600, "socket must be born 0600");
        drop(l);
        // the staging directory is gone and the process umask was not touched
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from("s.sock")], "no staging leftovers");
        assert_eq!(set_umask(before), 0, "bind must not change the umask");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_umask_fallback_is_also_0600_and_puts_the_umask_back() {
        let _wide = WIDE.lock().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("umask-fb");
        let path = dir.join("s.sock");
        let before = set_umask(0);
        let l = imp::bind_umask(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        drop(l);
        assert_eq!(set_umask(before), 0, "the caller's umask is restored");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_path_too_long_to_stage_still_binds_0600() {
        let _wide = WIDE.lock().unwrap_or_else(|p| p.into_inner());
        let base = scratch("long");
        let cap = unsafe { std::mem::zeroed::<libc::sockaddr_un>() }.sun_path.len();
        // the socket path fits in sun_path, the staging path (`.dh-bind-<pid>-<n>/s` beside it) does not
        let sock_name = "s.sock";
        let room = cap - 1 - base.as_os_str().len() - 1 /* '/' */ - 1 /* '/' */ - sock_name.len() - 4;
        let dir = base.join("d".repeat(room));
        mkdir700(&dir);
        let path = dir.join(sock_name);
        assert!(path.as_os_str().len() < cap, "{} < {cap}", path.as_os_str().len());
        let before = set_umask(0);
        let l = bind(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        drop(l);
        assert_eq!(set_umask(before), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn bind_makes_a_private_socket_and_a_second_bind_is_refused_while_it_listens() {
        let dir = scratch("bind");
        let path = dir.join("s.sock");
        let l = bind(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert!(is_owner_only(&path));
        let e = bind(&path).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse, "{e}");
        drop(l);
        // now stale: replaced
        bind(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_symlink_at_the_socket_path_is_neither_followed_nor_removed() {
        let dir = scratch("symlink");
        let path = dir.join("s.sock");

        // a symlink to a plain file: the file must survive
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, "keep me").unwrap();
        symlink(&victim, &path).unwrap();
        let e = bind(&path).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        assert!(e.to_string().contains("symbolic link"), "{e}");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
        assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink(), "the link itself was left alone");
        std::fs::remove_file(&path).unwrap();

        // a symlink to a stale socket (what an old `bind` would have followed and unlinked): the target survives
        let target = dir.join("target.sock");
        stale_socket(&target);
        symlink(&target, &path).unwrap();
        let e = bind(&path).unwrap_err();
        assert!(e.to_string().contains("symbolic link"), "{e}");
        assert!(target.exists(), "the socket the link pointed at must not be unlinked");
        assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());

        // a dangling link is refused too, not bound through
        std::fs::remove_file(&path).unwrap();
        symlink(dir.join("nowhere"), &path).unwrap();
        assert!(bind(&path).is_err());
        assert!(!dir.join("nowhere").exists(), "binding must not create the link's target");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_path_that_is_not_a_socket_is_refused_and_kept() {
        let dir = scratch("notsock");
        let path = dir.join("s.sock");
        std::fs::write(&path, "data").unwrap();
        let e = bind(&path).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{e}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "data");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_socket_of_ours_is_cleaned_up() {
        let dir = scratch("stale");
        let path = dir.join("s.sock");
        stale_socket(&path);
        let l = bind(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        drop(l);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_socket_owned_by_another_user_is_never_removed() {
        let dir = scratch("foreign");
        let path = dir.join("s.sock");
        stale_socket(&path);
        let md = std::fs::symlink_metadata(&path).unwrap();
        let me = imp::euid();
        imp::check_removable_socket(&path, &md, me).unwrap();
        // pretend this process is a different user: the same socket is now foreign
        let e = imp::check_removable_socket(&path, &md, me.wrapping_add(1)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        assert!(e.to_string().contains("refusing to remove"), "{e}");
        // and the check also refuses things that are not sockets of anyone's
        let file = dir.join("f");
        std::fs::write(&file, "x").unwrap();
        let fmd = std::fs::symlink_metadata(&file).unwrap();
        assert!(imp::check_removable_socket(&file, &fmd, me).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_fallback_directory_is_created_0700_and_reused() {
        let base = scratch("fb-create");
        let dir = base.join("deskhand-test");
        imp::ensure_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        // a second call accepts the directory it made
        imp::ensure_private_dir(&dir).unwrap();
        imp::verify_private_dir(&dir).unwrap();
        // even under a permissive umask
        let dir2 = base.join("deskhand-test2");
        let _wide = WIDE.lock().unwrap_or_else(|p| p.into_inner());
        let before = set_umask(0);
        let r = imp::ensure_private_dir(&dir2);
        set_umask(before);
        r.unwrap();
        assert_eq!(mode(&dir2), 0o700);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_fallback_directory_with_the_wrong_mode_fails_closed() {
        let base = scratch("fb-mode");
        for bad in [0o755, 0o750, 0o707, 0o777] {
            let dir = base.join(format!("d{bad:o}"));
            std::fs::create_dir(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(bad)).unwrap();
            for r in [imp::ensure_private_dir(&dir), imp::verify_private_dir(&dir)] {
                let e = r.unwrap_err();
                assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{bad:o}: {e}");
                assert!(e.to_string().contains("not 0700"), "{e}");
            }
            assert_eq!(mode(&dir), bad, "a wrong directory is refused, not silently chmod-ed");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_fallback_directory_that_is_a_symlink_or_a_file_or_foreign_fails_closed() {
        let base = scratch("fb-kind");
        let real = base.join("real");
        mkdir700(&real);
        let link = base.join("link");
        symlink(&real, &link).unwrap();
        let e = imp::ensure_private_dir(&link).unwrap_err();
        assert!(e.to_string().contains("symbolic link"), "{e}");
        assert!(imp::verify_private_dir(&link).is_err());

        let file = base.join("file");
        std::fs::write(&file, "x").unwrap();
        assert!(imp::ensure_private_dir(&file).is_err());

        // owned by someone else
        let md = std::fs::symlink_metadata(&real).unwrap();
        imp::check_private_dir(&real, &md, imp::euid()).unwrap();
        let e = imp::check_private_dir(&real, &md, imp::euid().wrapping_add(1)).unwrap_err();
        assert!(e.to_string().contains("owned by uid"), "{e}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn verify_leaves_a_missing_directory_to_connect() {
        let base = scratch("fb-missing");
        imp::verify_private_dir(&base.join("absent")).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_runtime_dir_is_xdg_when_set_and_never_the_bare_temp_dir_otherwise() {
        assert_eq!(runtime_dir_from(Some("/run/user/7".into()), None), PathBuf::from("/run/user/7"));
        // an empty value is unset, not "the current directory"
        let unset = runtime_dir_from(None, None);
        assert_eq!(runtime_dir_from(Some("".into()), None), unset);
        assert_ne!(unset, std::env::temp_dir(), "the shared temp dir must not be the default");
        assert_eq!(unset, std::env::temp_dir().join(format!("deskhand-{}", imp::euid())));
        assert_eq!(imp::fallback_dir(), Some(unset));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_keeps_its_user_private_tmpdir() {
        assert_eq!(runtime_dir_from(None, Some("/var/folders/xx/T/".into())), std::env::temp_dir());
    }

    #[test]
    fn bind_in_a_private_directory_works_end_to_end() {
        let base = scratch("fb-e2e");
        let dir = base.join("deskhand-x");
        imp::ensure_private_dir(&dir).unwrap();
        let sock = dir.join("deskhand.sock");
        let l = bind(&sock).unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&sock), 0o600);
        let t = std::thread::spawn(move || l.accept().map(|_| ()));
        Stream::connect(&sock).unwrap();
        t.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn connect_refuses_a_socket_in_a_fallback_directory_someone_else_set_up() {
        let base = scratch("fb-connect");
        let dir = base.join("deskhand-y");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let sock = dir.join("deskhand.sock");
        let _l = UnixListener::bind(&sock).unwrap();
        // the directory is the fallback one and is wrong: fail closed, before connecting
        let e = verify_parent_in(&sock, Some(dir.clone())).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        // a socket anywhere else (an explicit DESKHAND_SOCKET) is the caller's choice and is not second-guessed
        verify_parent_in(&sock, Some(base.join("deskhand-other"))).unwrap();
        verify_parent_in(&sock, None).unwrap();
        // once the directory is right, the same check passes
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        verify_parent_in(&sock, Some(dir.clone())).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }
}
