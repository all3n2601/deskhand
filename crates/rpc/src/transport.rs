//! Local socket for the daemon and the browser bridge.
//!
//! Unix keeps a `0600` filesystem socket. Windows uses the same path as an `AF_UNIX`
//! socket and replaces the mode bits with an ACL that names only the current user.
//! Callers still pass a filesystem path (`DESKHAND_SOCKET`, the temp dir, ...).
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::path::Path;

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
/// not a socket; removes a stale socket left by a crash. The result is private to
/// the current user (mode `0600`, or a user-only ACL on Windows).
pub fn bind(path: &Path) -> io::Result<Listener> {
    check_path(path)?;
    match std::fs::symlink_metadata(path) {
        Ok(_) => {
            if !imp::is_socket_file(path)? {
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
            std::fs::remove_file(path)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = imp::bind_raw(path).map(|inner| Listener { inner })?;
    if let Err(e) = make_private(path, 0o600) {
        drop(listener);
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    Ok(listener)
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
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;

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

    pub fn bind_raw(path: &Path) -> io::Result<Listener> {
        UnixListener::bind(path).map(Listener)
    }

    pub fn is_socket_file(path: &Path) -> io::Result<bool> {
        Ok(std::fs::symlink_metadata(path)?.file_type().is_socket())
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

    pub fn is_socket_file(path: &Path) -> io::Result<bool> {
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
