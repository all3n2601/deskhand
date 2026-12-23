//! Local socket for the daemon and the browser bridge.
//!
//! Unix keeps a `0600` filesystem socket, created that way: the socket is bound inside a private `0700` staging
//! directory next to the final path, made `0600` there, and hard-linked into place (the link fails if anything is
//! already at the path, so a live listener is never replaced). Only a path too long to stage, or a filesystem
//! without hard links, falls back to `bind` under `umask(0o177)`. Windows uses the same path as an `AF_UNIX` socket and replaces the
//! inherited ACL with one that names only the current user. Windows has no way to hand `bind()` a security
//! descriptor (the socket file is made by the AFD driver with the parent directory's inherited ACL), so the
//! ACL goes on right after `bind()`; the per-user `%TEMP%` default directory is what keeps that window closed.
//! Callers still pass a filesystem path (`DESKHAND_SOCKET`, the runtime dir, ...).
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};

/// The kernel's account of the other end of a local socket. See [`Stream::peer_cred`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PeerCred {
    pub uid: Option<u32>,
    pub pid: Option<u32>,
}

/// A running program's executable file, as the kernel names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessExe {
    /// Where the file is (Linux: the `/proc/<pid>/exe` link; macOS: `proc_pidpath`).
    pub path: PathBuf,
    /// The file the process is running, by device and inode. On Linux this is read through `/proc/<pid>/exe`, so it is the
    /// file that was executed even if the path now names another one; on macOS it is the file the path names now.
    pub dev: u64,
    pub ino: u64,
    /// The file has been deleted or replaced since the process started (Linux only: the link reads `(deleted)`).
    pub deleted: bool,
}

/// The executable that process `pid` is running. `None` when the platform cannot say or the process is gone.
pub fn process_exe(pid: u32) -> Option<ProcessExe> {
    imp::process_exe(pid)
}

/// The user id this process runs as (`None` on Windows, where users are not numbers).
pub fn current_uid() -> Option<u32> {
    imp::current_uid()
}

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
        // checked and connected under the same spelling, so what was looked at is what is used
        let path = lexical_clean(path);
        let path = path.as_path();
        check_path(path)?;
        guard_parent(path, &guarded_dirs(), false)?;
        imp::check_connect_target(path)?;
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

    /// Who the kernel says is on the other end of the socket: the user and the process that connected it
    /// (macOS `LOCAL_PEERCRED` and `LOCAL_PEERPID`, Linux `SO_PEERCRED`). Each field is `None` when the platform cannot say
    /// (Windows says neither); never a value the peer chose. On Linux the pair is fixed when the peer connected; on macOS
    /// the pid is the last process to operate on the socket, so a caller that acts on it asks again after it has read
    /// what it needs.
    pub fn peer_cred(&self) -> PeerCred {
        self.inner.peer_cred()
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
/// socket (never a symlink) owned by the current user (Unix; Windows checks neither the owner nor symlinks). The
/// result is private to the current user (mode `0600` from the moment it exists, or a user-only ACL on Windows).
/// When `path` sits in the per-user fallback directory (see [`default_runtime_dir`]) that
/// directory is created `0700` or, if it exists, verified; a wrong owner or mode is an error. The same goes for
/// `$XDG_RUNTIME_DIR` (verified, never created).
pub fn bind(path: &Path) -> io::Result<Listener> {
    let path = lexical_clean(path);
    let path = path.as_path();
    check_path(path)?;
    guard_parent(path, &guarded_dirs(), true)?;
    imp::clear_stale(path)?;
    imp::bind_private(path).map(|inner| Listener { inner })
}

/// Where a socket goes when the caller gave no path: `$XDG_RUNTIME_DIR` (systemd makes it `0700`
/// and user-owned; [`bind`] and [`Stream::connect`] verify it and fail closed if it is not); else, on macOS, `$TMPDIR`
/// when it is user-private (a real directory, ours, `0700`: the OS default is, but `TMPDIR=/tmp` is not); else a per-user
/// directory `<tmp>/deskhand-<uid>` that [`bind`] creates `0700` and that [`Stream::connect`] verifies. Never the bare
/// shared temp dir, where another user could pre-bind the predictable name.
pub fn default_runtime_dir() -> PathBuf {
    runtime_dir_from(std::env::var_os("XDG_RUNTIME_DIR"), std::env::var_os("TMPDIR"), cfg!(target_os = "macos"))
}

/// `p` spelled without the parts that make `lstat` follow a symlink at its last component: trailing `/`, `/.`, and
/// repeated `//` are dropped (`link/`, `link/.` and `link//` all become `link`), a root stays `/`, and `..` is kept
/// (it is never collapsed lexically, which would be wrong across a symlink). POSIX `lstat("link/")` and
/// `lstat("link/.")` resolve the link, so a check on the raw spelling would see the directory it points at, not the link.
/// Every path that is looked at with `lstat` goes through this first, and the same spelling is then bound or connected,
/// so the check and the use agree. An empty path stays empty.
fn lexical_clean(p: &Path) -> PathBuf {
    let c: PathBuf = p.components().collect();
    if c.as_os_str().is_empty() && !p.as_os_str().is_empty() { PathBuf::from(".") } else { c }
}

fn runtime_dir_from(xdg: Option<OsString>, tmpdir: Option<OsString>, macos: bool) -> PathBuf {
    if let Some(x) = xdg.filter(|x| !x.is_empty()) {
        // not judged here: bind and connect verify it and say what is wrong
        return lexical_clean(Path::new(&x));
    }
    if macos {
        if let Some(t) = tmpdir.filter(|t| !t.is_empty()).map(|t| lexical_clean(Path::new(&t))) {
            if imp::is_private_dir(&t) {
                return t;
            }
        }
    }
    imp::fallback_dir().map(|d| lexical_clean(&d)).unwrap_or_else(|| lexical_clean(&std::env::temp_dir()))
}

/// The directories a socket may sit directly in that must be private, each with whether [`bind`] may create it:
/// the per-user fallback (created `0700`) and `$XDG_RUNTIME_DIR` (verified only).
fn guarded_dirs() -> Vec<(PathBuf, bool)> {
    guarded_dirs_from(std::env::var_os("XDG_RUNTIME_DIR"), imp::fallback_dir())
}

fn guarded_dirs_from(xdg: Option<OsString>, fallback: Option<PathBuf>) -> Vec<(PathBuf, bool)> {
    let mut dirs: Vec<(PathBuf, bool)> = fallback.into_iter().map(|d| (lexical_clean(&d), true)).collect();
    dirs.extend(xdg.filter(|x| !x.is_empty()).map(|x| (lexical_clean(Path::new(&x)), false)));
    dirs
}

/// When `path` lives directly in one of `dirs`, verify that directory (owner, mode, not a symlink), creating it
/// first if `create` is set and it may be created. Fails closed. A missing directory is left to bind/connect to
/// report. Which directory `path` lives in is decided by identity (device and inode), not by spelling, so
/// `dir/sub/..`, a symlink alias such as macOS `/tmp` -> `/private/tmp`, or a symlink planted at `dir` itself
/// cannot slip past the check.
fn guard_parent(path: &Path, dirs: &[(PathBuf, bool)], create: bool) -> io::Result<()> {
    let Some(parent) = path.parent() else { return Ok(()) };
    let parent = lexical_clean(parent);
    let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent.as_path() };
    for (dir, may_create) in dirs {
        let dir = lexical_clean(dir);
        let dir = dir.as_path();
        if !imp::same_dir(parent, dir) {
            continue;
        }
        let named = |e: io::Error| {
            if *may_create {
                e
            } else {
                io::Error::new(e.kind(), format!("{e} (it is $XDG_RUNTIME_DIR: point it at a private directory, or unset it)"))
            }
        };
        // the directory the guard is configured with, and then the one this path actually sits in: when they are
        // spelled differently (an explicit socket path through a link, `dir/sub/..`), the spelling in use is judged too
        let checked = if create && *may_create { imp::ensure_private_dir(dir) } else { imp::verify_private_dir(dir) };
        checked.map_err(named)?;
        if parent != dir {
            imp::verify_private_dir(parent).map_err(named)?;
        }
        return Ok(());
    }
    Ok(())
}

