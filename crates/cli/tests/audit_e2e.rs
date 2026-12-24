//! The real binary: `deskhand audit --verify|--follow` and a daemon that rotates and reports a broken chain.
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_deskhand")) }

fn tmp(name: &str) -> PathBuf {
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::env::temp_dir().join(format!("dh-audit-e2e-{name}-{}-{n}", std::process::id()))
}

struct Daemon { child: Child, sock: PathBuf }

impl Daemon {
    fn start(audit: &Path, extra: &[&str]) -> Self {
        let sock = tmp("sock");
        let mut child = bin().args(["daemon", "--fake", "--socket"]).arg(&sock).arg("--audit").arg(audit).args(extra)
            .stderr(Stdio::piped()).spawn().unwrap();
        // the chain warning, if any, comes before the listening line
        let mut rd = BufReader::new(child.stderr.take().unwrap());
        let mut said = String::new();
        loop {
            let mut line = String::new();
            assert!(rd.read_line(&mut line).unwrap() > 0, "daemon exited: {said}");
            said += &line;
            if line.contains("listening") { break; }
        }
        std::thread::spawn(move || { let mut s = String::new(); let _ = std::io::Read::read_to_string(&mut rd, &mut s); });
        Daemon { child, sock }
    }
    fn cli(&self, args: &[&str]) -> (bool, String) {
        let o = bin().args(args).arg("--socket").arg(&self.sock).output().unwrap();
        (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.sock);
    }
}

