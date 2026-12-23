//! Who may be the browser's native host on the bridge socket (audit finding B1, the peer-authentication part).
//!
//! The bridge socket is private to the user (`0600`, in a verified `0700` directory), so another user cannot connect. What is
//! left is a process of the **same** user. Three checks stand between it and the extension's commands, and every one must
//! pass; any doubt refuses:
//!
//! 1. **The user.** The kernel names the peer's uid (macOS `LOCAL_PEERCRED`, Linux `SO_PEERCRED`); it must be the daemon's.
//! 2. **The program.** The kernel names the peer's process; its executable must be the native host a browser would launch: a
//!    file named in a `dev.deskhand.engine` manifest in a browser's own manifest directory, or the host next to the daemon's own
//!    executable. The path and the file's identity (device and inode) must both match, and a host binary that was deleted or
//!    replaced after it started is refused.
//! 3. **The session secret.** The daemon makes a random secret when it starts and writes it to a `0600` file next to the
//!    socket. The first line a host sends is that secret. An older host, which sends `hello` first, is refused.
//!
//! What this does **not** give: a boundary against malware that already runs as the user. It can read the secret file,
//! edit the manifests, replace the host binary, or drive the real host through its stdin. The checks close the other
//! cases: a stray or hostile process that merely finds the socket, a program that connects blindly, a process of another
//! user, and a host from before this change. See docs/trust.md. On Windows the kernel does not say who connected, so only
//! the secret (in a user-only file) and the socket's user-only ACL apply.
use crate::install::{Browser, HOST_NAME};
use deskhand_rpc::{PeerCred, ProcessExe, Stream};
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// How long a peer has to complete the handshake (its secret and its `hello`) before it is cut off.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// The longest first line (the secret) the daemon reads from an unauthenticated peer.
pub const MAX_AUTH_LINE: u64 = 4096;
/// The longest `hello` line the daemon reads.
pub const MAX_HELLO_LINE: u64 = 64 * 1024;

/// Where the session secret lives: the bridge socket's path with `.token` added.
pub fn token_path(bridge: &Path) -> PathBuf {
    let mut name = bridge.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| "deskhand-bridge.sock".into());
    name.push(".token");
    bridge.with_file_name(name)
}

/// 256 random bits from the operating system, as hex.
fn new_secret() -> io::Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| io::Error::other(format!("no random numbers from the operating system: {e}")))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// The first line a host sends: the session secret.
pub fn auth_line(secret: &str) -> String {
    format!("{}\n", json!({"type": "auth", "v": 1, "secret": secret}))
}

/// A comparison whose time does not depend on where two secrets first differ.
fn same_secret(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

#[cfg(unix)]
fn file_id(md: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (md.dev(), md.ino())
}
#[cfg(not(unix))]
fn file_id(_md: &std::fs::Metadata) -> (u64, u64) { (0, 0) }

/// The token file, removed again when the daemon stops (only if it is still the file this daemon wrote).
pub struct TokenFile {
    path: PathBuf,
    id: (u64, u64),
}

impl TokenFile {
    pub fn path(&self) -> &Path { &self.path }
}

impl Drop for TokenFile {
    fn drop(&mut self) {
        if std::fs::symlink_metadata(&self.path).is_ok_and(|md| md.is_file() && file_id(&md) == self.id) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Write `secret` to `path`, readable by this user only from the first byte, replacing an earlier token of this user's.
/// It is written under a random name made with `create_new` and then renamed over `path`, so a file or symlink that
/// someone planted at `path` is replaced, never followed or written through, and a host never reads a half-written
/// secret. Fails (so the daemon does not start the bridge) if it cannot.
pub fn write_token(path: &Path, secret: &str) -> io::Result<TokenFile> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let stage = dir.join(format!(".dh-token-{}-{}", std::process::id(), &new_secret()?[..16]));
    let made = (|| {
        let mut f = {
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600); // create_new is O_EXCL: it fails on anything at the name, a symlink included
            }
            o.open(&stage)?
        };
        // Windows: the file gets a user-only ACL while it is still empty
        deskhand_rpc::make_private(&stage, 0o600)?;
        f.write_all(secret.as_bytes())?;
        f.sync_all()?;
        drop(f);
        let id = file_id(&std::fs::symlink_metadata(&stage)?);
        std::fs::rename(&stage, path)?;
        Ok(TokenFile { path: path.to_path_buf(), id })
    })();
    if made.is_err() {
        let _ = std::fs::remove_file(&stage);
    }
    made.map_err(|e: io::Error| io::Error::new(e.kind(), format!("cannot write the bridge's session secret to {}: {e}", path.display())))
}

