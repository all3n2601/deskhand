//! Which local files an agent may put in a web page's file field (`browser_upload_file`).
//!
//! A page that wants a file is the page's request, not the person's: a page (or text in it) can ask for any path. So the
//! agent never gets to name just any file. The person lists the folders files may come from (`daemon --upload-dirs`); with
//! none listed nothing can be uploaded. Inside a listed folder a file still has to be an ordinary readable file of
//! reasonable size, reached without a link that leads out of the folder, and not one of the kinds that hold keys, tokens or
//! histories (a seatbelt against a folder that is too broad, not a boundary: the folders are).
use deskhand_core::ErrorCode;
use std::path::{Component, Path, PathBuf};

/// Most files in one call, and the biggest file. A page's own limit is the page's; these are the person's.
pub const MAX_FILES: usize = 20;
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UploadPolicy {
    /// Canonical folders. Empty (the default): no file may go.
    dirs: Vec<PathBuf>,
}

/// Why a file was not allowed, for the person and the model: never a reason that helps find another path to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No folder is allowed at all.
    Off,
    /// Not an absolute path, or one with characters a path should not have.
    Malformed,
    /// There is no such file.
    Missing,
    /// Outside the allowed folders (after links are followed).
    Outside,
    /// A kind of file that holds secrets.
    Sensitive,
    /// A folder, a device, a pipe, an unreadable file, or one too big.
    NotUploadable,
    /// More files than one call takes, or the same file twice.
    TooMany,
}

impl Refusal {
    pub fn code(self) -> ErrorCode {
        match self {
            Refusal::Missing => ErrorCode::NotFound,
            Refusal::Malformed | Refusal::NotUploadable | Refusal::TooMany => ErrorCode::InvalidInput,
            Refusal::Off | Refusal::Outside | Refusal::Sensitive => ErrorCode::PolicyBlocked,
        }
    }
}

/// The home folder, as far as the environment says: a folder this broad is never one to allow whole.
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).and_then(|p| p.canonicalize().ok()).map(plain)
}

/// Every home folder a person might mean: the environment's, and the one the account database gives when it is not set.
#[cfg(unix)]
fn homes() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = home().into_iter().collect();
    // `id -P` is not portable; `~` through the shell's own lookup is: ask for the passwd entry of the current user
    if let Ok(out) = std::process::Command::new("sh").args(["-c", "cd ~ 2>/dev/null && pwd -P"]).env_remove("HOME").output() {
        if let Some(p) = String::from_utf8_lossy(&out.stdout).lines().next().map(PathBuf::from).filter(|p| p.is_absolute()) { if !v.contains(&p) { v.push(p); } }
    }
    v
}
#[cfg(not(unix))]
fn homes() -> Vec<PathBuf> { home().into_iter().collect() }

/// A path as the browser should be given it: on Windows `canonicalize` adds the `\\?\` prefix, which a browser does not take.
fn plain(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(rest) = p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
            if !rest.starts_with("UNC\\") { return PathBuf::from(rest); }
        }
    }
    p
}

impl UploadPolicy {
    /// Allow files from these folders (and below them). A folder that is missing, is not a folder, or is so broad that it
    /// is everything (the root, the home folder itself, the folder that holds the homes) is an error, not a quiet
    /// narrowing.
    pub fn new(dirs: &[String]) -> Result<Self, String> {
        let homes = homes();
        let mut out: Vec<PathBuf> = vec![];
        for d in dirs {
            let raw = Path::new(d);
            if !raw.is_absolute() { return Err(format!("--upload-dirs: `{d}` is not an absolute path")); }
            let c = plain(raw.canonicalize().map_err(|e| format!("--upload-dirs: cannot use `{d}`: {e}"))?);
            if !c.is_dir() { return Err(format!("--upload-dirs: `{d}` is not a folder")); }
            let depth = c.components().filter(|x| matches!(x, Component::Normal(_))).count();
            if depth == 0 || homes.iter().any(|h| *h == c || h.starts_with(&c)) {
                return Err(format!("--upload-dirs: `{d}` is too broad (the root, a home folder or the folder above it): name a folder inside it, such as one only for files the agent may attach"));
            }
            if sensitive(&c) { return Err(format!("--upload-dirs: `{d}` holds keys or credentials: name another folder")); }
            if system_folder(&c) { return Err(format!("--upload-dirs: `{d}` is a system folder or one every program shares: name a folder only for files the agent may attach")); }
            if !out.contains(&c) { out.push(c); }
        }
        Ok(Self { dirs: out })
    }

