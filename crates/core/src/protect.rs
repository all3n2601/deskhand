//! The files the agent may never open in an app (`open_resource`), choose in an Open panel (`file_picker_choose`) or upload into a
//! page (`browser_upload_file`): deskhand's own policy file, secrets file, audit log (with its rotated files and its lock) and recording
//! folder. Any of them handed to an app is readable back through `read_tree` (a secrets file is JSON of the secret values) or writable
//! (the policy file is read again while running).
//!
//! A path is matched by its real place (links and `..` followed, a missing file by its folder's real place) and, on Unix, by device
//! and inode, so a hard link or another spelling is the same file. Each protected path is made real twice: once when it is added, and
//! again at every check, so a link that was retargeted since startup (the policy file read through a link that now points elsewhere)
//! is matched where it points now as well as where it pointed then. Windows: there is no inode to compare, so a hard link to a
//! protected file is not caught there (another spelling of the path, or a symbolic link, is).
use std::path::{Path, PathBuf};

/// Why a file is protected, for the refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectedKind {
    PolicyFile,
    SecretsFile,
    /// The log, `<log>.<digits>` (rotated files, and the names a rotation will use) and `.<log>.lock`, in the log's folder.
    AuditLog,
    /// The folder and everything under it.
    RecordDir,
}

impl ProtectedKind {
    /// What the file is, in words, for the refusal (never its path).
    pub fn reason(self) -> &'static str {
        match self {
            Self::PolicyFile => "deskhand's policy file (it is read again while running, so an agent that could change it could change its own rules)",
            Self::SecretsFile => "deskhand's secrets file (--secrets-file: the values type_secret types, which the agent is never shown)",
            Self::AuditLog => "deskhand's audit log, one of its rotated files or its lock (the record of what the agent did)",
            Self::RecordDir => "inside deskhand's recording folder (--record: the traces of every session's reads and actions)",
        }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    kind: ProtectedKind,
    /// As it was given (made real again at every check).
    given: PathBuf,
    /// Its real place when it was added.
    real: PathBuf,
}

/// The protected files, each with its kind.
#[derive(Debug, Clone, Default)]
pub struct Protected {
    entries: Vec<Entry>,
}

impl Protected {
    pub fn add(&mut self, kind: ProtectedKind, path: &str) {
        if path.is_empty() { return; }
        let given = PathBuf::from(path);
        let real = real_of(&given);
        if !self.entries.iter().any(|e| e.kind == kind && e.real == real && e.given == given) { self.entries.push(Entry { kind, given, real }); }
    }

    pub fn is_empty(&self) -> bool { self.entries.is_empty() }

    /// What `path` is, when it is one of the protected files (or under the protected folder).
    pub fn hit(&self, path: &str) -> Option<ProtectedKind> {
        if self.entries.is_empty() || path.is_empty() { return None; }
        let real = real_of(Path::new(path));
        self.entries.iter().find(|e| {
            let now = real_of(&e.given);
            matches(e.kind, &real, &e.real) || matches(e.kind, &real, &now)
        }).map(|e| e.kind)
    }
}

/// Whether the file at `real` is the protected `target` of `kind` (or one of its family).
fn matches(kind: ProtectedKind, real: &Path, target: &Path) -> bool {
    if real == target || same_file(real, target) { return true; }
    match kind {
        // component by component: `/a/rec` holds `/a/rec/t.jsonl` and not `/a/record`
        ProtectedKind::RecordDir => real.starts_with(target),
        ProtectedKind::AuditLog => {
            let (Some(dir), Some(log)) = (target.parent(), target.file_name()) else { return false };
            let log = log.to_string_lossy();
            let family = |name: &str| name.strip_prefix(&format!("{log}.")).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) || name == format!(".{log}.lock");
            // by name in the log's folder, so it holds before a rotated file exists
            if real.parent() == Some(dir) && real.file_name().is_some_and(|n| family(&n.to_string_lossy())) { return true; }
            // and a hard link elsewhere to one that exists
            std::fs::read_dir(dir).ok().is_some_and(|rd| rd.flatten().any(|f| family(&f.file_name().to_string_lossy()) && same_file(real, &f.path())))
        }
        ProtectedKind::PolicyFile | ProtectedKind::SecretsFile => false,
    }
}

/// The real place of `path`: links and `..` followed; a file that does not exist (yet) by the real place of the nearest folder that does.
fn real_of(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) { return c; }
    let mut rest: Vec<std::ffi::OsString> = vec![];
    let mut at = path;
    while let (Some(parent), Some(name)) = (at.parent(), at.file_name()) {
        rest.push(name.to_owned());
        let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
        if let Ok(mut c) = std::fs::canonicalize(parent) {
            for n in rest.iter().rev() { c.push(n); }
            return c;
        }
        at = parent;
    }
    path.to_path_buf()
}