/// Read the session secret the way a host must: only from a regular file of this user's, closed to everyone else, never
/// through a symlink, and not oversized. Anything else is an error (the host then does not connect).
pub fn read_token(path: &Path) -> io::Result<String> {
    let bad = |m: String| io::Error::new(io::ErrorKind::PermissionDenied, m);
    let md = std::fs::symlink_metadata(path).map_err(|e| if e.kind() == io::ErrorKind::NotFound {
        io::Error::new(io::ErrorKind::NotFound, format!("no session secret at {}: the daemon is not running with --browser-bridge, or it is an older one", path.display()))
    } else { e })?;
    check_token_metadata(path, &md).map_err(bad)?;
    let mut f = std::fs::File::open(path)?;
    // the file we opened is the file we checked
    let md2 = f.metadata()?;
    if file_id(&md) != file_id(&md2) { return Err(bad(format!("{} changed while it was being read", path.display()))); }
    check_token_metadata(path, &md2).map_err(bad)?;
    let mut s = String::new();
    (&mut f).take(1024).read_to_string(&mut s)?;
    let s = s.trim().to_string();
    if s.len() < 32 { return Err(bad(format!("{} does not hold a session secret", path.display()))); }
    Ok(s)
}

fn check_token_metadata(path: &Path, md: &std::fs::Metadata) -> Result<(), String> {
    if !md.is_file() { return Err(format!("refusing to read {}: it is not a regular file (a symlink or something else was put there)", path.display())); }
    if md.len() > 1024 { return Err(format!("refusing to read {}: it is far too big for a session secret", path.display())); }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let me = deskhand_rpc::current_uid().unwrap_or(u32::MAX);
        if md.uid() != me { return Err(format!("refusing to read {}: it is owned by uid {}, not by this user (uid {me})", path.display(), md.uid())); }
        if md.mode() & 0o077 != 0 { return Err(format!("refusing to read {}: its mode is {:o}, others can read or change it", path.display(), md.mode() & 0o7777)); }
    }
    Ok(())
}

/// What the kernel says about the process that connected: the user and process ids and the program it runs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PeerFacts {
    pub cred: PeerCred,
    pub exe: Option<ProcessExe>,
}

impl PeerFacts {
    /// Ask the kernel about the process on `stream`'s other end.
    pub fn probe(stream: &Stream) -> Self {
        let cred = stream.peer_cred();
        let exe = cred.pid.and_then(deskhand_rpc::process_exe);
        Self { cred, exe }
    }
}

/// Why a peer was refused. Never carries the secret, the presented secret, or anything the peer sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Another user's process.
    WrongUser { peer: u32, ours: u32 },
    /// The platform says it can name the peer, and did not.
    PeerUnknown,
    /// A process of ours, but not the program a browser launches.
    NotTheHost { exe: Option<String> },
    /// The first line was not the secret (an older host sends `hello`; anything else is a stranger).
    NoSecret,
    /// A secret that is not this daemon's.
    BadSecret,
    /// The handshake did not finish in time.
    Timeout,
    /// The process on the socket changed between the checks (a descriptor was handed on).
    PeerChanged,
}

impl Refusal {
    /// A short stable word, for the audit log and for tests.
    pub fn code(&self) -> &'static str {
        match self {
            Self::WrongUser { .. } => "wrong_user",
            Self::PeerUnknown => "peer_unknown",
            Self::NotTheHost { .. } => "not_the_host",
            Self::NoSecret => "no_secret",
            Self::BadSecret => "bad_secret",
            Self::Timeout => "timeout",
            Self::PeerChanged => "peer_changed",
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Self::WrongUser { peer, ours } => format!("the peer runs as uid {peer}, the daemon as uid {ours}"),
            Self::PeerUnknown => "the kernel could not say who connected".into(),
            Self::NotTheHost { exe: Some(e) } => format!("the peer runs {e}, which is not an installed deskhand native host"),
            Self::NotTheHost { exe: None } => "the kernel could not name the peer's program".into(),
            Self::NoSecret => "the peer did not start with the session secret (a host installed before this daemon's version needs `deskhand browser install` again)".into(),
            Self::BadSecret => "the peer's session secret is not this daemon's".into(),
            Self::Timeout => "the peer did not finish its handshake in time".into(),
            Self::PeerChanged => "the process on the socket changed during the handshake".into(),
        }
    }
}

