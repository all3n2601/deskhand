//! The files the agent may never open in an app (`open_resource`), choose in an Open panel (`file_picker_choose`) or upload into a
//! page (`browser_upload_file`): deskhand's own policy file, secrets file, audit log (with its rotated files and its lock) and recording
//! folder. Any of them handed to an app is readable back through `read_tree` (a secrets file is JSON of the secret values) or writable
//! (the policy file is read again while running).
//!
//! A path is matched by its real place (links and `..` followed, a missing file by its folder's real place) and by the file's identity
//! (Unix: device and inode; Windows: the volume serial number and the file id, the same numbers NTFS and ReFS give every name of one
//! file), so a hard link or another spelling is the same file. Each protected path is made real twice: once when it is added, and
//! again at every check, so a link that was retargeted since startup (the policy file read through a link that now points elsewhere)
//! is matched where it points now as well as where it pointed then.
//!
//! The recording folder is matched by path, and a file with more than one name on the folder's volume is also looked for inside it
//! (`linked_into`), so a hard link made outside the folder to a recording is the recording. That search reads at most
//! `RECORD_SCAN_MAX` entries; a folder larger than that refuses every such file rather than answer without having looked. A copy
//! (not a link), or a link whose recording has since been deleted from the folder, is an ordinary file: nothing ties it to the folder.
use std::path::{Path, PathBuf};

/// How many entries of the recording folder (files and folders, at any depth) the hard-link search reads before it stops and refuses.
pub(crate) const RECORD_SCAN_MAX: usize = 10_000;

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
        ProtectedKind::RecordDir => real.starts_with(target) || linked_into(real, target, RECORD_SCAN_MAX),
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

/// Whether `real` is another name (a hard link) for a file somewhere under the folder `dir`. Only a regular file with more than one name, on
/// the folder's volume, is looked for (a hard link cannot leave its volume), so an ordinary file costs one look at itself. The folder
/// is read without following its symbolic links, at most `max` entries: past that the answer is yes, failing closed (a file with
/// several names on that volume is refused rather than let through unchecked).
fn linked_into(real: &Path, dir: &Path, max: usize) -> bool {
    let Some(me) = file_id(real) else { return false };
    // a folder's link count is its subfolders (Unix), not other names: folders cannot be hard-linked
    if !me.file || me.links < 2 { return false; }
    let Some(folder) = file_id(dir) else { return false }; // no folder (yet): nothing in it to be linked to
    if folder.volume != me.volume { return false; }
    let mut todo = vec![dir.to_path_buf()];
    let mut seen = 0usize;
    while let Some(d) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for f in rd.flatten() {
            seen += 1;
            if seen > max { return true; }
            let Ok(t) = f.file_type() else { continue };
            if t.is_dir() { todo.push(f.path()); }
            else if t.is_file() && file_id(&f.path()).is_some_and(|x| x.same(&me)) { return true; }
        }
    }
    false
}

/// Two paths to one file: the same identity (see `file_id`).
fn same_file(a: &Path, b: &Path) -> bool {
    file_id(a).is_some_and(|x| file_id(b).is_some_and(|y| x.same(&y)))
}

/// What makes a file itself whatever name it is reached by, and how many names it has. Links are followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileId {
    volume: u64,
    index: u128,
    links: u64,
    /// A regular file (not a folder or a device).
    file: bool,
}

impl FileId {
    fn same(&self, o: &FileId) -> bool { self.volume == o.volume && self.index == o.index }
}

/// Unix: device, inode and link count, from `stat`.
#[cfg(unix)]
fn file_id(p: &Path) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(p).ok()?;
    Some(FileId { volume: m.dev(), index: u128::from(m.ino()), links: m.nlink(), file: m.is_file() })
}

