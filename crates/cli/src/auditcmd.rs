//! `deskhand audit export`: export a range/time-window of the hash-chained audit log as JSON Lines
//! or CSV, verifying the entire chain while exporting and producing a chain proof (R4.6).
use crate::args::Cli;
use deskhand_core::{parse_timestamp_ms, ExportFilter, ExportFormat};
use deskhand_rpc::{export_audit, make_private};
use std::io::Write;
use std::path::Path;

/// The directory `path` goes in, created user-only (0700, on Unix) with any parents it lacks, so a directory made for an
/// export never lets other users list it. One that is already there is left as it is.
fn parent_dir(path: &Path) -> Result<std::path::PathBuf, String> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };
    if !parent.exists() {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(&parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    Ok(parent)
}

/// `data` in a new file next to `path`, private to this user from the first byte (created mode 0600, a user-only ACL
/// on Windows) and synced; `commit` moves it to `path`. The caller removes it if it is never committed.
fn stage(path: &Path, data: &str) -> Result<std::path::PathBuf, String> {
    let parent = parent_dir(path)?;
    let name = path.file_name().ok_or_else(|| format!("{} is not a file name", path.display()))?.to_string_lossy().into_owned();
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = parent.join(format!(".{name}.{}-{}.tmp", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let written = (|| -> Result<(), String> {
        let mut f = opts.open(&tmp).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        make_private(&tmp, 0o600).map_err(|e| format!("cannot restrict {}: {e}", tmp.display()))?;
        f.write_all(data.as_bytes()).and_then(|()| f.sync_all()).map_err(|e| format!("cannot write {}: {e}", tmp.display()))
    })();
    match written {
        Ok(()) => Ok(tmp),
        Err(e) => { let _ = std::fs::remove_file(&tmp); Err(e) }
    }
}

/// Move a staged file to `path`. With `force`, an existing file there is replaced, never written through, so its mode
/// or owner does not carry over (a symlink there is replaced, not followed). Without it, anything already at `path`
/// (a symlink included) is refused, and atomically: a hard link is never made over an existing name. Where hard links
/// are not supported, a check that the name is free, then the rename.
fn commit(tmp: &Path, path: &Path, force: bool, flag: &str) -> Result<(), String> {
    let exists = || format!("{flag} {} already exists: pass --force to replace it", path.display());
    let moved = if force {
        std::fs::rename(tmp, path).map_err(|e| format!("cannot write {}: {e}", path.display()))
    } else {
        match std::fs::hard_link(tmp, path) {
            Ok(()) => { let _ = std::fs::remove_file(tmp); Ok(()) }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(exists()),
            Err(_) if std::fs::symlink_metadata(path).is_ok() => Err(exists()),
            Err(_) => std::fs::rename(tmp, path).map_err(|e| format!("cannot write {}: {e}", path.display())),
        }
    };
    if moved.is_err() { let _ = std::fs::remove_file(tmp); }
    moved
}

/// `p` with its directory resolved (symlinks, `..`), whether or not the file itself exists yet.
fn resolved(p: &Path) -> Option<std::path::PathBuf> {
    if let Ok(c) = std::fs::canonicalize(p) { return Some(c); }
    let parent = match p.parent() { Some(d) if !d.as_os_str().is_empty() => d, _ => Path::new(".") };
    Some(std::fs::canonicalize(parent).ok()?.join(p.file_name()?))
}

/// Whether `a` and `b` name the same file: the same resolved path, or (Unix) the same inode, which a hard link shares.
fn same_file(a: &Path, b: &Path) -> bool {
    if let (Some(x), Some(y)) = (resolved(a), resolved(b)) {
        if x == y { return true; }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(x), Ok(y)) = (std::fs::metadata(a), std::fs::metadata(b)) {
            return x.dev() == y.dev() && x.ino() == y.ino();
        }
    }
    false
}

/// Whether `t` names, in the log's own folder, a file the log uses or will use: a rotated file to come (`<log>.<digits>`,
/// which the next rotation would take over, or which `audit export` would read as part of the log) or the writer's lock
/// (`.<log>.lock`). By name, so it holds before the file exists and whatever is there now.
fn reserved_name(log_path: &Path, t: &Path) -> bool {
    let dir = |p: &Path| std::fs::canonicalize(match p.parent() { Some(d) if !d.as_os_str().is_empty() => d, _ => Path::new(".") }).ok();
    let (Some(log_name), Some(name)) = (log_path.file_name(), t.file_name()) else { return false };
    let (log_name, name) = (log_name.to_string_lossy(), name.to_string_lossy());
    if dir(log_path).is_none() || dir(log_path) != dir(t) { return false; }
    let rotated = name.strip_prefix(&format!("{log_name}.")).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    rotated || *name == format!(".{log_name}.lock")
}

/// Refuse an output path that is the audit log itself, one of its rotated files (or a name a rotation will use), its lock
/// file, or the other output: writing it would replace the record being exported. `--force` does not change that. Without `force`, refuse one that already exists (before the export is read;
/// `commit` refuses it again if it appears meanwhile).
fn check_targets(log_path: &Path, out: Option<&Path>, proof: Option<&Path>, force: bool) -> Result<(), String> {
    let logs = deskhand_rpc::audit_log_files(log_path);
    for (flag, t) in [("--out", out), ("--proof", proof)] {
        let Some(t) = t else { continue };
        if same_file(t, log_path) || logs.iter().any(|l| same_file(t, l)) || reserved_name(log_path, t) {
            return Err(format!("{flag} {} is the audit log, one of its rotated files (one to come included) or its lock file: writing it would destroy what is exported or confuse the next rotation. Choose another file", t.display()));
        }
        if !force && std::fs::symlink_metadata(t).is_ok() {
            return Err(format!("{flag} {} already exists: pass --force to replace it", t.display()));
        }
    }
    if let (Some(o), Some(p)) = (out, proof) {
        if same_file(o, p) { return Err(format!("--out and --proof name the same file ({})", o.display())); }
    }
    Ok(())
}

/// Write `--out`, then `--proof`: both are staged first, and a proof that cannot be written takes the export it
/// vouches for away with it, so neither is left without the other.
fn write_outputs(cli: &Cli, data: &str, proof: &deskhand_core::ChainProof) -> Result<(), String> {
    let out_path = cli.out.as_deref().map(Path::new);
    let proof_path = cli.proof.as_deref().map(Path::new);
    let proof_json = serde_json::to_string_pretty(proof).map_err(|e| e.to_string())? + "\n";
    let out_tmp = out_path.map(|p| stage(p, data)).transpose()?;
    let proof_tmp = match proof_path.map(|p| stage(p, &proof_json)).transpose() {
        Ok(t) => t,
        Err(e) => {
            if let Some(t) = &out_tmp { let _ = std::fs::remove_file(t); }
            return Err(e);
        }
    };
    if let (Some(t), Some(p)) = (&out_tmp, out_path) {
        if let Err(e) = commit(t, p, cli.force, "--out") {
            if let Some(pt) = &proof_tmp { let _ = std::fs::remove_file(pt); }
            return Err(e);
        }
    }
    if let (Some(t), Some(p)) = (&proof_tmp, proof_path) {
        if let Err(e) = commit(t, p, cli.force, "--proof") {
            if let Some(o) = out_path { let _ = std::fs::remove_file(o); }
            return Err(format!("{e} (the export written to --out was removed: it is not kept without its proof)"));
        }
    }
    Ok(())
}

pub fn run_export(cli: &Cli, log_path: &Path, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), String> {
    let fmt = match cli.export_format.as_deref() {
        None | Some("jsonl") => ExportFormat::Jsonl,
        Some(s) => ExportFormat::parse(s)
            .ok_or_else(|| format!("unknown --format {s:?} (use jsonl or csv)"))?,
    };
    let since_ms = cli.since.as_deref().map(parse_timestamp_ms).transpose()?;
    let until_ms = cli.until.as_deref().map(parse_timestamp_ms).transpose()?;
    let filter = ExportFilter {
        from_seq: cli.from_seq,
        to_seq: cli.to_seq,
        since_ms,
        until_ms,
    };
    check_targets(log_path, cli.out.as_deref().map(Path::new), cli.proof.as_deref().map(Path::new), cli.force)?;
    let (data, proof) = export_audit(log_path, &filter, fmt)?;
    if !proof.chain_intact && !cli.allow_broken {
        let where_broken = proof.broken.as_deref().unwrap_or("unknown break");
        return Err(format!(
            "refusing to export: audit hash chain is broken at {where_broken} (pass --allow-broken to export anyway and flag it in the proof)"
        ));
    }
    if !proof.chain_intact {
        let _ = writeln!(
            err,
            "WARNING: exporting audit log with BROKEN hash chain (--allow-broken): {}",
            proof.broken.as_deref().unwrap_or("unknown break")
        );
    }
    write_outputs(cli, &data, &proof)?;
    let rendered_proof = if cli.json {
        serde_json::to_string(&proof).map_err(|e| e.to_string())? + "\n"
    } else {
        proof.render()
    };
    if cli.out.is_some() {
        out.write_all(rendered_proof.as_bytes()).map_err(|e| e.to_string())?;
    } else {
        out.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
        err.write_all(rendered_proof.as_bytes()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("dh-auditcmd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn commit_without_force_refuses_a_name_taken_after_the_check() {
        // what the up-front check cannot see: a file that appears between it and the write
        // (mutation check: `rename` without force and "late" is replaced)
        let d = dir("commit");
        let target = d.join("out.jsonl");
        let tmp = stage(&target, "export").unwrap();
        std::fs::write(&target, "late").unwrap();
        let e = commit(&tmp, &target, false, "--out").unwrap_err();
        assert!(e.contains("already exists") && e.contains("--force"), "{e}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "late");
        assert!(!tmp.exists(), "the staged file is removed");
        // with force it is replaced
        let tmp = stage(&target, "export").unwrap();
        commit(&tmp, &target, true, "--out").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "export");
        // a free name is taken, and the staged file goes
        let free = d.join("free.jsonl");
        let tmp = stage(&free, "x").unwrap();
        commit(&tmp, &free, false, "--out").unwrap();
        assert_eq!(std::fs::read_to_string(&free).unwrap(), "x");
        assert!(!tmp.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