/// Restrict `path` to the current user. `unix_mode` is the mode on Unix (`0o600` for a
/// file or socket, `0o700` for a directory). On Windows the ACL grants only that user,
/// with inheritance from the parent removed.
pub fn make_private(path: &Path, unix_mode: u32) -> io::Result<()> {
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
    #[cfg(target_os = "macos")]
    use std::os::unix::ffi::OsStringExt;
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

        /// macOS: `LOCAL_PEERCRED` (through `getpeereid`) for the user, `LOCAL_PEERPID` for the process.
        #[cfg(target_os = "macos")]
        pub fn peer_cred(&self) -> super::PeerCred {
            use std::os::fd::AsRawFd;
            let (mut uid, mut gid): (libc::uid_t, libc::gid_t) = (0, 0);
            // SAFETY: the call writes one uid and one gid into the two variables above.
            let rc = unsafe { libc::getpeereid(self.0.as_raw_fd(), &mut uid, &mut gid) };
            super::PeerCred { uid: (rc == 0).then_some(uid), pid: self.peer_pid() }
        }
        /// Linux: `SO_PEERCRED`, the user and process that called `connect` (or `socketpair`).
        #[cfg(any(target_os = "linux", target_os = "android"))]
        pub fn peer_cred(&self) -> super::PeerCred {
            use std::os::fd::AsRawFd;
            // SAFETY: an all-zero ucred is valid; the call writes at most `len` bytes into it.
            let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            let rc = unsafe { libc::getsockopt(self.0.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut cred as *mut libc::ucred).cast(), &mut len) };
            if rc != 0 || (len as usize) < std::mem::size_of::<libc::ucred>() { return super::PeerCred::default(); }
            super::PeerCred { uid: Some(cred.uid), pid: (cred.pid > 0).then_some(cred.pid as u32) }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
        pub fn peer_cred(&self) -> super::PeerCred { super::PeerCred::default() }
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

    pub fn current_uid() -> Option<u32> { Some(euid()) }

    /// macOS: `proc_pidpath`, then the file that path names.
    #[cfg(target_os = "macos")]
    pub fn process_exe(pid: u32) -> Option<super::ProcessExe> {
        let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the call writes at most `buf.len()` bytes into `buf`.
        let n = unsafe { libc::proc_pidpath(pid as libc::c_int, buf.as_mut_ptr().cast(), buf.len() as u32) };
        if n <= 0 { return None; }
        buf.truncate(n as usize);
        let path = PathBuf::from(std::ffi::OsString::from_vec(buf));
        let md = std::fs::metadata(&path).ok()?;
        Some(super::ProcessExe { path, dev: md.dev(), ino: md.ino(), deleted: false })
    }
    /// Linux: the `/proc/<pid>/exe` link, and the file it opens (the executed file, whatever the path names now).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn process_exe(pid: u32) -> Option<super::ProcessExe> {
        let link = PathBuf::from(format!("/proc/{pid}/exe"));
        let target = std::fs::read_link(&link).ok()?;
        let md = std::fs::metadata(&link).ok()?;
        let text = target.to_string_lossy();
        let deleted = text.ends_with(" (deleted)");
        let path = if deleted { PathBuf::from(text.trim_end_matches(" (deleted)")) } else { target };
        Some(super::ProcessExe { path, dev: md.dev(), ino: md.ino(), deleted })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    pub fn process_exe(_pid: u32) -> Option<super::ProcessExe> { None }

    /// Bind so that the socket is `0600` from the instant it exists, never reachable by anyone else.
    ///
    /// Normally: make a private staging directory (`0700`, random name) next to `path`, bind inside it (nobody else
    /// can reach into it, whatever mode the socket is born with), `chmod 0600` the socket there, then `link(2)` it to
    /// `path` and remove the staged name and the directory. A hard link, not a `rename`: `link` fails with `EEXIST`
    /// when anything is at `path` (a live listener, a symlink, a socket another daemon just bound), exactly as `bind`
    /// does, where `rename` would silently replace it. A bound socket keeps working under its new name, and nothing in
    /// the process-wide `umask` is touched, so threads creating files and directories at the same moment are unaffected.
    ///
    /// When the staging path would not fit in `sun_path` (long paths), or the filesystem cannot hard-link, fall back
    /// to `bind` under `umask(0o177)`, which gives the same guarantee but narrows the umask of every thread for
    /// that instant.
    pub fn bind_raw(path: &Path) -> io::Result<Listener> {
        bind_staged(path, |from, to| std::fs::hard_link(from, to))
    }

    /// `link` is `hard_link` outside tests.
    pub(super) fn bind_staged(path: &Path, link: impl Fn(&Path, &Path) -> io::Result<()>) -> io::Result<Listener> {
        let (Some(parent), Some(_)) = (path.parent(), path.file_name()) else { return bind_umask(path) };
        let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
        prune_stale_stages(parent);
        let mut made = None;
        for _ in 0..8 {
            let stage = parent.join(stage_name());
            let staged = stage.join("s");
            if staged.as_os_str().len() >= sun_path_len() {
                return bind_umask(path);
            }
            match std::fs::DirBuilder::new().mode(0o700).create(&stage) {
                Ok(()) => {
                    made = Some((stage, staged));
                    break;
                }
                // somebody (or a leftover) has that name: take another, never adopt it
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        let Some((stage, staged)) = made else {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("could not create a staging directory in {}", parent.display())));
        };
        let result = (|| -> io::Result<Option<Listener>> {
            // mkdir's mode is only ever narrowed by a umask (another thread's umask-narrowed bind can leave it 0600, with
            // no search bit): set it outright, then confirm it is ours and closed to everyone else
            std::fs::set_permissions(&stage, std::fs::Permissions::from_mode(0o700))?;
            let md = std::fs::symlink_metadata(&stage)?;
            if !md.is_dir() || md.uid() != euid() || md.mode() & 0o7777 != 0o700 {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{} is not a private directory", stage.display())));
            }
            let listener = UnixListener::bind(&staged)?;
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600))?;
            match link(&staged, path) {
                Ok(()) => Ok(Some(Listener(listener))),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("{} already exists (another daemon may have just bound it); not replacing it", path.display()),
                )),
                Err(e) if link_unsupported(&e) => Ok(None),
                Err(e) => Err(e),
            }
        })();
        // the staged name is still there after a link (it is a second name for the same socket); remove what we
        // made, only inside our own directory
        let _ = std::fs::remove_file(&staged);
        let _ = std::fs::remove_dir(&stage);
        match result {
            Ok(Some(listener)) => Ok(listener),
            Ok(None) => bind_umask(path),
            Err(e) => Err(e),
        }
    }

    /// The filesystem cannot make a hard link (some network and FUSE filesystems): not "the name is taken".
    pub(super) fn link_unsupported(e: &io::Error) -> bool {
        matches!(e.raw_os_error(), Some(c) if c == libc::EOPNOTSUPP || c == libc::ENOTSUP || c == libc::EPERM || c == libc::ENOSYS)
    }

    /// `.dh-bind-<pid>-<64 random bits>`: not guessable, so nobody can pre-create the name.
    fn stage_name() -> String {
        use std::hash::BuildHasher;
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        // `RandomState` is keyed from the operating system's random source
        let r = std::collections::hash_map::RandomState::new().hash_one(N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        format!(".dh-bind-{}-{r:016x}", std::process::id())
    }

    #[cfg(test)]
    pub(super) fn stage_name_for_test() -> String {
        stage_name()
    }

    fn pid_alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) }
    }

    /// Best effort: remove `.dh-bind-<pid>-*` staging directories of ours that a crashed daemon left behind (the
    /// process is gone, the directory is ours and private, and it holds at most the staged socket).
    pub(super) fn prune_stale_stages(parent: &Path) {
        let Ok(entries) = std::fs::read_dir(parent) else { return };
        let me = euid();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(rest) = name.to_str().and_then(|n| n.strip_prefix(".dh-bind-")) else { continue };
            let Some(pid) = rest.split_once('-').and_then(|(pid, _)| pid.parse::<i32>().ok()).filter(|p| *p > 0) else { continue };
            if pid_alive(pid) {
                continue;
            }
            let dir = entry.path();
            let Ok(md) = std::fs::symlink_metadata(&dir) else { continue };
            if !md.is_dir() || md.uid() != me || md.mode() & 0o077 != 0 {
                continue;
            }
            // only the staged socket, and only if it is a socket of ours; then the directory, only if that left it empty
            // (never a recursive delete: whatever else is in there is not ours to remove)
            let staged = dir.join("s");
            if let Ok(smd) = std::fs::symlink_metadata(&staged) {
                if smd.file_type().is_socket() && smd.uid() == me {
                    let _ = std::fs::remove_file(&staged);
                }
            }
            let _ = std::fs::remove_dir(&dir);
        }
    }

    /// Room in `sockaddr_un::sun_path`, with its trailing NUL.
    fn sun_path_len() -> usize {
        // SAFETY: an all-zero sockaddr_un is valid; only the array length is read.
        unsafe { std::mem::zeroed::<libc::sockaddr_un>() }.sun_path.len()
    }

    /// `bind()` with `umask(0o177)`, so the socket file is created `0600`. Any file another thread creates in this
    /// window is also made owner-only: the safe direction, but a directory would come out `0600` and unusable.
    pub(super) fn bind_umask(path: &Path) -> io::Result<Listener> {
        /// Puts the umask back when dropped, so a panic inside `bind` cannot leave the process narrowed.
        struct Restore(libc::mode_t);
        impl Drop for Restore {
            fn drop(&mut self) {
                // SAFETY: umask has no preconditions and cannot fail.
                unsafe { libc::umask(self.0) };
            }
        }
        let _guard = UMASK.lock().unwrap_or_else(|p| p.into_inner());
        // SAFETY: umask has no preconditions and cannot fail.
        let _restore = Restore(unsafe { libc::umask(0o177) });
        UnixListener::bind(path).map(Listener)
    }

    /// Bind, then check what was created (by `lstat`, so nothing is followed): a socket, ours, `0600`.
    pub fn bind_private(path: &Path) -> io::Result<Listener> {
        let listener = bind_raw(path)?;
        let md = std::fs::symlink_metadata(path)?;
        let euid = euid();
        let bad = if !md.file_type().is_socket() || md.uid() != euid {
            Some("is no longer the socket this process created".to_string())
        } else if md.mode() & 0o7777 != 0o600 {
            Some(format!("was created with mode {:o}, not 0600", md.mode() & 0o7777))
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

    /// Whether `path` is something to connect to: a socket owned by this user, not a symlink. `md` is from
    /// `symlink_metadata`. The same rule the Python and TypeScript SDKs apply: anyone who can write the directory
    /// could have put their own socket (or a link to one) there to impersonate the daemon.
    pub(super) fn check_connectable_socket(path: &Path, md: &std::fs::Metadata, euid: u32) -> io::Result<()> {
        use io::ErrorKind::{InvalidInput, PermissionDenied};
        let ft = md.file_type();
        if ft.is_symlink() {
            return Err(io::Error::new(PermissionDenied, format!("refusing to connect to {}: it is a symbolic link", path.display())));
        }
        if !ft.is_socket() {
            return Err(io::Error::new(InvalidInput, format!("refusing to connect to {}: it is not a socket", path.display())));
        }
        if md.uid() != euid {
            return Err(io::Error::new(
                PermissionDenied,
                format!("refusing to connect to {}: it is owned by uid {}, not by this user (uid {euid}). Set DESKHAND_SOCKET to your own daemon's socket", path.display(), md.uid()),
            ));
        }
        Ok(())
    }

    /// `lstat` the socket path before connecting (nothing is followed). A missing path is left to `connect` to report.
    pub fn check_connect_target(path: &Path) -> io::Result<()> {
        match std::fs::symlink_metadata(path) {
            Ok(md) => check_connectable_socket(path, &md, euid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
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
        match Stream::connect(path) {
            Ok(_) => {
                return Err(io::Error::new(io::ErrorKind::AddrInUse, format!("a daemon is already listening on {}", path.display())));
            }
            // nobody is listening: this is what a crashed daemon leaves
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            // anything else (no permission to connect, a full backlog, ...) does not show that the socket is dead: leave it be
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("cannot tell whether a daemon is listening on {} ({e}); leaving it alone", path.display()),
                ));
            }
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
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// `<tmp>/deskhand-<uid>`: the directory a socket goes in when neither `$XDG_RUNTIME_DIR` nor a
    /// user-private `$TMPDIR` exists.
    pub fn fallback_dir() -> Option<PathBuf> {
        // an empty `$TMPDIR` is unset (`temp_dir` would hand back "", and the directory would be relative to the cwd)
        let tmp = std::env::temp_dir();
        let tmp = if tmp.as_os_str().is_empty() { PathBuf::from("/tmp") } else { tmp };
        Some(tmp.join(format!("deskhand-{}", euid())))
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
        // every mode bit, setuid/setgid/sticky included: a setgid 02700 directory is not the 0700 asked for
        if md.mode() & 0o7777 != 0o700 {
            return Err(io::Error::new(
                PermissionDenied,
                format!("{} has mode {:o}, not 0700; refusing to use it for the deskhand socket (chmod 700 it, or set DESKHAND_SOCKET / DESKHAND_BRIDGE)", dir.display(), md.mode() & 0o7777),
            ));
        }
        Ok(())
    }

    /// Whether `dir` is a directory this process could use as its socket directory as it is.
    pub fn is_private_dir(dir: &Path) -> bool {
        let dir = super::lexical_clean(dir);
        let dir = dir.as_path();
        std::fs::symlink_metadata(dir).is_ok_and(|md| check_private_dir(dir, &md, euid()).is_ok())
    }

    /// Whether `a` and `b` are the same directory: the same spelling, or the same device and inode (following
    /// links, so `x/sub/..` and `/tmp` vs `/private/tmp` agree).
    pub fn same_dir(a: &Path, b: &Path) -> bool {
        if a == b {
            return true;
        }
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.is_dir() && y.is_dir() && x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }

    pub fn verify_private_dir(dir: &Path) -> io::Result<()> {
        // `lstat("link/")` and `lstat("link/.")` follow the link: look at the path without them
        let dir = super::lexical_clean(dir);
        let dir = dir.as_path();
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
        let dir = super::lexical_clean(dir);
        let dir = dir.as_path();
        match std::fs::symlink_metadata(dir) {
            Ok(md) => check_private_dir(dir, &md, euid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let made = std::fs::DirBuilder::new().mode(0o700).create(dir);
                match made {
                    Ok(()) => {
                        // a caller's umask (0177, say) can only narrow the 0700 asked for, to an unusable 0600: set it
                        // outright, through a handle that refuses a link, so it is the directory just made and nothing else
                        use std::os::unix::fs::OpenOptionsExt;
                        if let Ok(f) = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY).open(dir) {
                            let _ = f.set_permissions(std::fs::Permissions::from_mode(0o700));
                        }
                    }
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
        // `lstat`: a symlink is never "ours and private", whatever it points at
        std::fs::symlink_metadata(path)
            .map(|m| !m.file_type().is_symlink() && m.uid() == euid() && m.mode() & 0o7777 == 0o600)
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
        /// Windows does not say who connected an `AF_UNIX` socket here: the user-only ACL on the socket is the guard.
        pub fn peer_cred(&self) -> super::PeerCred { super::PeerCred::default() }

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

    pub fn is_private_dir(_dir: &Path) -> bool {
        false
    }

    pub fn same_dir(a: &Path, b: &Path) -> bool {
        a == b
    }

    /// Windows keeps the ACL as the guard; there is no owner or symlink check on the path here.
    pub fn check_connect_target(_path: &Path) -> io::Result<()> {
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

    pub fn current_uid() -> Option<u32> { None }

    pub fn process_exe(_pid: u32) -> Option<super::ProcessExe> { None }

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
    use std::os::unix::fs::{symlink, DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::UnixListener;

    /// `umask` is process-wide: a test that narrows or widens it (it, or the fallback bind it exercises, runs
    /// under `umask(0o177)`, which turns a `mkdir 0700` in any other thread into an unusable `0600`) holds this
    /// for writing; every other test holds it for reading, so none of them runs inside such a window.
    static WIDE: std::sync::RwLock<()> = std::sync::RwLock::new(());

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

    /// A fresh private scratch directory (0700) for one test. Keep `name` short: on macOS `$TMPDIR` is already ~50
    /// bytes, and a socket's staging path (`<dir>/.dh-bind-<pid>-<16 hex>/s`) must fit in the 104 of `sun_path`, or
    /// the bind quietly takes the umask fallback (which is only safe in a test that holds `WIDE` for writing).
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dh-{}-{name}", std::process::id()));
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
        let _wide = WIDE.write().unwrap_or_else(|p| p.into_inner());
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
        let _wide = WIDE.write().unwrap_or_else(|p| p.into_inner());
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
        let _wide = WIDE.write().unwrap_or_else(|p| p.into_inner());
        let base = scratch("long");
        let cap = unsafe { std::mem::zeroed::<libc::sockaddr_un>() }.sun_path.len();
        // the socket path fits in sun_path (at its limit), the staging path (`.dh-bind-<pid>-<random>/s` beside it) does not
        let sock_name = "s.sock";
        let room = cap - 1 - (base.as_os_str().len() + 1 /* '/' */ + 1 /* '/' */ + sock_name.len());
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
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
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
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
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
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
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
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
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
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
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
        let _wide = WIDE.write().unwrap_or_else(|p| p.into_inner());
        let base = scratch("fb-create");
        let dir = base.join("deskhand-test");
        imp::ensure_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        // a second call accepts the directory it made
        imp::ensure_private_dir(&dir).unwrap();
        imp::verify_private_dir(&dir).unwrap();
        // even under a permissive umask
        let dir2 = base.join("deskhand-test2");
        let before = set_umask(0);
        let r = imp::ensure_private_dir(&dir2);
        set_umask(before);
        r.unwrap();
        assert_eq!(mode(&dir2), 0o700);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_fallback_directory_with_the_wrong_mode_fails_closed() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let base = scratch("fb-mode");
        for bad in [0o755, 0o750, 0o707, 0o777, 0o2700, 0o1700] {
            let dir = base.join(format!("d{bad:o}"));
            std::fs::create_dir(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(bad)).unwrap();
            let bad = std::fs::symlink_metadata(&dir).unwrap().mode() & 0o7777;
            if bad == 0o700 {
                continue; // the platform dropped a setgid/sticky bit it would not let us set: nothing to refuse
            }
            for r in [imp::ensure_private_dir(&dir), imp::verify_private_dir(&dir)] {
                let e = r.unwrap_err();
                assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{bad:o}: {e}");
                assert!(e.to_string().contains("not 0700"), "{e}");
            }
            assert_eq!(std::fs::symlink_metadata(&dir).unwrap().mode() & 0o7777, bad, "a wrong directory is refused, not silently chmod-ed");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_fallback_directory_that_is_a_symlink_or_a_file_or_foreign_fails_closed() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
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
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let base = scratch("fb-missing");
        imp::verify_private_dir(&base.join("absent")).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_runtime_dir_is_xdg_when_set_and_never_the_bare_temp_dir_otherwise() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        assert_eq!(runtime_dir_from(Some("/run/user/7".into()), None, false), PathBuf::from("/run/user/7"));
        // an empty value is unset, not "the current directory"
        let unset = runtime_dir_from(None, None, false);
        assert_eq!(runtime_dir_from(Some("".into()), None, false), unset);
        assert_ne!(unset, std::env::temp_dir(), "the shared temp dir must not be the default");
        assert_eq!(unset, std::env::temp_dir().join(format!("deskhand-{}", imp::euid())));
        assert_eq!(imp::fallback_dir(), Some(unset));
    }

    /// A directory with exactly `mode` (set after mkdir, so no umask narrows it).
    fn dir_with_mode(base: &Path, name: &str, mode: u32) -> PathBuf {
        let dir = base.join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        dir
    }

    #[test]
    fn macos_keeps_a_user_private_tmpdir_and_redirects_a_shared_one() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let base = scratch("tmpdir");
        let fallback = imp::fallback_dir().unwrap();
        // the usual macOS shape: /var/folders/xx/yyyy/T/ is a real directory, ours, 0700 (with the trailing slash `$TMPDIR` carries)
        let private = dir_with_mode(&base, "T", 0o700);
        let with_slash = PathBuf::from(format!("{}/", private.display()));
        // the slash is only spelling: the directory comes back without it, and is accepted
        assert!(imp::is_private_dir(&with_slash));
        assert_eq!(runtime_dir_from(None, Some(with_slash.clone().into_os_string()), true), private);
        assert_eq!(runtime_dir_from(None, Some(private.clone().into_os_string()), true), private);
        // a shared directory (TMPDIR=/tmp, 01777), a world-readable one, a setgid one, and a link to a private one are none of them private
        let shared = dir_with_mode(&base, "shared", 0o1777);
        let open = dir_with_mode(&base, "open", 0o755);
        let setgid = dir_with_mode(&base, "setgid", 0o2700);
        let link = base.join("link");
        symlink(&private, &link).unwrap();
        for bad in [shared, open, setgid, link, base.join("missing")] {
            // (a chmod that the platform did not honour, e.g. setgid for a foreign group, would leave a private dir: skip it)
            if bad.is_dir() && mode(&bad) == 0o700 && !std::fs::symlink_metadata(&bad).unwrap().file_type().is_symlink() {
                continue;
            }
            assert_eq!(runtime_dir_from(None, Some(bad.clone().into_os_string()), true), fallback, "{} must be redirected", bad.display());
        }
        // an unset or empty TMPDIR, and any TMPDIR off macOS, use the per-user directory too
        assert_eq!(runtime_dir_from(None, None, true), fallback);
        assert_eq!(runtime_dir_from(None, Some("".into()), true), fallback);
        assert_eq!(runtime_dir_from(None, Some(private.into_os_string()), false), fallback);
        // XDG_RUNTIME_DIR still wins, and is judged later (bind/connect), not here
        assert_eq!(runtime_dir_from(Some(base.join("shared").into_os_string()), None, true), base.join("shared"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_bad_xdg_runtime_dir_fails_closed_on_bind_and_connect_checks() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let base = scratch("xdg");
        let good = dir_with_mode(&base, "good", 0o700);
        let shared = dir_with_mode(&base, "shared", 0o1777);
        let real = dir_with_mode(&base, "real", 0o700);
        let link = base.join("link");
        symlink(&real, &link).unwrap();
        for create in [true, false] {
            let ok = guarded_dirs_from(Some(good.clone().into_os_string()), None);
            guard_parent(&good.join("deskhand.sock"), &ok, create).unwrap();
            for bad in [&shared, &link] {
                let dirs = guarded_dirs_from(Some(bad.clone().into_os_string()), None);
                let e = guard_parent(&bad.join("deskhand.sock"), &dirs, create).unwrap_err();
                assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
                assert!(e.to_string().contains("XDG_RUNTIME_DIR"), "the error names the cause: {e}");
            }
        }
        // a missing XDG directory is never created here (bind reports it), and an empty value means unset
        let missing = base.join("missing");
        let dirs = guarded_dirs_from(Some(missing.clone().into_os_string()), None);
        guard_parent(&missing.join("s.sock"), &dirs, true).unwrap();
        assert!(!missing.exists());
        assert!(guarded_dirs_from(Some("".into()), None).is_empty());
        // a socket anywhere else is the caller's choice
        let dirs = guarded_dirs_from(Some(shared.clone().into_os_string()), None);
        guard_parent(&good.join("s.sock"), &dirs, true).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_guard_cannot_be_bypassed_by_dotdot_or_symlink_aliases() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let base = scratch("alias");
        // a fallback directory that is wrong (0755), and aliases that all lead to it
        let fb = dir_with_mode(&base, "deskhand-1", 0o755);
        mkdir700(&fb.join("sub"));
        let alias = base.join("alias");
        symlink(&fb, &alias).unwrap();
        let dirs = vec![(fb.clone(), true)];
        for sneaky in [fb.join("sub").join("..").join("s.sock"), alias.join("s.sock"), base.join("deskhand-1/./s.sock")] {
            for create in [true, false] {
                let e = guard_parent(&sneaky, &dirs, create).expect_err(&format!("{} slipped through", sneaky.display()));
                assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
            }
        }
        // a symlink at the fallback path itself is refused even when it points at a perfectly private directory
        let real = dir_with_mode(&base, "real", 0o700);
        let fb_link = base.join("deskhand-2");
        symlink(&real, &fb_link).unwrap();
        let dirs = vec![(fb_link.clone(), true)];
        for p in [fb_link.join("s.sock"), real.join("s.sock")] {
            let e = guard_parent(&p, &dirs, true).unwrap_err();
            assert!(e.to_string().contains("symbolic link"), "{e}");
        }
        // an unrelated directory passes
        guard_parent(&real.join("s.sock"), &[(fb.clone(), true)], true).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn bind_in_a_private_directory_works_end_to_end() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let base = scratch("e2e");
        let dir = base.join("dx");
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
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let base = scratch("fb-connect");
        let dir = base.join("deskhand-y");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let sock = dir.join("deskhand.sock");
        let _l = UnixListener::bind(&sock).unwrap();
        // the directory is the fallback one and is wrong: fail closed, before connecting
        let fallback = vec![(dir.clone(), true)];
        let e = guard_parent(&sock, &fallback, false).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        // a socket anywhere else (an explicit DESKHAND_SOCKET) is the caller's choice and is not second-guessed
        guard_parent(&sock, &[(base.join("deskhand-other"), true)], false).unwrap();
        guard_parent(&sock, &[], false).unwrap();
        // once the directory is right, the same check passes
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        guard_parent(&sock, &fallback, false).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn connect_refuses_a_symlink_a_non_socket_and_a_foreign_socket_but_not_ours() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("connect-target");
        let real = dir.join("real.sock");
        let live = UnixListener::bind(&real).unwrap();
        // a real socket of ours connects (the listener's backlog takes it)
        Stream::connect(&real).unwrap();
        // a symlink to a live socket of ours: refused, though the target is perfectly good
        let link = dir.join("link.sock");
        symlink(&real, &link).unwrap();
        let e = Stream::connect(&link).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        assert!(e.to_string().contains("symbolic link"), "{e}");
        // a dangling link, a regular file and a directory
        let dangling = dir.join("dangling.sock");
        symlink(dir.join("nowhere"), &dangling).unwrap();
        assert!(Stream::connect(&dangling).unwrap_err().to_string().contains("symbolic link"));
        let file = dir.join("file.sock");
        std::fs::write(&file, "x").unwrap();
        let e = Stream::connect(&file).unwrap_err();
        assert!(e.to_string().contains("not a socket"), "{e}");
        let e = Stream::connect(&dir).unwrap_err();
        assert!(e.to_string().contains("not a socket"), "{e}");
        // owned by another user: the same socket, seen from a different euid
        let md = std::fs::symlink_metadata(&real).unwrap();
        imp::check_connectable_socket(&real, &md, imp::euid()).unwrap();
        let e = imp::check_connectable_socket(&real, &md, imp::euid().wrapping_add(1)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        assert!(e.to_string().contains("owned by uid"), "{e}");
        // a missing path is left to connect to report
        let e = Stream::connect(&dir.join("absent.sock")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound, "{e}");
        drop(live);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_bind_over_a_live_listener_fails_addr_in_use_and_leaves_the_first_working() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("race-live");
        let path = dir.join("s.sock");
        let first = bind(&path).unwrap();
        // `bind_raw` is what two daemons starting together both reach after `clear_stale` saw nothing there
        let e = imp::bind_raw(&path).map(|_| ()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse, "{e}");
        let e = bind(&path).map(|_| ()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse, "{e}");
        // the first listener is still the one behind the path, and still accepts
        Stream::connect(&path).unwrap();
        let (accepted, _) = (first.accept().map(|_| ()), ());
        accepted.unwrap();
        // no staging leftovers from the failed attempts
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from("s.sock")], "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dangling_symlink_at_the_path_survives_a_bind_that_got_past_the_check() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("race-link");
        let path = dir.join("s.sock");
        let nowhere = dir.join("nowhere");
        symlink(&nowhere, &path).unwrap();
        // straight to the bind step: a rename would have replaced the link
        let e = imp::bind_raw(&path).map(|_| ()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse, "{e}");
        assert_eq!(std::fs::read_link(&path).unwrap(), nowhere, "the link is untouched");
        assert!(!nowhere.exists());
        // and a regular file there is kept as well
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "keep").unwrap();
        assert_eq!(imp::bind_raw(&path).map(|_| ()).unwrap_err().kind(), io::ErrorKind::AddrInUse);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep");
        // the public entry point refuses all of it as well
        assert!(bind(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_linked_socket_is_one_name_0600_and_the_staged_name_is_gone() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("nlink");
        let path = dir.join("s.sock");
        let l = bind(&path).unwrap();
        let md = std::fs::symlink_metadata(&path).unwrap();
        assert_eq!(md.nlink(), 1, "the staged name is unlinked");
        assert_eq!(md.mode() & 0o7777, 0o600);
        drop(l);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_filesystem_without_hard_links_falls_back_to_the_umask_bind_never_a_rename() {
        let _wide = WIDE.write().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("nolink");
        let path = dir.join("s.sock");
        for code in [libc::EOPNOTSUPP, libc::ENOTSUP, libc::EPERM] {
            let l = imp::bind_staged(&path, |_, _| Err(io::Error::from_raw_os_error(code))).unwrap();
            assert_eq!(mode(&path), 0o600);
            let t = std::thread::spawn(move || l.accept().map(|_| ()));
            Stream::connect(&path).unwrap();
            t.join().unwrap().unwrap();
            std::fs::remove_file(&path).unwrap();
        }
        // the fallback does not clobber either: bind itself refuses an existing name
        let first = bind(&path).unwrap();
        let e = imp::bind_staged(&path, |_, _| Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP))).map(|_| ()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse, "{e}");
        drop(first);
        // an error that is not "cannot link" is reported, not papered over
        let e = imp::bind_staged(&dir.join("other.sock"), |_, _| Err(io::Error::from_raw_os_error(libc::EIO))).map(|_| ()).unwrap_err();
        assert_eq!(e.raw_os_error(), Some(libc::EIO));
        assert!(imp::link_unsupported(&io::Error::from_raw_os_error(libc::EOPNOTSUPP)));
        assert!(!imp::link_unsupported(&io::Error::from_raw_os_error(libc::EEXIST)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_live_socket_nobody_may_connect_to_is_not_taken_for_stale() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("mode0");
        let path = dir.join("s.sock");
        let live = UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let e = bind(&path).map(|_| ()).unwrap_err();
        // (as root, connect ignores the mode and finds the listener: AddrInUse; otherwise the connect is refused)
        assert!(matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::AddrInUse), "{e}");
        assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_socket(), "the socket must not be unlinked");
        assert_eq!(mode(&path), 0, "nor replaced");
        drop(live);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_stale_only_treats_connection_refused_as_stale_and_ignores_a_vanished_socket() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("stale-kinds");
        let path = dir.join("s.sock");
        // nothing there: fine
        imp::clear_stale(&path).unwrap();
        // refused (nobody listens): removed
        stale_socket(&path);
        imp::clear_stale(&path).unwrap();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn staging_names_carry_64_random_bits_and_a_squatted_name_is_never_adopted() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let a = imp::stage_name_for_test();
        let b = imp::stage_name_for_test();
        assert_ne!(a, b);
        let hex = a.rsplit('-').next().unwrap();
        assert_eq!(hex.len(), 16, "{a}");
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit()), "{a}");
        let dir = scratch("stage-names");
        let path = dir.join("s.sock");
        // our own live pid in a stage name that is a regular file, as a squatter would plant: never adopted, never removed
        let squat = dir.join(format!(".dh-bind-{}-0000000000000000", std::process::id()));
        std::fs::write(&squat, "squat").unwrap();
        let l = bind(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&squat).unwrap(), "squat");
        drop(l);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leftover_staging_directories_of_dead_processes_are_pruned_and_live_ones_kept() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("prune");
        // a pid nothing has (no child is spawned for this: a fork in a test thread leaks every listening socket
        // other tests have open at that instant into the child, and a leaked listener keeps accepting connects)
        let dead = (90_000..99_990).rev().find(|p| unsafe { libc::kill(*p, 0) } == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)).unwrap();
        let gone = dir.join(format!(".dh-bind-{dead}-1"));
        mkdir700(&gone);
        let stale = UnixListener::bind(gone.join("s")).unwrap();
        drop(stale);
        let gone_new = dir.join(format!(".dh-bind-{dead}-00ff00ff00ff00ff"));
        mkdir700(&gone_new);
        // our own pid is alive: kept; a foreign-looking name and a regular file are none of our business
        let mine = dir.join(format!(".dh-bind-{}-7", std::process::id()));
        mkdir700(&mine);
        let other = dir.join("keep-me");
        mkdir700(&other);
        let notdir = dir.join(format!(".dh-bind-{dead}-file"));
        std::fs::write(&notdir, "x").unwrap();
        let wide = dir.join(format!(".dh-bind-{dead}-wide"));
        std::fs::create_dir(&wide).unwrap();
        std::fs::set_permissions(&wide, std::fs::Permissions::from_mode(0o755)).unwrap();
        let l = bind(&dir.join("s.sock")).unwrap();
        assert!(!gone.exists() && !gone_new.exists(), "dead process's staging dirs are removed");
        assert!(mine.exists() && other.exists() && notdir.exists() && wide.exists());
        drop(l);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_owner_only_looks_at_the_path_itself_not_through_a_link() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("owner-only");
        let file = dir.join("f");
        std::fs::write(&file, "x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(is_owner_only(&file));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(!is_owner_only(&file));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.join("l");
        symlink(&file, &link).unwrap();
        assert!(!is_owner_only(&link), "a symlink is not owner-only, whatever it points at");
        assert!(!is_owner_only(&dir.join("absent")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lexical_clean_drops_trailing_slash_dot_and_repeats_but_keeps_dotdot_and_root() {
        for (raw, want) in [
            ("link/", "link"), ("link/.", "link"), ("link//", "link"), ("link/./", "link"), ("link/./.", "link"), ("a//b/", "a/b"),
            ("/", "/"), ("//", "/"), ("/.", "/"), ("/a/b/.", "/a/b"), ("./", "."), (".", "."), ("./link/", "./link"),
            ("a/..", "a/.."), ("a/../", "a/.."), ("a/b/../..", "a/b/../.."),
        ] {
            assert_eq!(lexical_clean(Path::new(raw)), PathBuf::from(want), "{raw}");
        }
        assert_eq!(lexical_clean(Path::new("")), PathBuf::new());
    }

    #[test]
    fn a_trailing_slash_dot_or_double_slash_cannot_hide_a_symlink() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let base = scratch("slashlink");
        let real = dir_with_mode(&base, "real", 0o700);
        let link = base.join("link");
        symlink(&real, &link).unwrap();
        let shapes = [format!("{}/", link.display()), format!("{}/.", link.display()), format!("{}//", link.display()), format!("{}/./", link.display())];
        for raw in &shapes {
            let dir = PathBuf::from(raw);
            // the raw `lstat` follows the link (this is the hole): the directory it points at looks perfectly private
            assert!(std::fs::symlink_metadata(&dir).unwrap().is_dir(), "{raw}: lstat follows a trailing slash");
            assert!(!imp::is_private_dir(&dir), "{raw}");
            for r in [imp::verify_private_dir(&dir), imp::ensure_private_dir(&dir)] {
                let e = r.expect_err(raw);
                assert!(e.to_string().contains("symbolic link"), "{raw}: {e}");
            }
            // as $XDG_RUNTIME_DIR: the default directory is the cleaned spelling, and bind and connect both refuse it
            let runtime = runtime_dir_from(Some(dir.clone().into_os_string()), None, false);
            assert_eq!(runtime, link, "{raw}");
            for create in [true, false] {
                let dirs = guarded_dirs_from(Some(dir.clone().into_os_string()), None);
                let e = guard_parent(&runtime.join("deskhand.sock"), &dirs, create).expect_err(raw);
                assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{raw}: {e}");
                assert!(e.to_string().contains("symbolic link") && e.to_string().contains("XDG_RUNTIME_DIR"), "{raw}: {e}");
                // an explicit socket path spelled through the same link is judged by the spelling it uses
                let e = guard_parent(&PathBuf::from(format!("{raw}/s.sock")), &dirs, create).expect_err(raw);
                assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{raw}: {e}");
            }
            // as macOS $TMPDIR: a link is no user-private directory, so the per-user one is used instead
            assert_eq!(runtime_dir_from(None, Some(dir.clone().into_os_string()), true), imp::fallback_dir().unwrap(), "{raw}");
            assert!(std::fs::read_dir(&real).unwrap().next().is_none(), "{raw}: something was created in the link's target");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_normal_directory_with_a_trailing_slash_is_still_accepted() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let base = scratch("slashok");
        // the real macOS shape: $TMPDIR=/var/folders/xx/yyyy/T/ (a 0700 directory, ours, with the slash)
        let t = dir_with_mode(&base, "T", 0o700);
        for raw in [format!("{}/", t.display()), format!("{}/.", t.display()), format!("{}//", t.display())] {
            let dir = PathBuf::from(&raw);
            assert!(imp::is_private_dir(&dir), "{raw}");
            imp::verify_private_dir(&dir).unwrap();
            imp::ensure_private_dir(&dir).unwrap();
            assert_eq!(runtime_dir_from(Some(dir.clone().into_os_string()), None, false), t, "{raw}");
            assert_eq!(runtime_dir_from(None, Some(dir.clone().into_os_string()), true), t, "{raw}");
            let dirs = guarded_dirs_from(Some(dir.clone().into_os_string()), None);
            guard_parent(&t.join("deskhand.sock"), &dirs, true).unwrap();
            guard_parent(&PathBuf::from(format!("{raw}/s.sock")), &dirs, false).unwrap();
        }
        // a socket path spelled with a trailing-slash directory binds and connects
        let sock = PathBuf::from(format!("{}//deskhand.sock", t.display()));
        let l = bind(&sock).unwrap();
        let t2 = std::thread::spawn(move || l.accept().map(|_| ()));
        Stream::connect(&sock).unwrap();
        t2.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_created_directory_is_0700_even_under_a_umask_that_would_make_it_0600() {
        let _wide = WIDE.write().unwrap_or_else(|p| p.into_inner());
        let base = scratch("umask177");
        let dir = base.join("deskhand-u");
        let before = set_umask(0o177);
        let r = imp::ensure_private_dir(&dir);
        set_umask(before);
        r.unwrap();
        assert_eq!(mode(&dir), 0o700);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_umask_comes_back_after_the_fallback_bind() {
        let _wide = WIDE.write().unwrap_or_else(|p| p.into_inner());
        let base = scratch("umask-back");
        let before = set_umask(0o022);
        let l = imp::bind_umask(&base.join("u.sock"));
        let after = set_umask(before);
        l.unwrap();
        assert_eq!(after, 0o022, "bind_umask left the process umask changed");
        assert_eq!(mode(&base.join("u.sock")), 0o600);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_explicit_socket_path_through_a_link_to_the_guarded_directory_is_refused() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let base = scratch("viaLink");
        let real = dir_with_mode(&base, "real", 0o700);
        let link = base.join("link");
        symlink(&real, &link).unwrap();
        // $XDG_RUNTIME_DIR is fine; DESKHAND_SOCKET goes in through a link to it: the real parent is a link, not a directory
        let dirs = guarded_dirs_from(Some(real.clone().into_os_string()), None);
        guard_parent(&real.join("s.sock"), &dirs, false).unwrap();
        let e = guard_parent(&link.join("s.sock"), &dirs, false).unwrap_err();
        assert!(e.to_string().contains("symbolic link"), "{e}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn pruning_removes_only_a_socket_of_ours_and_only_an_empty_directory() {
        let _shared = WIDE.read().unwrap_or_else(|p| p.into_inner());
        let dir = scratch("prune2");
        let dead = (90_000..99_990).rev().find(|p| unsafe { libc::kill(*p, 0) } == -1 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)).unwrap();
        // something else is in the directory beside `s`: the directory stays (and so does the other file)
        let other_content = dir.join(format!(".dh-bind-{dead}-a"));
        mkdir700(&other_content);
        std::fs::write(other_content.join("precious"), "x").unwrap();
        // `s` is a regular file, not a socket: not removed, so neither is the directory
        let not_socket = dir.join(format!(".dh-bind-{dead}-b"));
        mkdir700(&not_socket);
        std::fs::write(not_socket.join("s"), "x").unwrap();
        // `s` is a symlink to a file elsewhere: never followed or removed
        let victim = dir.join("victim");
        std::fs::write(&victim, "x").unwrap();
        let linked = dir.join(format!(".dh-bind-{dead}-c"));
        mkdir700(&linked);
        symlink(&victim, linked.join("s")).unwrap();
        // a real staged socket, nothing else: both go
        let clean = dir.join(format!(".dh-bind-{dead}-d"));
        mkdir700(&clean);
        drop(UnixListener::bind(clean.join("s")).unwrap());
        imp::prune_stale_stages(&dir);
        assert!(other_content.join("precious").exists() && other_content.exists());
        assert!(not_socket.join("s").exists() && not_socket.exists());
        assert!(victim.exists() && std::fs::symlink_metadata(linked.join("s")).is_ok() && linked.exists());
        assert!(!clean.exists(), "a staged socket of a dead process and its directory are removed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
