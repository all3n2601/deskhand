//! Policy hot reload (R4.1). The daemon and an in-process `deskhand mcp` read their `--policy-file` again when it changes and
//! swap the new policy in whole, without a restart.
//!
//! The rules, all fail-closed:
//!
//! * **What is compared is the content.** Each poll reads the file (it is small: one over 256 KiB is not a policy file) and
//!   hashes it; a different SHA-256 is a change, whatever the modification time says.
//! * **One swap.** The new file is parsed and merged with the command-line flags exactly as at startup (`PolicyFlags::with_file`),
//!   and the result replaces the old policy in one step under the engine's lock: no call ever sees half of each.
//! * **An invalid edit blocks everything.** A file that cannot be read, cannot be parsed, or names something this build does
//!   not know makes the policy broken (every app, every capability denied) until a valid file is saved. The previous good
//!   policy is deliberately NOT kept: whoever edited the file meant to change the rules, and silently going on under the old
//!   ones would hide that their change did not take; and the old rules may be the very thing they were tightening. A broken
//!   policy can never widen access.
//! * **Every reload is written down**, with the old and the new hash and whether it was applied or found invalid (the daemon's
//!   audit log; stderr for an in-process `mcp`, which has no audit log).
//! * **Requests parked on `ask` are judged again.** One the new policy refuses (the app or a capability it needs is now denied, or
//!   the policy is broken) is withdrawn: denied, `decided_by` `policy reload: ...`. A reload never approves anything.
use crate::{AskRules, CapRules, ForegroundRule, Policy, PolicyFile, RiskyMode};
use std::path::{Path, PathBuf};

/// The largest watched policy file read: `crate::MAX_POLICY_BYTES` (256 KiB), the one limit `PolicyFile::parse` and the startup
/// read keep too. A bigger file is invalid (and blocks everything), not truncated.
const MAX_FILE_BYTES: usize = crate::MAX_POLICY_BYTES;

/// The rules given on the command line, before any policy file: what every reload is merged with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyFlags {
    pub allow: Option<Vec<String>>,
    pub deny: Vec<String>,
    pub ask: AskRules,
    pub risky: RiskyMode,
    pub foreground: Option<ForegroundRule>,
}

/// Flags and file merged: what the engine runs under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    pub allow: Option<Vec<String>>,
    pub deny: Vec<String>,
    pub ask: AskRules,
    pub caps: CapRules,
    pub risky: RiskyMode,
    pub foreground: ForegroundRule,
    /// The file's version (0: no file).
    pub version: u32,
}

impl Effective {
    pub fn policy(&self) -> Policy {
        Policy::new(self.allow.clone(), self.deny.clone()).with_ask(self.ask.clone()).with_capabilities(self.caps.clone())
    }
}

impl PolicyFlags {
    /// Merge a policy file into the flags, the one way startup and every reload do it: an allow-list from both is the apps on
    /// both (the stricter), deny and ask entries from either count, `ask.risky` raises `--risky allow` to ask, and the stricter
    /// foreground rule wins. The capability matrix comes from the file only (there is no flag for it).
    pub fn with_file(&self, f: Option<PolicyFile>) -> Result<Effective, String> {
        // the flags' own app lists are held to what a file's are: an entry that can match no app is refused, not a rule about nothing
        if let Some(a) = &self.allow { crate::apps::check_app_entries("--allow", a)?; }
        crate::apps::check_app_entries("--deny", &self.deny)?;
        let mut allow = self.allow.clone();
        let mut deny = self.deny.clone();
        let mut ask = self.ask.clone();
        let mut risky = self.risky;
        let mut foreground = self.foreground;
        let (mut caps, mut version) = (CapRules::default(), 0);
        if let Some(f) = f {
            allow = match (allow.take(), f.allow) {
                (Some(a), Some(b)) => Some(a.into_iter().filter(|x| b.contains(x)).collect()),
                (a, b) => a.or(b),
            };
            for d in f.deny { if !deny.contains(&d) { deny.push(d); } }
            ask = ask.merged(f.ask);
            if f.risky_ask && risky == RiskyMode::Allow { risky = RiskyMode::Ask; }
            foreground = match (foreground, f.foreground) { (Some(a), Some(b)) => Some(a.stricter(b)), (a, b) => a.or(b) };
            caps = f.caps;
            version = f.version;
        }
        let ask = ask.validated().map_err(|e| format!("--ask-actions / ask: {e}"))?;
        Ok(Effective { allow, deny, ask, caps, risky, foreground: foreground.unwrap_or_default(), version })
    }
}