/// Windows: the file is opened for no access at all (only its attributes are read; folders too, with backup semantics, as the
/// standard library's own `metadata` does), and asked for its 128-bit id (`FileIdInfo`, which ReFS needs: its 64-bit index is not
/// unique) and its link count. A volume that cannot give the 128-bit id gives the 64-bit index instead; both of one comparison come
/// from the same volume, so they are the same kind.
#[cfg(windows)]
fn file_id(p: &Path) -> Option<FileId> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO,
    };
    let f = std::fs::OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(p).ok()?;
    let h = f.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
    // SAFETY: `h` is a handle `f` owns for the whole call; each out-structure is zeroed, of the size passed, and written only by the call.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(h, &mut info) } == 0 { return None; }
    let mut id: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandleEx(h, FileIdInfo, (&mut id as *mut FILE_ID_INFO).cast(), std::mem::size_of::<FILE_ID_INFO>() as u32) } != 0;
    let links = u64::from(info.nNumberOfLinks);
    let file = info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_DEVICE) == 0;
    Some(if ok {
        FileId { volume: id.VolumeSerialNumber, index: u128::from_le_bytes(id.FileId.Identifier), links, file }
    } else {
        FileId { volume: u64::from(info.dwVolumeSerialNumber), index: (u128::from(info.nFileIndexHigh) << 32) | u128::from(info.nFileIndexLow), links, file }
    })
}