type Probe = Arc<dyn Fn(&Stream) -> PeerFacts + Send + Sync>;
type Hosts = Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>;

/// The bridge's rules for who may connect. A bridge with none accepts nobody.
#[derive(Clone)]
pub struct BridgeAuth {
    secret: Arc<str>,
    uid: Option<u32>,
    hosts: Hosts,
    probe: Probe,
}

impl std::fmt::Debug for BridgeAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("BridgeAuth") }
}

impl BridgeAuth {
    /// The rules for a daemon that has just made `secret`: this user, the hosts the browsers are set up to launch.
    pub fn new(secret: String) -> Self {
        Self { secret: secret.into(), uid: deskhand_rpc::current_uid(), hosts: Arc::new(installed_hosts), probe: Arc::new(PeerFacts::probe) }
    }

    /// Make a fresh secret, write it to `token`, and return the rules together with the file (keep it until the daemon stops).
    pub fn create(token: &Path) -> io::Result<(Self, TokenFile)> {
        let secret = new_secret()?;
        let file = write_token(token, &secret)?;
        Ok((Self::new(secret), file))
    }

    /// Replace the list of host programs that may connect. For tests, and for a daemon that is told where its host is.
    pub fn with_hosts(mut self, hosts: impl Fn() -> Vec<PathBuf> + Send + Sync + 'static) -> Self { self.hosts = Arc::new(hosts); self }

    /// Also accept these host programs (`deskhand daemon --bridge-host`): for a host installed where no browser reads its manifest.
    pub fn with_extra_hosts(mut self, extra: Vec<PathBuf>) -> Self {
        let base = Arc::clone(&self.hosts);
        self.hosts = Arc::new(move || { let mut v = base(); v.extend(extra.iter().cloned()); v });
        self
    }

    /// Replace how the kernel is asked about a peer. For tests only: a daemon always asks the kernel.
    #[doc(hidden)]
    pub fn with_probe(mut self, probe: impl Fn(&Stream) -> PeerFacts + Send + Sync + 'static) -> Self { self.probe = Arc::new(probe); self }

    /// Rules for a test whose "hosts" are threads of the test process: the real checks, with the test program as the one host.
    #[doc(hidden)]
    pub fn for_tests(secret: &str) -> Self {
        Self::new(secret.to_string()).with_hosts(|| std::env::current_exe().into_iter().collect())
    }

    /// The first line a host that holds `secret`'s file sends.
    #[doc(hidden)]
    pub fn secret_for_tests(&self) -> &str { &self.secret }

    pub(crate) fn probe(&self, stream: &Stream) -> PeerFacts { (self.probe)(stream) }

    /// Is the program on the other end a host of ours? (The user and the executable; the secret is [`Self::judge_line`].)
    pub fn judge_peer(&self, facts: &PeerFacts) -> Result<(), Refusal> {
        // Windows cannot say who connected: the socket's user-only ACL and the secret are what apply there
        if cfg!(windows) { return Ok(()); }
        let (Some(peer), Some(ours)) = (facts.cred.uid, self.uid) else { return Err(Refusal::PeerUnknown) };
        if peer != ours { return Err(Refusal::WrongUser { peer, ours }); }
        let Some(exe) = &facts.exe else { return Err(Refusal::NotTheHost { exe: None }) };
        let shown = || Some(exe.path.display().to_string());
        if exe.deleted { return Err(Refusal::NotTheHost { exe: shown() }); }
        let running = std::fs::canonicalize(&exe.path).ok();
        let is_host = (self.hosts)().into_iter().any(|h| {
            let (Ok(real), Ok(md)) = (std::fs::canonicalize(&h), std::fs::metadata(&h)) else { return false };
            running.as_deref() == Some(real.as_path()) && file_id(&md) == (exe.dev, exe.ino)
        });
        if is_host { Ok(()) } else { Err(Refusal::NotTheHost { exe: shown() }) }
    }

    /// Is `line` the session secret, sent the way a host sends it?
    pub fn judge_line(&self, line: &str) -> Result<(), Refusal> {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { return Err(Refusal::NoSecret) };
        if v.get("type").and_then(Value::as_str) != Some("auth") { return Err(Refusal::NoSecret); }
        match v.get("secret").and_then(Value::as_str) {
            Some(s) if same_secret(s, &self.secret) => Ok(()),
            Some(_) => Err(Refusal::BadSecret),
            None => Err(Refusal::NoSecret),
        }
    }
}

/// The host programs a browser would launch for us: the `path` in each browser's `dev.deskhand.engine` manifest, and the
/// host that sits next to this program (a build or an install that keeps them together). Read each time, so an install made
/// after the daemon started is honoured.
pub fn installed_hosts() -> Vec<PathBuf> {
    let mut v = vec![];
    for b in [Browser::Chrome, Browser::Chromium, Browser::Firefox] {
        let Some(dir) = b.manifest_dir() else { continue };
        let Ok(text) = std::fs::read_to_string(dir.join(format!("{HOST_NAME}.json"))) else { continue };
        let Ok(m) = serde_json::from_str::<Value>(&text) else { continue };
        if m.get("name").and_then(Value::as_str) != Some(HOST_NAME) { continue; }
        if let Some(p) = m.get("path").and_then(Value::as_str) { v.push(PathBuf::from(p)); }
    }
    if let Ok(me) = std::env::current_exe() {
        v.push(me.with_file_name(if cfg!(windows) { "deskhand-browser-host.exe" } else { "deskhand-browser-host" }));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn facts(uid: u32, exe: Option<&Path>) -> PeerFacts {
        let exe = exe.map(|p| {
            let md = std::fs::metadata(p).unwrap();
            let (dev, ino) = file_id(&md);
            ProcessExe { path: p.to_path_buf(), dev, ino, deleted: false }
        });
        PeerFacts { cred: PeerCred { uid: Some(uid), pid: Some(1) }, exe }
    }

    #[cfg(unix)]
    fn me() -> PathBuf { std::env::current_exe().unwrap() }

    #[cfg(unix)]
    fn rules() -> BridgeAuth { BridgeAuth::new("s".repeat(64)).with_hosts(|| vec![me()]) }

    #[test]
    #[cfg(unix)]
    fn the_installed_host_of_this_user_passes() {
        let uid = deskhand_rpc::current_uid().unwrap();
        assert_eq!(rules().judge_peer(&facts(uid, Some(&me()))), Ok(()));
    }

    #[test]
    #[cfg(unix)]
    fn another_user_is_refused_even_when_it_runs_the_host() {
        let uid = deskhand_rpc::current_uid().unwrap();
        let r = rules().judge_peer(&facts(uid.wrapping_add(1), Some(&me())));
        assert_eq!(r, Err(Refusal::WrongUser { peer: uid.wrapping_add(1), ours: uid }));
    }

    #[test]
    #[cfg(unix)]
    fn a_program_that_is_not_the_host_is_refused() {
        let uid = deskhand_rpc::current_uid().unwrap();
        let other = std::env::current_dir().unwrap().join("Cargo.toml"); // a file that exists and is not on the list
        assert!(matches!(rules().judge_peer(&facts(uid, Some(&other))), Err(Refusal::NotTheHost { .. })));
    }

    #[test]
    #[cfg(unix)]
    fn the_right_path_with_the_wrong_file_is_refused() {
        // same path, but the file the process runs is another one (an inode that is not the host's)
        let uid = deskhand_rpc::current_uid().unwrap();
        let mut f = facts(uid, Some(&me()));
        f.exe.as_mut().unwrap().ino ^= 1;
        assert!(matches!(rules().judge_peer(&f), Err(Refusal::NotTheHost { .. })));
        // and a host that was deleted or replaced after it started
        let mut f = facts(uid, Some(&me()));
        f.exe.as_mut().unwrap().deleted = true;
        assert!(matches!(rules().judge_peer(&f), Err(Refusal::NotTheHost { .. })));
    }

    #[test]
    #[cfg(unix)]
    fn the_same_file_under_another_path_is_refused() {
        // a hard link to the host is the same file by device and inode, but it is not the path an install names
        let uid = deskhand_rpc::current_uid().unwrap();
        let link = me().with_file_name(format!("dh-hardlink-{}", std::process::id()));
        let _ = std::fs::remove_file(&link);
        if std::fs::hard_link(me(), &link).is_err() { return; } // no hard links here: nothing to show
        let r = rules().judge_peer(&facts(uid, Some(&link)));
        let _ = std::fs::remove_file(&link);
        assert!(matches!(r, Err(Refusal::NotTheHost { .. })), "{r:?}");
    }

    #[test]
    #[cfg(unix)]
    fn a_peer_the_kernel_cannot_name_is_refused() {
        let uid = deskhand_rpc::current_uid().unwrap();
        assert_eq!(rules().judge_peer(&PeerFacts::default()), Err(Refusal::PeerUnknown));
        assert!(matches!(rules().judge_peer(&facts(uid, None)), Err(Refusal::NotTheHost { exe: None })));
        // an empty list of hosts names nobody
        let none = BridgeAuth::new("s".repeat(64)).with_hosts(Vec::new);
        assert!(matches!(none.judge_peer(&facts(uid, Some(&me()))), Err(Refusal::NotTheHost { .. })));
    }

    #[test]
    #[cfg(unix)]
    fn extra_hosts_add_to_the_list_and_nothing_else_does() {
        let uid = deskhand_rpc::current_uid().unwrap();
        let none = BridgeAuth::new("s".repeat(64)).with_hosts(Vec::new);
        assert!(none.judge_peer(&facts(uid, Some(&me()))).is_err());
        assert_eq!(none.with_extra_hosts(vec![me()]).judge_peer(&facts(uid, Some(&me()))), Ok(()));
    }

    #[test]
    fn only_the_secret_passes() {
        let a = BridgeAuth::new("abc".repeat(22));
        assert_eq!(a.judge_line(&auth_line(&"abc".repeat(22))), Ok(()));
        assert_eq!(a.judge_line(&auth_line("nope")), Err(Refusal::BadSecret));
        assert_eq!(a.judge_line(&auth_line("")), Err(Refusal::BadSecret));
        assert_eq!(a.judge_line(&auth_line(&"abc".repeat(21))), Err(Refusal::BadSecret), "a prefix of the secret is not the secret");
        let padded = format!("{}\0", "abc".repeat(22));
        assert_eq!(a.judge_line(&auth_line(&padded)), Err(Refusal::BadSecret), "the secret with a NUL after it is not the secret");
        assert_eq!(a.judge_line(r#"{"type":"hello","browser":"chrome"}"#), Err(Refusal::NoSecret), "an older host starts with hello");
        assert_eq!(a.judge_line("not json"), Err(Refusal::NoSecret));
        assert_eq!(a.judge_line(r#"{"type":"auth"}"#), Err(Refusal::NoSecret));
        assert_eq!(a.judge_line(r#"{"type":"auth","secret":5}"#), Err(Refusal::NoSecret));
    }

    #[test]
    fn secrets_are_random_and_long() {
        let (a, b) = (new_secret().unwrap(), new_secret().unwrap());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }

    #[test]
    fn the_token_path_sits_next_to_the_socket() {
        assert_eq!(token_path(Path::new("/run/u/deskhand-bridge.sock")), PathBuf::from("/run/u/deskhand-bridge.sock.token"));
    }

    #[cfg(unix)]
    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dh-peer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    #[cfg(unix)]
    fn the_token_is_private_from_the_first_byte_and_round_trips() {
        use std::os::unix::fs::PermissionsExt;
        let d = scratch("rt");
        let p = d.join("b.sock.token");
        let secret = new_secret().unwrap();
        let t = write_token(&p, &secret).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(read_token(&p).unwrap(), secret);
        drop(t);
        assert!(!p.exists(), "the daemon removes its token when it stops");
        // no staging file is left behind
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    #[cfg(unix)]
    fn a_planted_token_is_replaced_not_followed_and_a_bad_one_is_not_read() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let d = scratch("plant");
        let victim = d.join("victim");
        std::fs::write(&victim, "keep me").unwrap();
        let p = d.join("b.sock.token");
        symlink(&victim, &p).unwrap();
        // reading through a symlink is refused
        assert!(read_token(&p).is_err());
        // writing replaces the link and leaves what it pointed at alone
        let t = write_token(&p, &"a".repeat(64)).unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
        assert_eq!(read_token(&p).unwrap(), "a".repeat(64));
        // a token that others can read is not trusted
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_token(&p).unwrap_err().to_string().contains("others can read"));
        // a missing one is its own error
        drop(t);
        let _ = std::fs::remove_file(&p);
        assert_eq!(read_token(&p).unwrap_err().kind(), io::ErrorKind::NotFound);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn manifests_name_the_hosts() {
        // the host next to this program is always listed; manifests add to it
        assert!(installed_hosts().iter().any(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("deskhand-browser-host"))));
    }
}