/// `sha256:<64 hex>` of a policy file's bytes: how the audit log names a version of the file.
/// A policy file's name without its folder, quoted as `shown` quotes names (the folder can name the user).
pub fn file_name(path: &Path) -> String { crate::shown(&path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())) }

pub fn policy_hash(bytes: &[u8]) -> String { format!("sha256:{}", crate::sha256::hex(bytes)) }

/// Why another account could change the policy file, if it could (Unix): the file must belong to this user (or root) and be
/// writable by its owner only, and the folder it is in, and the folder of every link on the way to it, must be this user's (or
/// root's) and not writable by group or others unless sticky (as `/tmp` is, where nobody can replace a file they do not own).
/// Anything that cannot be looked at counts as open to others. A file the rules come from must not be one someone else can rewrite,
/// now that a rewrite takes effect without a restart. Windows: not checked (its access lists are not read; see docs/policy.md).
pub fn others_can_write(path: &Path, opened: &std::fs::File) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // the file read is the one judged (its own metadata, not a second look up of the path that could find another file), and
        // anything that cannot be looked at counts as open to others: fail closed
        let unknown = |what: &str| Some(format!("{what} cannot be checked, so it is treated as open to other users"));
        let Ok(m) = opened.metadata() else { return unknown("who can change it") };
        let me = crate::secrets::current_uid();
        if m.uid() != me && m.uid() != 0 { return Some(format!("it belongs to another user (uid {}): a policy file must be the user's own", m.uid())); }
        if m.mode() & 0o022 != 0 { return Some(format!("it can be changed by other users (mode {:o}): make it writable by its owner only (chmod go-w)", m.mode() & 0o777)); }
        let Ok(real) = std::fs::canonicalize(path) else { return unknown("the folder it is in") };
        match std::fs::metadata(&real) {
            Ok(r) if r.dev() == m.dev() && r.ino() == m.ino() => {}
            _ => return Some("it was replaced while it was read: it is read again at the next look".into()),
        }
        // the folder the file is in, and the folder of every link on the way to it (whoever can write a link's folder can point
        // the link elsewhere): each must be this user's or root's, and not writable by others unless sticky (as /tmp)
        let abs = |p: &Path| if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().map(|d| d.join(p)).unwrap_or_else(|_| p.to_path_buf()) };
        let mut folders = vec![real.parent().map(Path::to_path_buf), abs(path).parent().map(Path::to_path_buf)];
        // every link on the way, a folder's or the file's, one component at a time: each must be this user's or root's (a sticky
        // folder keeps others from replacing a link they do not own, not from repointing their own), and so must its folder
        let mut rest: std::collections::VecDeque<std::ffi::OsString> = abs(path).components().map(|c| c.as_os_str().to_owned()).collect();
        let mut done = PathBuf::new();
        let mut hops = 0;
        while let Some(part) = rest.pop_front() {
            if part == "/" { done = PathBuf::from("/"); continue; }
            if part == "." { continue; }
            if part == ".." { done.pop(); continue; }
            let next = done.join(&part);
            let Ok(l) = std::fs::symlink_metadata(&next) else { return unknown("the path to it") };
            if !l.file_type().is_symlink() { done = next; continue; }
            hops += 1;
            if hops > 40 { return unknown("the chain of links to it"); }
            if l.uid() != me && l.uid() != 0 { return Some(format!("a link on the way to it belongs to another user (uid {}), who could point it elsewhere", l.uid())); }
            folders.push(Some(done.clone()));
            let Ok(target) = std::fs::read_link(&next) else { return unknown("a link on the way to it") };
            for c in target.components().rev() { rest.push_front(c.as_os_str().to_owned()); }
        }
        for dir in folders {
            let Some(dir) = dir.filter(|d| !d.as_os_str().is_empty()) else { return unknown("the folder it is in") };
            let Ok(d) = std::fs::metadata(&dir) else { return unknown("the folder it is in") };
            if d.uid() != me && d.uid() != 0 { return Some(format!("the folder it is in belongs to another user (uid {}), who could replace the file: keep it in a folder of your own", d.uid())); }
            if d.mode() & 0o022 != 0 && d.mode() & 0o1000 == 0 { return Some(format!("the folder it is in can be changed by other users (mode {:o}), so the file could be replaced: keep it in a folder only you can write", d.mode() & 0o777)); }
        }
        None
    }
    #[cfg(not(unix))]
    { let _ = (path, opened); None }
}