    pub fn is_off(&self) -> bool { self.dirs.is_empty() }

    pub fn dirs(&self) -> &[PathBuf] { &self.dirs }

    /// The files to put in one field, each judged and made canonical: the path the browser is given is the one that was
    /// judged (a link inside an allowed folder that points out of it is refused, and one that points to a file inside is
    /// followed, so what is checked is what is opened). All or nothing.
    pub fn check_all(&self, paths: &[String]) -> Result<Vec<PathBuf>, Refusal> {
        if self.is_off() { return Err(Refusal::Off); }
        if paths.is_empty() || paths.len() > MAX_FILES { return Err(Refusal::TooMany); }
        let mut out: Vec<PathBuf> = Vec::with_capacity(paths.len());
        for p in paths {
            let c = self.check(p)?;
            if out.contains(&c) { return Err(Refusal::TooMany); }
            out.push(c);
        }
        Ok(out)
    }

    fn check(&self, p: &str) -> Result<PathBuf, Refusal> {
        if p.is_empty() || p.len() > 4096 || p.chars().any(char::is_control) { return Err(Refusal::Malformed); }
        let raw = Path::new(p);
        // `..` by its text as well as by its component: a verbatim Windows path takes it literally and a link could make it mean something
        if !raw.is_absolute() || raw.components().any(|c| matches!(c, Component::ParentDir)) || p.split(['/', '\\']).any(|part| part == "..") { return Err(Refusal::Malformed); }
        // a network share, a device or a verbatim path is never looked at: resolving one could reach out to a host
        if matches!(raw.components().next(), Some(Component::Prefix(p)) if !matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))) { return Err(Refusal::Outside); }
        // What the answer says about a path outside the allowed folders is always the same, whether it exists or not: the
        // agent must not be able to use this to find out what is on the disk. Only inside them is a missing file "missing".
        let c = match raw.canonicalize() {
            Ok(c) => plain(c),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let inside = raw.ancestors().skip(1).find_map(|a| a.canonicalize().ok()).is_some_and(|a| self.dirs.iter().any(|d| plain(a.clone()).starts_with(d)));
                return Err(if inside { Refusal::Missing } else { Refusal::Outside });
            }
            Err(_) => return Err(Refusal::Outside),
        };
        if !self.dirs.iter().any(|d| c.starts_with(d)) { return Err(Refusal::Outside); }
        if sensitive(&c) { return Err(Refusal::Sensitive); }
        let meta = std::fs::metadata(&c).map_err(|_| Refusal::NotUploadable)?;
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES { return Err(Refusal::NotUploadable); }
        // a second name for the same file (a hard link) leads to whatever it was made from: a file with one name only
        #[cfg(unix)]
        { use std::os::unix::fs::MetadataExt; if meta.nlink() > 1 { return Err(Refusal::NotUploadable); } }
        std::fs::File::open(&c).map_err(|_| Refusal::NotUploadable)?; // readable by this user
        Ok(c)
    }
}