#[cfg(not(any(unix, windows)))]
fn file_id(_: &Path) -> Option<FileId> { None }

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

    /// Every platform with hard links, Windows included (#181 left Windows out: `same_file` said no there, so a hard link to the
    /// secrets file or the audit log passed; mutation check: make the Windows `file_id` answer `None` and this fails on Windows).
    #[cfg(any(unix, windows))]
    #[test]
    fn a_hard_link_to_a_protected_file_is_the_same_file() {
        let d = scratch("hard");
        std::fs::write(d.join("vault.json"), "{}").unwrap();
        std::fs::write(d.join("policy.json"), "{}").unwrap();
        std::fs::write(d.join("audit.jsonl.2"), "x").unwrap();
        std::fs::write(d.join("other.txt"), "x").unwrap();
        std::fs::create_dir_all(d.join("elsewhere")).unwrap();
        let mut p = Protected::default();
        p.add(ProtectedKind::SecretsFile, &s(&d.join("vault.json")));
        p.add(ProtectedKind::PolicyFile, &s(&d.join("policy.json")));
        p.add(ProtectedKind::AuditLog, &s(&d.join("audit.jsonl")));
        std::fs::hard_link(d.join("vault.json"), d.join("elsewhere/innocent.txt")).unwrap();
        std::fs::hard_link(d.join("policy.json"), d.join("elsewhere/rules.txt")).unwrap();
        std::fs::hard_link(d.join("audit.jsonl.2"), d.join("elsewhere/log-copy.txt")).unwrap();
        std::fs::hard_link(d.join("other.txt"), d.join("elsewhere/other-too.txt")).unwrap();
        assert_eq!(p.hit(&s(&d.join("elsewhere/innocent.txt"))), Some(ProtectedKind::SecretsFile));
        assert_eq!(p.hit(&s(&d.join("elsewhere/rules.txt"))), Some(ProtectedKind::PolicyFile));
        assert_eq!(p.hit(&s(&d.join("elsewhere/log-copy.txt"))), Some(ProtectedKind::AuditLog), "a hard link to a rotated file");
        assert_eq!(p.hit(&s(&d.join("elsewhere/other-too.txt"))), None, "a hard link to an ordinary file is ordinary");
        let a = file_id(&d.join("vault.json")).unwrap();
        assert_eq!(a.links, 2, "both names are counted");
        assert!(a.same(&file_id(&d.join("elsewhere/innocent.txt")).unwrap()));
        assert!(!a.same(&file_id(&d.join("other.txt")).unwrap()), "two files are two");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #181's other limit: the recording folder was matched by path alone, so a hard link made outside the folder to a recording in
    /// it was an ordinary file to `open_resource`, `file_picker_choose` and `browser_upload_file`. Mutation check: match `RecordDir`
    /// by `starts_with` alone (the old code) and the first two asserts fail.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_hard_link_made_outside_the_recording_folder_to_a_recording_is_the_recording() {
        let d = scratch("rec-link");
        std::fs::create_dir_all(d.join("rec/deep/er")).unwrap();
        std::fs::create_dir_all(d.join("elsewhere")).unwrap();
        std::fs::write(d.join("rec/s1.jsonl"), "trace").unwrap();
        std::fs::write(d.join("rec/deep/er/s2.jsonl"), "trace").unwrap();
        std::fs::write(d.join("plain.txt"), "x").unwrap();
        let mut p = Protected::default();
        p.add(ProtectedKind::RecordDir, &s(&d.join("rec")));
        std::fs::hard_link(d.join("rec/s1.jsonl"), d.join("elsewhere/notes.txt")).unwrap();
        std::fs::hard_link(d.join("rec/deep/er/s2.jsonl"), d.join("elsewhere/deep.txt")).unwrap();
        std::fs::hard_link(d.join("plain.txt"), d.join("elsewhere/plain-too.txt")).unwrap();
        assert_eq!(p.hit(&s(&d.join("elsewhere/notes.txt"))), Some(ProtectedKind::RecordDir), "a hard link to a recording");
        assert_eq!(p.hit(&s(&d.join("elsewhere/deep.txt"))), Some(ProtectedKind::RecordDir), "to one in a folder under it");
        assert_eq!(p.hit(&s(&d.join("elsewhere/plain-too.txt"))), None, "a file with two names, neither in the folder");
        assert_eq!(p.hit(&s(&d.join("plain.txt"))), None);
        // a copy is an ordinary file, and so is a second name whose recording is no longer in the folder (documented limit)
        std::fs::copy(d.join("rec/s1.jsonl"), d.join("elsewhere/copy.txt")).unwrap();
        assert_eq!(p.hit(&s(&d.join("elsewhere/copy.txt"))), None);
        std::fs::remove_file(d.join("rec/deep/er/s2.jsonl")).unwrap();
        assert_eq!(p.hit(&s(&d.join("elsewhere/deep.txt"))), None, "its recording was deleted from the folder");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The search reads at most `max` entries and then refuses (fails closed), and a file with one name is never searched for.
    #[cfg(any(unix, windows))]
    #[test]
    fn the_recording_folder_search_fails_closed_past_its_cap_and_skips_a_file_with_one_name() {
        let d = scratch("rec-cap");
        std::fs::create_dir_all(d.join("rec")).unwrap();
        for i in 0..5 { std::fs::write(d.join(format!("rec/t{i}.jsonl")), "x").unwrap(); }
        std::fs::write(d.join("two.txt"), "x").unwrap();
        std::fs::hard_link(d.join("two.txt"), d.join("two-b.txt")).unwrap();
        std::fs::write(d.join("one.txt"), "x").unwrap();
        let rec = d.join("rec");
        assert!(!linked_into(&d.join("two.txt"), &rec, 100), "read the whole folder: not in it");
        assert!(linked_into(&d.join("two.txt"), &rec, 3), "past the cap: refused (mutation check: answer false past the cap and this fails)");
        assert!(!linked_into(&d.join("one.txt"), &rec, 0), "one name: not searched, so the cap does not refuse it");
        assert!(!linked_into(&d.join("two.txt"), &d.join("no-such-folder"), 0), "no folder: nothing in it");
        // a folder's link count is its subfolders on Unix: never searched for, so a large recording folder does not refuse every folder
        // (mutation check: drop the `file` test in `linked_into` and this fails on Unix)
        std::fs::create_dir_all(d.join("a-folder/sub")).unwrap();
        assert!(!linked_into(&d.join("a-folder"), &rec, 0), "a folder is not a hard link");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_is_the_same_file_and_a_retargeted_link_is_followed_where_it_points_now() {
        let d = scratch("links");
        std::fs::write(d.join("vault.json"), "{}").unwrap();
        std::fs::create_dir_all(d.join("elsewhere")).unwrap();
        let mut p = Protected::default();
        p.add(ProtectedKind::SecretsFile, &s(&d.join("vault.json")));
        std::os::unix::fs::symlink(d.join("vault.json"), d.join("elsewhere/link.txt")).unwrap();
        assert_eq!(p.hit(&s(&d.join("elsewhere/link.txt"))), Some(ProtectedKind::SecretsFile));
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