/// What a poll compares: the content's hash, and whether another account could change the file (`others_can_write`). A chmod
/// that opens or closes the file changes the answer without changing a byte, so both are part of what was seen.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen { hash: String, others: Option<String> }

/// What the file holds now: its hash (or a word for a file that is not there) with the permission verdict, and the parsed file
/// or why not. The reasons do not name the file's folder: they go to the audit log (the caller says which file at startup).
fn read_file(path: &Path) -> (Seen, Result<PolicyFile, String>) {
    use std::io::Read;
    let gone = |word: &str, e: std::io::Error| (Seen { hash: word.into(), others: None }, Err(format!("cannot read it: {e}")));
    let f = match std::fs::File::open(path) { Ok(f) => f, Err(e) => return gone("missing", e) };
    let others = others_can_write(path, &f);
    let mut bytes = Vec::new();
    if let Err(e) = (&f).take(MAX_FILE_BYTES as u64 + 1).read_to_end(&mut bytes) { return gone("unreadable", e); }
    let seen = Seen { hash: policy_hash(&bytes), others };
    if let Some(why) = &seen.others { let why = why.clone(); return (seen, Err(why)); }
    if bytes.len() > MAX_FILE_BYTES { return (seen, Err("larger than 256 KiB, so it is not read as a policy file".into())); }
    let parsed = std::str::from_utf8(&bytes).map_err(|_| "not UTF-8 text".to_string()).and_then(PolicyFile::parse);
    (seen, parsed)
}

/// The file read once, as before hot reload (`--no-policy-reload`): no permission check, the same bounded read and the same
/// errors as the startup read had. Its hash, and the merged rules.
pub fn read_once(path: &Path, flags: &PolicyFlags) -> Result<(String, Effective), String> {
    use std::io::Read;
    let shown = path.display();
    let f = std::fs::File::open(path).map_err(|e| format!("cannot read the policy file {shown}: {e}"))?;
    let mut bytes = Vec::new();
    f.take(crate::MAX_POLICY_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| format!("cannot read the policy file {shown}: {e}"))?;
    if bytes.len() > crate::MAX_POLICY_BYTES {
        return Err(format!("{shown}: policy file is too large (the limit is {} bytes)", crate::MAX_POLICY_BYTES));
    }
    let hash = policy_hash(&bytes);
    let text = String::from_utf8(bytes).map_err(|_| format!("{shown}: policy file is not valid UTF-8"))?;
    let f = PolicyFile::parse(&text).map_err(|e| format!("{shown}: {e}"))?;
    Ok((hash, flags.with_file(Some(f))?))
}

/// What a reload found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReloadOutcome {
    /// A valid file: run under this from now on.
    Applied(Effective),
    /// The file cannot be used: everything is blocked until it can.
    Invalid(String),
}