fn audit(args: &[&str], log: &Path) -> (bool, String) {
    let o = bin().arg("audit").args(args).arg("--audit").arg(log).output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// A log with a few real records, written by a daemon.
fn make_log(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let log = dir.join("audit.jsonl");
    let d = Daemon::start(&log, &[]);
    for _ in 0..3 { d.cli(&["tree", "TextEdit"]); }
    let t0 = std::time::Instant::now();
    while std::fs::read_to_string(&log).unwrap_or_default().lines().count() < 9 {
        assert!(t0.elapsed().as_secs() < 5, "daemon wrote too little");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(d);
    log
}

#[test]
fn verify_passes_on_a_good_log_and_fails_on_an_edited_one() {
    let dir = tmp("verify");
    let log = make_log(&dir);
    let (ok, out) = audit(&["--verify"], &log);
    assert!(ok, "{out}");
    assert!(out.contains("hash chain intact") && out.contains("head hash: "), "{out}");

    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(&log, text.replacen("\"result\":\"ok\"", "\"result\":\"no\"", 1)).unwrap();
    let (ok, out) = audit(&["--verify"], &log);
    assert!(!ok, "{out}");
    assert!(out.contains("HASH CHAIN BROKEN") && out.contains("line 2"), "{out}");
    // without --verify it still shows the log, with the warning
    let (ok, out) = audit(&[], &log);
    assert!(ok && out.contains("HASH CHAIN BROKEN") && out.contains("\"seq\":1"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_daemon_starts_on_a_broken_chain_and_says_so_in_doctor_and_metrics() {
    let dir = tmp("doctor");
    let log = make_log(&dir);
    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(&log, text.replacen("\"result\":\"ok\"", "\"result\":\"no\"", 1)).unwrap();
    let d = Daemon::start(&log, &[]);
    let (ok, out) = d.cli(&["doctor"]);
    assert!(!ok, "{out}");
    assert!(out.contains("[FAIL] audit chain: the hash chain is broken at") && out.contains("line 2"), "{out}");
    let (_, out) = d.cli(&["tree", "TextEdit", "--metrics"]);
    assert!(out.contains("tree: "), "{out}");
    let (_, out) = d.cli(&["tree", "TextEdit", "--metrics", "--json"]);
    assert!(out.contains("\"audit_chain_broken\":true"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_healthy_daemon_reports_an_intact_chain() {
    let dir = tmp("healthy");
    std::fs::create_dir_all(&dir).unwrap();
    let d = Daemon::start(&dir.join("audit.jsonl"), &[]);
    let (ok, out) = d.cli(&["doctor"]);
    assert!(ok && out.contains("[ok] audit chain: intact"), "{out}");
    let (_, out) = d.cli(&["tree", "TextEdit", "--metrics"]);
    assert!(out.contains("\"audit_chain_broken\":false"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_daemon_rotates_at_the_configured_size_and_verify_follows_the_chain() {
    let dir = tmp("rotate");
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("audit.jsonl");
    let d = Daemon::start(&log, &["--audit-max-bytes", "1500", "--audit-keep", "3"]);
    for _ in 0..8 { d.cli(&["tree", "TextEdit"]); }
    let t0 = std::time::Instant::now();
    while !dir.join("audit.jsonl.2").exists() {
        assert!(t0.elapsed().as_secs() < 5, "never rotated");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(d);
    assert!(!dir.join("audit.jsonl.4").exists());
    let (ok, out) = audit(&["--verify"], &log);
    assert!(ok && out.contains("hash chain intact") && out.contains("file(s)"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn follow_streams_new_records_until_killed() {
    let dir = tmp("follow");
    let log = make_log(&dir);
    let mut f = bin().args(["audit", "--follow", "--audit"]).arg(&log).stdout(Stdio::piped()).spawn().unwrap();
    let mut rd = BufReader::new(f.stdout.take().unwrap());
    let mut line = String::new();
    // the backlog first (9 or more records, newest 20 shown)
    rd.read_line(&mut line).unwrap();
    assert!(line.starts_with("{\"seq\":1,"), "{line}");
    for _ in 1..9 { line.clear(); rd.read_line(&mut line).unwrap(); }
    // then a record written while it runs
    let d = Daemon::start(&log, &[]);
    d.cli(&["tree", "TextEdit"]);
    line.clear();
    rd.read_line(&mut line).unwrap();
    assert!(line.starts_with("{\"seq\":10,"), "a new session record follows the backlog: {line}");
    let _ = f.kill();
    let _ = f.wait();
    drop(d);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_jsonl_and_csv_include_chain_proof_and_verify_across_rotations() {
    let dir = tmp("export");
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("audit.jsonl");
    let d = Daemon::start(&log, &["--audit-max-bytes", "1500", "--audit-keep", "0"]);
    for _ in 0..8 { d.cli(&["tree", "TextEdit"]); }
    d.cli(&["append", "TextEdit", "0.1", "super-secret-typed-text"]);
    let t0 = std::time::Instant::now();
    while !dir.join("audit.jsonl.1").exists() {
        assert!(t0.elapsed().as_secs() < 5, "never rotated");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(d);

    let out_jsonl = dir.join("slice.jsonl");
    let proof_jsonl = dir.join("slice.proof.json");
    let (ok, out) = audit(
        &[
            "export", "--format", "jsonl", "--from-seq", "3", "--to-seq", "10",
            "--out", out_jsonl.to_str().unwrap(),
            "--proof", proof_jsonl.to_str().unwrap(),
            "--json",
        ],
        &log,
    );
    assert!(ok, "{out}");
    let proof: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    let proof_file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&proof_jsonl).unwrap()).unwrap();
    assert_eq!(proof, proof_file);
    assert_eq!(proof["chain_intact"], true);
    assert_eq!((proof["first_seq"].as_u64(), proof["last_seq"].as_u64(), proof["exported_records"].as_u64()), (Some(3), Some(10), Some(8)));
    assert!(proof["first_prev_hash"].as_str().is_some_and(|s| s.len() == 64));
    assert!(proof["first_hash"].as_str().is_some_and(|s| s.len() == 64));
    assert!(proof["last_hash"].as_str().is_some_and(|s| s.len() == 64));
    assert!(proof["log_head_hash"].as_str().is_some_and(|s| s.len() == 64));

    // Re-verify the exported JSONL slice independently using SHA-256 from first_prev_hash.
    let slice_text = std::fs::read_to_string(&out_jsonl).unwrap();
    assert_eq!(deskhand_core::sha256::hex(slice_text.as_bytes()), proof["export_sha256"].as_str().unwrap());
    let mut prev = proof["first_prev_hash"].as_str().unwrap().to_string();
    let mut last = String::new();
    for line in slice_text.lines() {
        let rec: deskhand_core::AuditRecord = serde_json::from_str(line).unwrap();
        assert_eq!(rec.prev.as_deref(), Some(prev.as_str()));
        prev = deskhand_core::sha256::hex(line.as_bytes());
        last = prev.clone();
    }
    assert_eq!(last, proof["last_hash"].as_str().unwrap());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&out_jsonl, &proof_jsonl] {
            let mode = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{} mode was {mode:o}", p.display());
        }
    }

    // CSV export across the whole log, including time window bounds.
    let first_rec: deskhand_core::AuditRecord = serde_json::from_str(slice_text.lines().next().unwrap()).unwrap();
    let out_csv = dir.join("all.csv");
    let (ok, out) = audit(
        &[
            "export", "--format", "csv",
            "--since", &first_rec.ts_ms.to_string(),
            "--until", "2099-01-01T00:00:00Z",
            "--out", out_csv.to_str().unwrap(),
        ],
        &log,
    );
    assert!(ok && out.contains("chain proof (intact, format=csv)"), "{out}");
    let csv_text = std::fs::read_to_string(&out_csv).unwrap();
    assert!(csv_text.starts_with("seq,ts_ms,session,event,app,detail,result,prev,hash\n"));
    assert!(!csv_text.contains("super-secret-typed-text"), "typed text must never appear in exported CSV");
    assert!(!slice_text.contains("super-secret-typed-text"), "typed text must never appear in exported JSONL");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_refuses_broken_chain_by_default_and_flags_it_with_allow_broken() {
    let dir = tmp("export-broken");
    let log = make_log(&dir);
    // Tamper with line 2, BEFORE the requested --from-seq 5 range.
    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(&log, text.replacen("\"result\":\"ok\"", "\"result\":\"no\"", 1)).unwrap();

    let blocked = dir.join("blocked.jsonl");
    let (ok, out) = audit(
        &["export", "--format", "jsonl", "--from-seq", "5", "--out", blocked.to_str().unwrap()],
        &log,
    );
    assert!(!ok && out.contains("refusing to export") && out.contains("line 2"), "{out}");
    assert!(!blocked.exists(), "refused export must not write output file");

    let proof_path = dir.join("broken.proof.json");
    let (ok, out) = audit(
        &[
            "export", "--format", "jsonl", "--from-seq", "5", "--allow-broken",
            "--out", blocked.to_str().unwrap(),
            "--proof", proof_path.to_str().unwrap(),
        ],
        &log,
    );
    assert!(ok && out.contains("WARNING") && out.contains("BROKEN"), "{out}");
    let proof: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&proof_path).unwrap()).unwrap();
    assert_eq!(proof["chain_intact"], false);
    assert!(proof["broken"].as_str().unwrap().contains("line 2"));
    assert!(blocked.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_never_writes_over_the_log_it_exports() {
    // mutation check: drop `check_targets` and the log is replaced by its own export
    let dir = tmp("export-self");
    let log = make_log(&dir);
    std::fs::copy(&log, dir.join("audit.jsonl.1")).unwrap(); // stands in for a rotated file
    let before = std::fs::read(&log).unwrap();
    let rotated_before = std::fs::read(dir.join("audit.jsonl.1")).unwrap();
    let dotted = dir.join(".").join("audit.jsonl");
    for (flag, target) in [
        ("--out", log.clone()),
        ("--out", dotted.clone()),
        ("--proof", log.clone()),
        ("--out", dir.join("audit.jsonl.1")),
        // names the log will use, even when nothing is there yet, and its lock file (mutation check: drop `reserved_name`)
        ("--out", dir.join("audit.jsonl.7")),
        ("--proof", dir.join("audit.jsonl.12")),
        ("--out", dir.join(".audit.jsonl.lock")),
    ] {
        let (ok, out) = audit(&["export", "--allow-broken", "--force", flag, target.to_str().unwrap()], &log);
        assert!(!ok && out.contains("is the audit log"), "{flag} {}: {out}", target.display());
    }
    #[cfg(unix)]
    {
        let link = dir.join("hard-link.jsonl");
        std::fs::hard_link(&log, &link).unwrap();
        let (ok, out) = audit(&["export", "--out", link.to_str().unwrap()], &log);
        assert!(!ok && out.contains("is the audit log"), "a hard link to the log: {out}");
    }
    let same = dir.join("same.json");
    let (ok, out) = audit(&["export", "--out", same.to_str().unwrap(), "--proof", same.to_str().unwrap()], &log);
    assert!(!ok && out.contains("same file"), "{out}");
    assert_eq!(std::fs::read(&log).unwrap(), before, "the log is untouched");
    assert_eq!(std::fs::read(dir.join("audit.jsonl.1")).unwrap(), rotated_before);
    assert!(!dir.join("audit.jsonl.7").exists() && !dir.join("audit.jsonl.12").exists());
    // a name that only looks alike is fine
    for free in ["audit.jsonl.7.csv", "audit.jsonl.x", "audit.jsonl.lock"] {
        let (ok, out) = audit(&["export", "--allow-broken", "--out", dir.join(free).to_str().unwrap()], &log);
        assert!(ok, "{free}: {out}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn with_force_an_export_replaces_an_existing_open_file_with_a_private_one() {
    // mutation check: put back the old writer (open the target with truncate, chmod after) and the symlink is written through
    use std::os::unix::fs::PermissionsExt;
    let dir = tmp("export-mode");
    let log = make_log(&dir);
    let out = dir.join("slice.jsonl");
    std::fs::write(&out, "old").unwrap();
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (ok, said) = audit(&["export", "--force", "--out", out.to_str().unwrap()], &log);
    assert!(ok, "{said}");
    assert_eq!(std::fs::metadata(&out).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(std::fs::read_to_string(&out).unwrap().starts_with("{\"seq\":1"));
    // a symlink at the target is replaced, never written through to the file it points at
    let victim = dir.join("victim.txt");
    std::fs::write(&victim, "keep me").unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).unwrap();
    let link = dir.join("link.jsonl");
    std::os::unix::fs::symlink(&victim, &link).unwrap();
    let (ok, said) = audit(&["export", "--force", "--out", link.to_str().unwrap()], &log);
    assert!(ok, "{said}");
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me", "the file behind the link is untouched");
    assert!(!std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(std::fs::metadata(&link).unwrap().permissions().mode() & 0o777, 0o600);
    // no temporary file is left behind
    assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_export_never_replaces_an_existing_file_without_force() {
    // mutation check: drop the up-front check and `commit`'s hard link no-clobber, and "keep me" is replaced
    let dir = tmp("export-noclobber");
    let log = make_log(&dir);
    let out = dir.join("slice.jsonl");
    let proof = dir.join("proof.json");
    for (flag, existing) in [("--out", &out), ("--proof", &proof)] {
        std::fs::write(existing, "keep me").unwrap();
        let (ok, said) = audit(&["export", "--out", out.to_str().unwrap(), "--proof", proof.to_str().unwrap()], &log);
        assert!(!ok, "{flag}: {said}");
        assert!(said.contains("already exists") && said.contains("--force"), "{said}");
        assert_eq!(std::fs::read_to_string(existing).unwrap(), "keep me", "{flag}");
        // neither output is written when one of them is refused
        let other = if existing == &out { &proof } else { &out };
        assert!(!other.exists(), "{flag}: {} written", other.display());
        std::fs::remove_file(existing).unwrap();
    }
    // a symlink counts as existing (even a dangling one)
    #[cfg(unix)]
    {
        let link = dir.join("dangling.jsonl");
        std::os::unix::fs::symlink(dir.join("nowhere"), &link).unwrap();
        let (ok, said) = audit(&["export", "--out", link.to_str().unwrap()], &log);
        assert!(!ok && said.contains("already exists"), "{said}");
        assert!(!dir.join("nowhere").exists());
    }
    // free names: both written
    let (ok, said) = audit(&["export", "--out", out.to_str().unwrap(), "--proof", proof.to_str().unwrap()], &log);
    assert!(ok, "{said}");
    assert!(std::fs::read_to_string(&out).unwrap().starts_with("{\"seq\":1"));
    assert!(std::fs::read_to_string(&proof).unwrap().contains("chain_intact"));
    assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_directory_made_for_an_export_is_private() {
    // mutation check: `create_dir_all` (umask mode, 0755 typically) and the new directories are listable by others
    use std::os::unix::fs::PermissionsExt;
    let dir = tmp("export-dir");
    let log = make_log(&dir);
    let out = dir.join("new").join("deeper").join("slice.jsonl");
    let (ok, said) = audit(&["export", "--out", out.to_str().unwrap()], &log);
    assert!(ok, "{said}");
    for d in [dir.join("new"), dir.join("new").join("deeper")] {
        assert_eq!(std::fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o700, "{}", d.display());
    }
    assert_eq!(std::fs::metadata(&out).unwrap().permissions().mode() & 0o777, 0o600);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_export_whose_proof_cannot_be_written_is_not_left_behind() {
    // mutation check: keep --out when committing --proof fails, and slice.jsonl is left without its proof
    let dir = tmp("export-proof-fails");
    let log = make_log(&dir);
    let out = dir.join("slice.jsonl");
    // a directory with something in it cannot be renamed over, even with --force
    let proof = dir.join("proof.json");
    std::fs::create_dir_all(proof.join("inside")).unwrap();
    let (ok, said) = audit(&["export", "--force", "--out", out.to_str().unwrap(), "--proof", proof.to_str().unwrap()], &log);
    assert!(!ok, "{said}");
    assert!(said.contains("removed"), "{said}");
    assert!(!out.exists(), "the export is not kept without its proof");
    assert!(!std::fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
    let _ = std::fs::remove_dir_all(&dir);
}