/// Two paths to one file (Unix: the same device and inode). Windows: never (no inode to compare; see the module note).
fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let id = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
        id(a).is_some_and(|x| id(b) == Some(x))
    }
    #[cfg(not(unix))]
    { let _ = (a, b); false }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("deskhand-protect-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn s(p: &Path) -> String { p.display().to_string() }

    #[test]
    fn each_kind_is_matched_by_its_real_place_and_its_family() {
        let d = scratch("kinds");
        for f in ["policy.json", "vault.json", "audit.jsonl", "audit.jsonl.1", "other.txt"] { std::fs::write(d.join(f), "x").unwrap(); }
        std::fs::create_dir_all(d.join("rec/sub")).unwrap();
        std::fs::write(d.join("rec/sub/t.jsonl"), "x").unwrap();
        let mut p = Protected::default();
        p.add(ProtectedKind::PolicyFile, &s(&d.join("policy.json")));
        p.add(ProtectedKind::SecretsFile, &s(&d.join("vault.json")));
        p.add(ProtectedKind::AuditLog, &s(&d.join("audit.jsonl")));
        p.add(ProtectedKind::RecordDir, &s(&d.join("rec")));
        let hit = |x: &str| p.hit(&s(&d.join(x)));
        assert_eq!(hit("policy.json"), Some(ProtectedKind::PolicyFile));
        assert_eq!(hit("./vault.json"), Some(ProtectedKind::SecretsFile));
        assert_eq!(hit("rec/../vault.json"), Some(ProtectedKind::SecretsFile), "another spelling");
        assert_eq!(hit("audit.jsonl"), Some(ProtectedKind::AuditLog));
        assert_eq!(hit("audit.jsonl.1"), Some(ProtectedKind::AuditLog), "a rotated file");
        assert_eq!(hit("audit.jsonl.7"), Some(ProtectedKind::AuditLog), "a rotated file to come");
        assert_eq!(hit(".audit.jsonl.lock"), Some(ProtectedKind::AuditLog), "the writer's lock");
        assert_eq!(hit("audit.jsonl.bak"), None);
        assert_eq!(hit("rec"), Some(ProtectedKind::RecordDir));
        assert_eq!(hit("rec/sub/t.jsonl"), Some(ProtectedKind::RecordDir), "everything under it");
        assert_eq!(hit("rec/new.jsonl"), Some(ProtectedKind::RecordDir), "a trace to come");
        assert_eq!(hit("other.txt"), None);
        std::fs::create_dir_all(d.join("record")).unwrap();
        assert_eq!(hit("record"), None, "a folder whose name starts the same is not under it");
        assert_eq!(p.hit(""), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_hard_link_and_a_symbolic_link_are_the_same_file_and_a_retargeted_link_is_followed_where_it_points_now() {
        let d = scratch("links");
        std::fs::write(d.join("vault.json"), "{}").unwrap();
        std::fs::write(d.join("audit.jsonl.2"), "x").unwrap();
        std::fs::create_dir_all(d.join("elsewhere")).unwrap();
        let mut p = Protected::default();
        p.add(ProtectedKind::SecretsFile, &s(&d.join("vault.json")));
        p.add(ProtectedKind::AuditLog, &s(&d.join("audit.jsonl")));
        std::fs::hard_link(d.join("vault.json"), d.join("elsewhere/innocent.txt")).unwrap();
        std::os::unix::fs::symlink(d.join("vault.json"), d.join("elsewhere/link.txt")).unwrap();
        std::fs::hard_link(d.join("audit.jsonl.2"), d.join("elsewhere/log-copy.txt")).unwrap();
        assert_eq!(p.hit(&s(&d.join("elsewhere/innocent.txt"))), Some(ProtectedKind::SecretsFile));
        assert_eq!(p.hit(&s(&d.join("elsewhere/link.txt"))), Some(ProtectedKind::SecretsFile));
        assert_eq!(p.hit(&s(&d.join("elsewhere/log-copy.txt"))), Some(ProtectedKind::AuditLog), "a hard link to a rotated file");
        // the policy file is given as a link; after startup the link is pointed at another file, which is what a reload now reads
        std::fs::write(d.join("p1.json"), "{}").unwrap();
        std::fs::write(d.join("p2.json"), "{}").unwrap();
        std::os::unix::fs::symlink(d.join("p1.json"), d.join("policy.json")).unwrap();
        p.add(ProtectedKind::PolicyFile, &s(&d.join("policy.json")));
        std::fs::remove_file(d.join("policy.json")).unwrap();
        std::os::unix::fs::symlink(d.join("p2.json"), d.join("policy.json")).unwrap();
        assert_eq!(p.hit(&s(&d.join("p2.json"))), Some(ProtectedKind::PolicyFile), "where the link points now (mutation check: compare the stored real path alone and this fails)");
        assert_eq!(p.hit(&s(&d.join("p1.json"))), Some(ProtectedKind::PolicyFile), "and where it pointed at startup");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn every_reason_names_what_the_file_is_and_no_path() {
        for k in [ProtectedKind::PolicyFile, ProtectedKind::SecretsFile, ProtectedKind::AuditLog, ProtectedKind::RecordDir] {
            assert!(k.reason().starts_with("deskhand's") || k.reason().starts_with("inside deskhand's"), "{k:?}");
            assert!(!k.reason().contains('/'), "{k:?}");
        }
    }
}