/// One change of the policy file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reload {
    pub path: String,
    pub old_hash: String,
    pub new_hash: String,
    pub outcome: ReloadOutcome,
}

impl Reload {
    pub fn applied(&self) -> bool { matches!(self.outcome, ReloadOutcome::Applied(_)) }

    /// The file's name, without the folder it is in (the audit log and `doctor` name the file by this and its hash).
    pub fn file_name(&self) -> String { file_name(Path::new(&self.path)) }

    /// The engine's policy note after this reload (`doctor`'s policy line).
    pub fn note(&self) -> String {
        match &self.outcome {
            ReloadOutcome::Applied(e) => format!("policy file {} {} (version {}), reloaded", self.file_name(), self.new_hash, e.version),
            ReloadOutcome::Invalid(why) => format!("policy file {} {} is not valid ({why})", self.file_name(), self.new_hash),
        }
    }

    /// The audit line's detail: the file's name, both hashes, and what became of it. Never the file's content or its folder.
    pub fn audit_detail(&self) -> String {
        let what = match &self.outcome {
            ReloadOutcome::Applied(e) => format!("applied (version {}; capabilities: {})", e.version, e.caps.summary()),
            ReloadOutcome::Invalid(why) => format!("invalid, everything is blocked until it is fixed: {}", why.chars().filter(|c| !c.is_control()).take(300).collect::<String>()),
        };
        format!("file={} old={} new={} {what}", self.file_name(), self.old_hash, self.new_hash)
    }
}

/// Watches one policy file. `poll` is cheap enough to call before every request (one small read and a hash).
#[derive(Debug, Clone)]
pub struct PolicyReloader {
    path: PathBuf,
    flags: PolicyFlags,
    seen: Seen,
}

impl PolicyReloader {
    /// Read the file once at startup: an error stops the caller from starting at all (fail closed, never "no rules").
    pub fn start(path: impl Into<PathBuf>, flags: PolicyFlags) -> Result<(Self, Effective), String> {
        let path = path.into();
        let (seen, parsed) = read_file(&path);
        let eff = parsed.and_then(|f| flags.with_file(Some(f))).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok((Self { path, flags, seen }, eff))
    }

    pub fn path(&self) -> &Path { &self.path }

    /// The same reloader, taking `hash` as the content last seen: the next poll reports anything else as a change.
    pub fn seeded_with(mut self, hash: String) -> Self { self.seen.hash = hash; self }

    /// The hash of the content last seen (applied or not).
    pub fn hash(&self) -> &str { &self.seen.hash }

    /// `Some` when the content, or whether another account could change the file, is not what was seen last: the new policy, or
    /// why it cannot be used. `None`: no change.
    pub fn poll(&mut self) -> Option<Reload> {
        let (seen, parsed) = read_file(&self.path);
        if seen == self.seen { return None; }
        let hash = seen.hash.clone();
        let old = std::mem::replace(&mut self.seen, seen).hash;
        let outcome = match parsed.and_then(|f| self.flags.with_file(Some(f))) {
            Ok(e) => ReloadOutcome::Applied(e),
            Err(why) => ReloadOutcome::Invalid(why),
        };
        Some(Reload { path: self.path.display().to_string(), old_hash: old, new_hash: hash, outcome })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cap, Decision};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("deskhand-policy-reload-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&d);
        d
    }