/// System folders, and the shared scratch folders every program writes in: never a place to take files from whole.
fn system_folder(p: &Path) -> bool {
    const WHOLE: &[&str] = &["/etc", "/private/etc", "/usr", "/bin", "/sbin", "/System", "/Library", "/dev", "/proc", "/sys", "/root", "/boot", "/Applications"];
    const EXACT: &[&str] = &["/var", "/private", "/private/var", "/tmp", "/private/tmp", "/var/tmp", "/private/var/tmp", "/Users", "/home", "/opt", "/Volumes"];
    WHOLE.iter().any(|w| p.starts_with(w)) || EXACT.iter().any(|e| p == Path::new(e))
}

/// Folders and files that hold keys, tokens, histories or a browser's own data, wherever they are. Compared without regard
/// to case (a case-insensitive disk would let `.SSH` through otherwise).
fn sensitive(p: &Path) -> bool {
    const DIRS: &[&str] = &[".ssh", ".gnupg", ".aws", ".azure", ".kube", ".docker", ".gcloud", ".config", ".password-store", ".git", "keychains", ".mozilla", ".pki", ".terraform"];
    const FILES: &[&str] = &[".env", ".netrc", ".npmrc", ".pypirc", ".git-credentials", ".bash_history", ".zsh_history", ".psql_history", ".python_history", "credentials", "credentials.json", "token.json", "secrets.json", "login data", "cookies", "cookies.sqlite", "key4.db", "logins.json", "authorized_keys", "known_hosts", ".pgpass", ".my.cnf", ".vault-token", ".s3cfg", ".boto", ".htpasswd", "htpasswd", "master.passwd", "web data", "history", "terraform.tfstate"];
    const EXTS: &[&str] = &["pem", "key", "p12", "pfx", "keychain", "keychain-db", "kdbx", "kdb", "ppk", "jks", "pkcs12", "crt", "cer", "asc", "gpg", "pgp", "ovpn", "p8", "keystore", "tfstate", "tfvars"];
    let parts: Vec<String> = p.components().filter_map(|c| match c { Component::Normal(s) => Some(s.to_string_lossy().to_lowercase()), _ => None }).collect();
    let Some((name, dirs)) = parts.split_last() else { return false };
    if dirs.iter().any(|d| DIRS.contains(&d.as_str())) || DIRS.contains(&name.as_str()) { return true; }
    if FILES.contains(&name.as_str()) || name.starts_with(".env.") || name.starts_with("id_rsa") || name.starts_with("id_dsa") || name.starts_with("id_ecdsa") || name.starts_with("id_ed25519") { return true; }
    Path::new(name).extension().and_then(|e| e.to_str()).is_some_and(|e| EXTS.contains(&e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("deskhand-upload-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }
    fn s(p: &Path) -> String { p.to_string_lossy().into_owned() }

    #[test]
    fn off_by_default_and_nothing_goes() {
        let d = scratch("off");
        fs::write(d.join("a.txt"), "x").unwrap();
        assert!(UploadPolicy::default().is_off());
        assert_eq!(UploadPolicy::default().check_all(&[s(&d.join("a.txt"))]), Err(Refusal::Off));
        assert_eq!(Refusal::Off.code(), ErrorCode::PolicyBlocked);
    }

    #[test]
    fn a_file_in_an_allowed_folder_goes_and_others_do_not() {
        let (a, b) = (scratch("in"), scratch("out"));
        fs::write(a.join("cv.pdf"), "x").unwrap();
        fs::write(b.join("other.txt"), "x").unwrap();
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::write(a.join("sub").join("deep.txt"), "x").unwrap();
        let p = UploadPolicy::new(&[s(&a)]).unwrap();
        assert_eq!(p.check_all(&[s(&a.join("cv.pdf")), s(&a.join("sub").join("deep.txt"))]).unwrap().len(), 2);
        assert_eq!(p.check_all(&[s(&b.join("other.txt"))]), Err(Refusal::Outside));
        assert_eq!(p.check_all(&[s(&a.join("missing.txt"))]), Err(Refusal::Missing), "inside the folders a missing file says so");
        assert_eq!(p.check_all(&[s(&a.join("no-dir").join("x.txt"))]), Err(Refusal::Missing));
        // outside them the answer is the same for a file that is there and one that is not: nothing to learn about the disk
        assert_eq!(p.check_all(&[s(&b.join("nothing-here.txt"))]), p.check_all(&[s(&b.join("other.txt"))]));
        let nowhere = std::env::temp_dir().ancestors().last().unwrap().join("no-such-place-at-all").join("all.txt");
        assert_eq!(p.check_all(&[s(&nowhere)]), Err(Refusal::Outside));
        // a sibling that only shares a name prefix is not inside
        let sibling = PathBuf::from(format!("{}-more", s(&a)));
        fs::create_dir_all(&sibling).unwrap();
        fs::write(sibling.join("x.txt"), "x").unwrap();
        assert_eq!(p.check_all(&[s(&sibling.join("x.txt"))]), Err(Refusal::Outside));
        // all or nothing
        assert!(p.check_all(&[s(&a.join("cv.pdf")), s(&b.join("other.txt"))]).is_err());
    }

    #[test]
    fn malformed_paths_and_traversal_are_refused() {
        let a = scratch("mal");
        fs::write(a.join("a.txt"), "x").unwrap();
        let p = UploadPolicy::new(&[s(&a)]).unwrap();
        for bad in ["", "relative/a.txt", "a.txt", "~/a.txt", &format!("{}/../a.txt", s(&a)), &format!("{}/a.txt\n", s(&a)), &format!("{}/a\0.txt", s(&a))] {
            assert_eq!(p.check_all(&[bad.to_string()]), Err(Refusal::Malformed), "{bad:?}");
        }
        assert_eq!(p.check_all(&[]), Err(Refusal::TooMany));
        let many: Vec<String> = (0..21).map(|_| s(&a.join("a.txt"))).collect();
        assert_eq!(p.check_all(&many), Err(Refusal::TooMany));
        assert_eq!(p.check_all(&[s(&a.join("a.txt")), s(&a.join("a.txt"))]), Err(Refusal::TooMany), "the same file twice");
    }

    #[test]
    fn folders_and_pipes_are_not_files() {
        let a = scratch("kind");
        fs::create_dir_all(a.join("d")).unwrap();
        let p = UploadPolicy::new(&[s(&a)]).unwrap();
        assert_eq!(p.check_all(&[s(&a.join("d"))]), Err(Refusal::NotUploadable));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_folder_is_followed_and_refused() {
        let (a, b) = (scratch("link-in"), scratch("link-out"));
        fs::write(b.join("secret.txt"), "x").unwrap();
        fs::write(a.join("real.txt"), "x").unwrap();
        std::os::unix::fs::symlink(b.join("secret.txt"), a.join("innocent.txt")).unwrap();
        std::os::unix::fs::symlink(a.join("real.txt"), a.join("alias.txt")).unwrap();
        let p = UploadPolicy::new(&[s(&a)]).unwrap();
        assert_eq!(p.check_all(&[s(&a.join("innocent.txt"))]), Err(Refusal::Outside));
        // a link to a file inside is fine, and the browser is given the real file
        assert_eq!(p.check_all(&[s(&a.join("alias.txt"))]).unwrap(), vec![a.join("real.txt")]);
        // a link to a folder out of it, and a file through it
        std::os::unix::fs::symlink(&b, a.join("dir")).unwrap();
        assert_eq!(p.check_all(&[s(&a.join("dir").join("secret.txt"))]), Err(Refusal::Outside));
    }

    #[test]
    fn keys_and_tokens_never_go_even_from_an_allowed_folder() {
        let a = scratch("sens");
        for f in [".env", ".env.production", "id_rsa", "id_ed25519.pub", "server.pem", "cert.p12", "vault.kdbx", ".netrc", "Cookies", "Login Data", "my.KEY"] {
            fs::write(a.join(f), "x").unwrap();
        }
        fs::create_dir_all(a.join(".ssh")).unwrap();
        fs::write(a.join(".ssh").join("config"), "x").unwrap();
        fs::write(a.join("notes.txt"), "x").unwrap();
        let p = UploadPolicy::new(&[s(&a)]).unwrap();
        for f in [".env", ".env.production", "id_rsa", "id_ed25519.pub", "server.pem", "cert.p12", "vault.kdbx", ".netrc", "Cookies", "Login Data", "my.KEY", ".ssh/config"] {
            assert_eq!(p.check_all(&[s(&a.join(f))]), Err(Refusal::Sensitive), "{f}");
        }
        assert!(p.check_all(&[s(&a.join("notes.txt"))]).is_ok());
    }

    #[test]
    fn a_folder_that_is_too_broad_is_refused_at_start() {
        let root = std::env::temp_dir().ancestors().last().unwrap().to_path_buf(); // `/`, or the drive's root
        assert!(UploadPolicy::new(&[s(&root)]).unwrap_err().contains("too broad"), "{root:?}");
        if let Some(h) = home() {
            assert!(UploadPolicy::new(&[s(&h)]).unwrap_err().contains("too broad"), "the home folder");
            if let Some(up) = h.parent() { assert!(UploadPolicy::new(&[s(up)]).is_err(), "the folder above it"); }
        }
        assert!(UploadPolicy::new(&["relative".to_string()]).is_err());
        assert!(UploadPolicy::new(&["/no/such/folder/anywhere".to_string()]).is_err());
        let a = scratch("file-not-dir");
        fs::write(a.join("f"), "x").unwrap();
        assert!(UploadPolicy::new(&[s(&a.join("f"))]).unwrap_err().contains("not a folder"));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_with_a_second_name_is_refused() {
        let (a, b) = (scratch("hard-in"), scratch("hard-out"));
        fs::write(b.join("secret.txt"), "x").unwrap();
        fs::hard_link(b.join("secret.txt"), a.join("innocent.txt")).unwrap();
        fs::write(a.join("plain.txt"), "x").unwrap();
        let p = UploadPolicy::new(&[s(&a)]).unwrap();
        assert_eq!(p.check_all(&[s(&a.join("innocent.txt"))]), Err(Refusal::NotUploadable), "a hard link to a file from elsewhere");
        assert!(p.check_all(&[s(&a.join("plain.txt"))]).is_ok());
    }

    #[test]
    fn more_kinds_of_secrets_and_a_dir_in_any_case_are_refused() {
        let a = scratch("sens2");
        fs::create_dir_all(a.join(".SSH")).unwrap();
        fs::write(a.join(".SSH").join("notes.txt"), "x").unwrap();
        for f in ["AuthKey.p8", "app.keystore", "terraform.tfstate", "prod.tfvars", ".pgpass", ".vault-token", "Web Data"] { fs::write(a.join(f), "x").unwrap(); }
        let p = UploadPolicy::new(&[s(&a)]).unwrap();
        for f in [".SSH/notes.txt", "AuthKey.p8", "app.keystore", "terraform.tfstate", "prod.tfvars", ".pgpass", ".vault-token", "Web Data"] {
            assert_eq!(p.check_all(&[s(&a.join(f))]), Err(Refusal::Sensitive), "{f}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn system_and_shared_folders_are_refused_as_upload_folders() {
        for d in ["/etc", "/usr/bin", "/tmp", "/var", "/private/tmp", "/System"] {
            if Path::new(d).exists() { assert!(UploadPolicy::new(&[d.to_string()]).is_err(), "{d}"); }
        }
    }

    #[test]
    fn a_big_file_is_refused() {
        let a = scratch("big");
        let f = fs::File::create(a.join("big.bin")).unwrap();
        f.set_len(MAX_FILE_BYTES + 1).unwrap(); // sparse
        let p = UploadPolicy::new(&[s(&a)]).unwrap();
        assert_eq!(p.check_all(&[s(&a.join("big.bin"))]), Err(Refusal::NotUploadable));
    }
}