    #[test]
    fn a_change_is_found_by_content_applied_whole_and_an_invalid_edit_blocks_everything() {
        let p = tmp("cycle.json");
        std::fs::write(&p, r#"{"deny":["Mail"]}"#).unwrap();
        let (mut r, eff) = PolicyReloader::start(&p, PolicyFlags::default()).unwrap();
        assert!(!eff.policy().allows("Mail") && eff.policy().allows("Notes"));
        let first = r.hash().to_string();
        assert!(first.starts_with("sha256:") && first.len() == 7 + 64);
        assert_eq!(r.poll(), None, "nothing changed");
        // the same bytes written again are not a change
        std::fs::write(&p, r#"{"deny":["Mail"]}"#).unwrap();
        assert_eq!(r.poll(), None);
        // a valid edit: applied, both hashes named
        std::fs::write(&p, r#"{"version":2,"deny":["Notes"],"capabilities":{"screenshot":"deny"}}"#).unwrap();
        let rl = r.poll().unwrap();
        assert_eq!(rl.old_hash, first);
        assert_ne!(rl.new_hash, first);
        let ReloadOutcome::Applied(e) = &rl.outcome else { panic!("{rl:?}") };
        assert!(e.policy().allows("Mail") && !e.policy().allows("Notes"), "the old deny is gone: the new file replaced it whole");
        assert_eq!(e.caps.global.get(Cap::Screenshot), Some(Decision::Deny));
        assert!(rl.audit_detail().contains("applied") && rl.audit_detail().contains(&first));
        // an invalid edit: not applied, and it says why
        std::fs::write(&p, r#"{"deny":["Notes"],"capabilities":{"screenshot":"deny"}}"#).unwrap();
        let bad = r.poll().unwrap();
        assert!(matches!(&bad.outcome, ReloadOutcome::Invalid(w) if w.contains("version")), "{bad:?}");
        assert!(bad.audit_detail().contains("everything is blocked"));
        // the audit line and the note name the file, never the folder it is in (which can name the user)
        let folder = p.parent().unwrap().display().to_string();
        for line in [rl.audit_detail(), rl.note(), bad.audit_detail(), bad.note()] {
            assert!(line.contains("cycle.json") && !line.contains(&folder), "{line}");
        }
        assert_eq!(r.poll(), None, "still the same bad bytes: written down once");
        // fixed: applied again
        std::fs::write(&p, r#"{"deny":[]}"#).unwrap();
        assert!(r.poll().unwrap().applied());
        // the file goes away: invalid (blocks), named `missing`
        std::fs::remove_file(&p).unwrap();
        let gone = r.poll().unwrap();
        assert_eq!(gone.new_hash, "missing");
        assert!(!gone.applied());
    }

    #[test]
    fn a_bad_file_at_startup_stops_the_start_and_a_huge_one_is_not_read() {
        let p = tmp("bad.json");
        std::fs::write(&p, r#"{"deny":"Mail"}"#).unwrap();
        assert!(PolicyReloader::start(&p, PolicyFlags::default()).is_err());
        assert!(PolicyReloader::start(tmp("absent.json"), PolicyFlags::default()).unwrap_err().contains("cannot read"));
        let big = tmp("big.json");
        std::fs::write(&big, format!(r#"{{"deny":["{}"]}}"#, "x".repeat(MAX_FILE_BYTES))).unwrap();
        assert!(PolicyReloader::start(&big, PolicyFlags::default()).unwrap_err().contains("256 KiB"));
        let _ = std::fs::remove_file(&big);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_other_users_can_change_is_not_a_policy_file() {
        // mutation check: drop the `others_can_write` check in `read_file` and this loads
        use std::os::unix::fs::PermissionsExt;
        let p = tmp("open.json");
        std::fs::write(&p, r#"{"deny":["Mail"]}"#).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(PolicyReloader::start(&p, PolicyFlags::default()).unwrap_err().contains("other users"));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        let (mut r, _) = PolicyReloader::start(&p, PolicyFlags::default()).unwrap();
        // made group-writable while running: the next poll finds it invalid (everything blocked), not applied
        std::fs::write(&p, r#"{"deny":[]}"#).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o620)).unwrap();
        assert!(matches!(r.poll().unwrap().outcome, ReloadOutcome::Invalid(w) if w.contains("other users")));
        assert!(r.poll().is_none(), "nothing changed since");
        // closed again with the same bytes: the next poll applies it (a chmod alone is a change)
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(r.poll().expect("chmod go-w is noticed").applied());
        assert!(r.poll().is_none());
        // opened with identical bytes: noticed, and everything is blocked
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o666)).unwrap();
        let open = r.poll().expect("chmod 666 on identical bytes is noticed");
        assert!(matches!(&open.outcome, ReloadOutcome::Invalid(w) if w.contains("other users")) && open.old_hash == open.new_hash, "{open:?}");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        // read once (--no-policy-reload): as before hot reload, no permission check
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o664)).unwrap();
        assert!(read_once(&p, &PolicyFlags::default()).is_ok(), "the old read is kept exactly with --no-policy-reload");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        // a folder anyone can write, without the sticky bit
        let d = std::env::temp_dir().join(format!("deskhand-policy-open-dir-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o777)).unwrap();
        let f = d.join("p.json");
        std::fs::write(&f, "{}").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(PolicyReloader::start(&f, PolicyFlags::default()).unwrap_err().contains("folder"));
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o1777)).unwrap();
        assert!(PolicyReloader::start(&f, PolicyFlags::default()).is_ok(), "a sticky folder (as /tmp) is fine");
        // a link to a good file, in a folder others can write: they could point the link elsewhere
        let good = tmp("link-target.json");
        std::fs::write(&good, "{}").unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o777)).unwrap();
        let link = d.join("link.json");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&good, &link).unwrap();
        assert!(PolicyReloader::start(&good, PolicyFlags::default()).is_ok());
        assert!(PolicyReloader::start(&link, PolicyFlags::default()).unwrap_err().contains("folder"), "the link's own folder counts");
        // two hops: a link in a private folder that leads to a link in the open folder (mutation check: check only the first
        // link's folder and this loads)
        let first = tmp("hop1.json");
        let _ = std::fs::remove_file(&first);
        std::os::unix::fs::symlink(&link, &first).unwrap();
        assert!(PolicyReloader::start(&first, PolicyFlags::default()).unwrap_err().contains("folder"), "every hop's folder counts");
        // a link to a folder, in the open folder: the file is reached through it, so its folder counts too (mutation check: walk
        // only the links of the last component and this loads)
        let private = tmp("private-dir");
        let _ = std::fs::remove_dir_all(&private);
        std::fs::create_dir_all(&private).unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(private.join("p.json"), "{}").unwrap();
        let dirlink = d.join("dirlink");
        let _ = std::fs::remove_file(&dirlink);
        std::os::unix::fs::symlink(&private, &dirlink).unwrap();
        assert!(PolicyReloader::start(private.join("p.json"), PolicyFlags::default()).is_ok());
        assert!(PolicyReloader::start(dirlink.join("p.json"), PolicyFlags::default()).unwrap_err().contains("folder"), "a folder link's folder counts");
        let _ = std::fs::remove_dir_all(&private);
        let _ = std::fs::remove_file(&first);
        let _ = std::fs::remove_file(&good);
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn flags_and_file_merge_the_stricter_way() {
        let flags = PolicyFlags { allow: Some(vec!["Mail".into(), "Notes".into()]), deny: vec!["Terminal".into()], risky: RiskyMode::Allow, foreground: Some(ForegroundRule::Allow), ..Default::default() };
        let f = PolicyFile::parse(r#"{"allow":["Mail","TextEdit"],"deny":["Messages"],"ask":{"risky":true},"foreground":"ask"}"#).unwrap();
        let e = flags.with_file(Some(f)).unwrap();
        assert_eq!(e.allow, Some(vec!["Mail".to_string()]), "an app must be on both allow-lists");
        assert_eq!(e.deny, ["Terminal", "Messages"]);
        assert_eq!((e.risky, e.foreground, e.version), (RiskyMode::Ask, ForegroundRule::Ask, 1));
        let none = flags.with_file(None).unwrap();
        assert_eq!((none.foreground, none.version, none.caps.is_empty()), (ForegroundRule::Allow, 0, true));
    }
}
