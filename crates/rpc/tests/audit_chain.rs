//! The audit log's hash chain, rotation and `follow`. Each way of tampering is tried and must be seen.
use deskhand_core::{AuditSink, NewEntry};
use deskhand_rpc::{follow_audit, verify_audit, verify_audit_chain, AuditOptions, FileLog};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dh-chain-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn entry(i: u64) -> NewEntry {
    NewEntry { ts_ms: i, session: "s".into(), event: format!("e{i}"), app: Some("TextEdit".into()), detail: None, result: "ok".into() }
}

fn write_log(path: &Path, n: u64) {
    let mut f = FileLog::open(path).unwrap();
    for i in 0..n { f.append(entry(i)).unwrap(); }
}

fn lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).unwrap().lines().map(String::from).collect()
}

fn put(path: &Path, ls: &[String]) {
    std::fs::write(path, ls.join("\n") + "\n").unwrap();
}

fn seq_of(l: &str) -> u64 { serde_json::from_str::<serde_json::Value>(l).unwrap()["seq"].as_u64().unwrap() }

/// Rewrite `seq` so that only the hash chain, not the numbering, gives an edit away.
fn renumber(ls: &[String], from: u64) -> Vec<String> {
    ls.iter().enumerate().map(|(i, l)| {
        let mut v: serde_json::Value = serde_json::from_str(l).unwrap();
        v["seq"] = (from + i as u64).into();
        serde_json::to_string(&v).unwrap()
    }).collect()
}

#[test]
fn every_record_names_the_one_before_it() {
    let d = dir("links");
    let log = d.join("a.jsonl");
    write_log(&log, 4);
    let ls = lines(&log);
    let prevs: Vec<String> = ls.iter().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["prev"].as_str().unwrap().to_string()).collect();
    assert_eq!(prevs[0], "0".repeat(64), "the first record starts from the genesis value");
    assert_eq!(prevs.iter().collect::<std::collections::HashSet<_>>().len(), 4, "each prev differs");
    let r = verify_audit_chain(&log).unwrap();
    assert_eq!((r.records, r.legacy, r.last_seq), (4, 0, 4));
    assert!(r.broken.is_none());
    // the head is what the next record will carry
    let head = r.head.unwrap();
    FileLog::open(&log).unwrap().append(entry(9)).unwrap();
    let last = lines(&log).pop().unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&last).unwrap()["prev"], head.as_str());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_chain_carries_on_across_restarts() {
    let d = dir("restart");
    let log = d.join("a.jsonl");
    write_log(&log, 3);
    write_log(&log, 3);
    let r = verify_audit_chain(&log).unwrap();
    assert_eq!((r.records, r.last_seq), (6, 6));
    assert!(r.broken.is_none());
    assert!(FileLog::open(&log).unwrap().chain_break().is_none());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn editing_a_byte_in_a_record_is_seen_at_the_record_after_it() {
    let d = dir("edit");
    let log = d.join("a.jsonl");
    write_log(&log, 5);
    let mut ls = lines(&log);
    ls[1] = ls[1].replace("\"result\":\"ok\"", "\"result\":\"no\"");
    put(&log, &ls);
    let b = verify_audit_chain(&log).unwrap().broken.expect("an edited record must be detected");
    assert_eq!((b.line, b.seq), (3, 3), "{b}");
    // a single flipped digit in a timestamp is enough
    write_log_fresh(&log, 5);
    let mut ls = lines(&log);
    ls[2] = ls[2].replace("\"ts_ms\":2", "\"ts_ms\":3");
    put(&log, &ls);
    assert_eq!(verify_audit_chain(&log).unwrap().broken.unwrap().seq, 4);
    let _ = std::fs::remove_dir_all(&d);
}

fn write_log_fresh(path: &Path, n: u64) {
    let _ = std::fs::remove_file(path);
    write_log(path, n);
}

#[test]
fn removing_a_record_is_seen_even_when_the_numbers_are_fixed_up() {
    let d = dir("delete");
    let log = d.join("a.jsonl");
    write_log(&log, 5);
    let mut ls = lines(&log);
    ls.remove(2);
    // without fixing seq, the gap itself is the damage
    put(&log, &ls);
    assert!(verify_audit(&log).unwrap_err().contains("expected seq 3"));
    // with the numbers after the gap fixed up, the hash chain still gives it away
    let fixed: Vec<String> = ls[..2].iter().cloned().chain(renumber(&ls[2..], 3)).collect();
    put(&log, &fixed);
    let b = verify_audit_chain(&log).unwrap().broken.expect("a removed record must be detected");
    assert_eq!(b.seq, 3, "{b}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn reordering_records_is_seen() {
    let d = dir("reorder");
    let log = d.join("a.jsonl");
    write_log(&log, 5);
    let mut ls = lines(&log);
    ls.swap(1, 3);
    put(&log, &ls);
    assert!(verify_audit(&log).is_err(), "swapped lines break the numbering");
    put(&log, &renumber(&ls, 1));
    assert!(verify_audit_chain(&log).unwrap().broken.is_some(), "and still the chain, if the numbers are repaired");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_forged_record_inserted_in_the_middle_is_seen() {
    let d = dir("insert");
    let log = d.join("a.jsonl");
    write_log(&log, 4);
    let mut ls = lines(&log);
    let forged = ls[1].replace("e1", "forged");
    ls.insert(2, forged);
    put(&log, &renumber(&ls, 1));
    assert!(verify_audit_chain(&log).unwrap().broken.is_some());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_record_without_a_hash_after_hashed_ones_is_seen() {
    let d = dir("strip");
    let log = d.join("a.jsonl");
    write_log(&log, 4);
    let mut ls = lines(&log);
    let mut v: serde_json::Value = serde_json::from_str(&ls[2]).unwrap();
    v.as_object_mut().unwrap().remove("prev");
    ls[2] = serde_json::to_string(&v).unwrap();
    put(&log, &ls);
    assert_eq!(verify_audit_chain(&log).unwrap().broken.unwrap().seq, 3);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn cutting_records_off_the_end_changes_the_head_hash() {
    // nothing in the file can show this, so the head is what you keep elsewhere
    let d = dir("truncate");
    let log = d.join("a.jsonl");
    write_log(&log, 5);
    let head = verify_audit_chain(&log).unwrap().head;
    let ls = lines(&log);
    put(&log, &ls[..3]);
    let r = verify_audit_chain(&log).unwrap();
    assert!(r.broken.is_none());
    assert_ne!(r.head, head);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_broken_chain_is_reported_at_open_and_does_not_stop_the_log() {
    let d = dir("open");
    let log = d.join("a.jsonl");
    write_log(&log, 5);
    let mut ls = lines(&log);
    ls[1] = ls[1].replace("\"result\":\"ok\"", "\"result\":\"no\"");
    put(&log, &ls);
    let mut f = FileLog::open(&log).expect("a broken chain must not refuse to start");
    let why = f.chain_break().expect("and must be reported");
    assert!(why.contains("line 3") && why.contains("seq 3"), "{why}");
    assert_eq!(f.append(entry(9)).unwrap(), 6, "numbering goes on");
    drop(f);
    // the same first break is still the one reported afterwards
    let again = FileLog::open(&log).unwrap().chain_break().unwrap();
    assert!(again.contains("line 3"), "{again}");
    assert_eq!(verify_audit_chain(&log).unwrap().broken.unwrap().seq, 3);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn logs_from_before_the_chain_existed_are_accepted_as_a_legacy_prefix() {
    let d = dir("legacy");
    let log = d.join("a.jsonl");
    let legacy: Vec<String> = (1..=3).map(|i| format!("{{\"seq\":{i},\"ts_ms\":{i},\"session\":\"s\",\"event\":\"old{i}\",\"app\":\"TextEdit\",\"result\":\"ok\"}}")).collect();
    put(&log, &legacy);
    assert_eq!(verify_audit(&log).unwrap(), 3);
    let mut f = FileLog::open(&log).unwrap();
    assert!(f.chain_break().is_none());
    assert_eq!(f.append(entry(1)).unwrap(), 4);
    assert_eq!(f.append(entry(2)).unwrap(), 5);
    drop(f);
    let r = verify_audit_chain(&log).unwrap();
    assert_eq!((r.records, r.legacy, r.last_seq), (5, 3, 5));
    assert!(r.broken.is_none());

    // the chain starts at the first new record, but it is anchored on the last old line
    let mut ls = lines(&log);
    ls[2] = ls[2].replace("old3", "edited");
    put(&log, &ls);
    assert_eq!(verify_audit_chain(&log).unwrap().broken.unwrap().seq, 4);

    // an unhashed record after hashed ones is not legacy
    ls[2] = ls[2].replace("edited", "old3");
    put(&log, &ls);
    assert!(verify_audit_chain(&log).unwrap().broken.is_none());
    put(&log, &lines(&log).into_iter().chain([legacy[0].replace("\"seq\":1", "\"seq\":6")]).collect::<Vec<_>>());
    assert_eq!(verify_audit_chain(&log).unwrap().broken.unwrap().seq, 6);
    let _ = std::fs::remove_dir_all(&d);
}

fn small() -> AuditOptions { AuditOptions { max_bytes: 700, keep: 2 } }

fn fill(log: &Path, n: u64, opts: AuditOptions) {
    let mut f = FileLog::open_with(log, opts).unwrap();
    for i in 0..n { f.append(entry(i)).unwrap(); }
}

#[test]
fn the_log_rotates_by_size_and_keeps_only_the_newest_files() {
    let d = dir("rotate");
    let log = d.join("a.jsonl");
    fill(&log, 40, small());
    let (p1, p2, p3) = (d.join("a.jsonl.1"), d.join("a.jsonl.2"), d.join("a.jsonl.3"));
    assert!(p1.exists() && p2.exists(), "two previous files are kept");
    assert!(!p3.exists(), "and no more than that");
    for f in [&log, &p1, &p2] {
        assert!(std::fs::metadata(f).unwrap().len() <= 700, "{} over the limit", f.display());
    }
    // newest first: .1 ends right where the active file begins
    let last1 = seq_of(lines(&p1).last().unwrap());
    assert_eq!(seq_of(&lines(&log)[0]), last1 + 1, "numbering continues across the rotation");
    assert_eq!(seq_of(lines(&p2).last().unwrap()), seq_of(&lines(&p1)[0]) - 1);
    // the first record of the new file names the last hash of the old
    let r = verify_audit_chain(&log).unwrap();
    assert_eq!(r.files.len(), 3);
    assert!(r.broken.is_none(), "{:?}", r.broken);
    assert_eq!(r.last_seq, 40);
    assert!(r.records < 40, "the oldest records were deleted with their file");
    assert!(FileLog::open_with(&log, small()).unwrap().chain_break().is_none());
    // and the active file alone still checks out against the one before it
    assert_eq!(verify_audit(&log).unwrap(), 40);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn rotation_survives_a_restart_and_the_chain_goes_on() {
    let d = dir("rotate-restart");
    let log = d.join("a.jsonl");
    fill(&log, 15, small());
    fill(&log, 15, small());
    let r = verify_audit_chain(&log).unwrap();
    assert!(r.broken.is_none(), "{:?}", r.broken);
    assert_eq!(r.last_seq, 30);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_crash_between_the_rename_and_the_new_file_loses_nothing() {
    let d = dir("rotate-crash");
    let log = d.join("a.jsonl");
    fill(&log, 15, small());
    let before = verify_audit_chain(&log).unwrap();
    // the daemon died after moving the file aside and before creating the new one
    std::fs::rename(&log, d.join("a.jsonl.new")).unwrap();
    let mut x = 1;
    while d.join(format!("a.jsonl.{x}")).exists() { x += 1; }
    for i in (1..x).rev() { std::fs::rename(d.join(format!("a.jsonl.{i}")), d.join(format!("a.jsonl.{}", i + 1))).unwrap(); }
    std::fs::rename(d.join("a.jsonl.new"), d.join("a.jsonl.1")).unwrap();
    assert!(!log.exists());
    let mut f = FileLog::open_with(&log, small()).unwrap();
    assert!(f.chain_break().is_none());
    assert_eq!(f.append(entry(1)).unwrap(), before.last_seq + 1);
    drop(f);
    assert!(verify_audit_chain(&log).unwrap().broken.is_none());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn editing_or_removing_a_rotated_file_is_seen() {
    let d = dir("rotate-tamper");
    let log = d.join("a.jsonl");
    fill(&log, 40, small());
    let (p1, p2) = (d.join("a.jsonl.1"), d.join("a.jsonl.2"));
    let keep = std::fs::read(&p1).unwrap();

    let mut ls = lines(&p1);
    ls[1] = ls[1].replace("\"result\":\"ok\"", "\"result\":\"no\"");
    put(&p1, &ls);
    assert!(verify_audit_chain(&log).unwrap().broken.is_some(), "edit inside a rotated file");

    // editing the last record of a rotated file is seen from the first record of the next file
    std::fs::write(&p1, &keep).unwrap();
    let mut ls = lines(&p1);
    let n = ls.len() - 1;
    ls[n] = ls[n].replace("\"result\":\"ok\"", "\"result\":\"no\"");
    put(&p1, &ls);
    let b = verify_audit_chain(&log).unwrap().broken.unwrap();
    assert_eq!(b.file, log, "{b}");
    // ... and by the daemon at its next start
    assert!(FileLog::open_with(&log, small()).unwrap().chain_break().is_some());

    // removing the newest previous file leaves the active one starting at a seq nothing leads to
    std::fs::write(&p1, &keep).unwrap();
    std::fs::remove_file(&p1).unwrap();
    assert!(verify_audit_chain(&log).unwrap().broken.is_some(), "a removed rotated file");
    assert!(FileLog::open_with(&log, small()).unwrap().chain_break().is_some());

    // removing a file from the middle of the set
    let _ = std::fs::remove_dir_all(&d);
    let d = dir("rotate-tamper2");
    let log = d.join("a.jsonl");
    fill(&log, 60, AuditOptions { max_bytes: 700, keep: 4 });
    std::fs::remove_file(d.join("a.jsonl.2")).unwrap();
    assert!(verify_audit_chain(&log).unwrap().broken.is_some());
    let _ = p2;
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn rotation_never_replaces_an_archive_however_many_there_are() {
    let d = dir("many");
    let log = d.join("a.jsonl");
    // one small valid log, then 1,200 archives that are copies of it (more than any fixed scan limit)
    fill(&log, 2, AuditOptions { max_bytes: 0, keep: 0 });
    let one = std::fs::read(&log).unwrap();
    std::fs::remove_file(&log).unwrap();
    for n in 1..=1200 { std::fs::write(d.join(format!("a.jsonl.{n}")), &one).unwrap(); }
    let count = |d: &Path| std::fs::read_dir(d).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("a.jsonl.")).count();
    assert_eq!(count(&d), 1200);
    fill(&log, 12, AuditOptions { max_bytes: 700, keep: 0 }); // rotates a few times
    let after = count(&d);
    assert!(after > 1200, "rotation added archives: {after}");
    // contiguous: nothing was replaced and nothing skipped
    for n in 1..=after { assert!(d.join(format!("a.jsonl.{n}")).exists(), "archive {n} is missing"); }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn keep_zero_archives_every_rotated_file_and_the_chain_covers_them_all() {
    let d = dir("keep0");
    let log = d.join("a.jsonl");
    fill(&log, 60, AuditOptions { max_bytes: 700, keep: 0 });
    fill(&log, 3, AuditOptions { max_bytes: 700, keep: 0 }); // after a restart too
    let files = std::fs::read_dir(&d).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("a.jsonl.")).count();
    assert!(files >= 4, "nothing was deleted: {files} archived files");
    let r = verify_audit_chain(&log).unwrap();
    assert!(r.broken.is_none(), "{:?}", r.broken);
    assert_eq!((r.last_seq, r.records), (63, 63), "every record is still there");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_max_of_zero_never_rotates() {
    let d = dir("norotate");
    let log = d.join("a.jsonl");
    fill(&log, 40, AuditOptions { max_bytes: 0, keep: 2 });
    assert!(!d.join("a.jsonl.1").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn rotated_files_are_private() {
    let d = dir("private");
    let log = d.join("a.jsonl");
    fill(&log, 20, small());
    assert!(deskhand_rpc::is_owner_only(&d.join("a.jsonl.1")));
    assert!(deskhand_rpc::is_owner_only(&log));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_torn_last_record_is_still_cut_off_and_the_chain_stays_intact() {
    let d = dir("torn");
    let log = d.join("a.jsonl");
    write_log(&log, 3);
    let mut text = std::fs::read_to_string(&log).unwrap();
    text.push_str("{\"seq\":4,\"ts_ms\":9,\"sess");
    std::fs::write(&log, &text).unwrap();
    let mut f = FileLog::open(&log).unwrap();
    assert_eq!(f.append(entry(10)).unwrap(), 4);
    drop(f);
    let r = verify_audit_chain(&log).unwrap();
    assert_eq!(r.records, 4);
    assert!(r.broken.is_none());
    let _ = std::fs::remove_dir_all(&d);
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Shared {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> { self.0.lock().unwrap().extend_from_slice(b); Ok(b.len()) }
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}
impl Shared {
    fn seqs(&self) -> Vec<u64> {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap().lines().map(seq_of).collect()
    }
}

fn eventually(mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn follow_prints_the_tail_then_new_lines_and_goes_through_a_rotation() {
    let d = dir("follow");
    let log = d.join("a.jsonl");
    fill(&log, 3, small());
    assert_eq!(lines(&log).len(), 3, "still one file");
    let out = Shared::default();
    let stop = Arc::new(AtomicBool::new(false));
    let t = {
        let (log, mut out, stop) = (log.clone(), out.clone(), Arc::clone(&stop));
        std::thread::spawn(move || follow_audit(&log, 2, &mut out, &stop, Duration::from_millis(5)).unwrap())
    };
    eventually(|| out.seqs() == [2, 3]);
    // new records appear; enough of them to rotate more than once
    // (keeping every file: what a slow follower can be caught up from is a matter of `keep`)
    let mut f = FileLog::open_with(&log, AuditOptions { max_bytes: 700, keep: 20 }).unwrap();
    for i in 0..30 { f.append(entry(i)).unwrap(); }
    eventually(|| out.seqs().last() == Some(&33));
    assert_eq!(out.seqs(), (2..=33).collect::<Vec<_>>(), "nothing skipped or repeated across the rotations");
    stop.store(true, Ordering::Relaxed);
    t.join().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn follow_never_skips_a_record_while_the_writer_rotates_continuously() {
    let d = dir("follow-race");
    let log = d.join("a.jsonl");
    fill(&log, 1, AuditOptions { max_bytes: 700, keep: 0 });
    let out = Shared::default();
    let stop = Arc::new(AtomicBool::new(false));
    let t = {
        let (log, mut out, stop) = (log.clone(), out.clone(), Arc::clone(&stop));
        std::thread::spawn(move || follow_audit(&log, 1, &mut out, &stop, Duration::from_millis(1)).unwrap())
    };
    eventually(|| out.seqs() == [1]);
    // about three records per file: a rotation every few appends, name shifts all the time
    let mut f = FileLog::open_with(&log, AuditOptions { max_bytes: 700, keep: 0 }).unwrap();
    for i in 0..600 {
        f.append(entry(i)).unwrap();
        if i % 7 == 0 { std::thread::sleep(Duration::from_micros(300)); }
    }
    eventually(|| out.seqs().last() == Some(&601));
    assert_eq!(out.seqs(), (1..=601).collect::<Vec<_>>(), "nothing skipped or repeated while the names kept shifting");
    stop.store(true, Ordering::Relaxed);
    t.join().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn follow_waits_for_a_log_that_does_not_exist_yet_and_stops_on_request() {
    let d = dir("follow-wait");
    let log = d.join("later.jsonl");
    let out = Shared::default();
    let stop = Arc::new(AtomicBool::new(false));
    let t = {
        let (log, mut out, stop) = (log.clone(), out.clone(), Arc::clone(&stop));
        std::thread::spawn(move || follow_audit(&log, 20, &mut out, &stop, Duration::from_millis(5)).unwrap())
    };
    std::thread::sleep(Duration::from_millis(30));
    write_log(&log, 2);
    eventually(|| out.seqs() == [1, 2]);
    stop.store(true, Ordering::Relaxed);
    t.join().unwrap();

    // a waiting follower also stops
    let stop = Arc::new(AtomicBool::new(true));
    follow_audit(&d.join("never.jsonl"), 1, &mut Shared::default(), &stop, Duration::from_millis(5)).unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn follow_prints_only_whole_lines() {
    let d = dir("follow-partial");
    let log = d.join("a.jsonl");
    write_log(&log, 1);
    let out = Shared::default();
    let stop = Arc::new(AtomicBool::new(false));
    let t = {
        let (log, mut out, stop) = (log.clone(), out.clone(), Arc::clone(&stop));
        std::thread::spawn(move || follow_audit(&log, 1, &mut out, &stop, Duration::from_millis(5)).unwrap())
    };
    eventually(|| out.seqs() == [1]);
    use std::io::Write;
    let mut raw = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    raw.write_all(b"{\"seq\":2,").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(String::from_utf8(out.0.lock().unwrap().clone()).unwrap().lines().count(), 1, "half a record is not printed");
    raw.write_all(b"\"ts_ms\":1,\"session\":\"s\",\"event\":\"e\",\"result\":\"ok\"}\n").unwrap();
    eventually(|| out.seqs() == [1, 2]);
    stop.store(true, Ordering::Relaxed);
    t.join().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_second_writer_on_the_same_log_is_refused_so_the_chain_cannot_fork() {
    let d = dir("one-writer");
    let log = d.join("a.jsonl");
    let mut first = FileLog::open(&log).unwrap();
    let e = FileLog::open(&log).err().expect("a second writer must be refused");
    assert!(e.contains("already being written"), "{e}");
    // the first writer goes on, and the chain holds
    first.append(deskhand_core::NewEntry { ts_ms: 1, session: "s".into(), event: "e".into(), app: None, detail: None, result: "ok".into() }).unwrap();
    drop(first);
    // the lock went with the writer: the next one opens and continues the same chain
    let mut again = FileLog::open(&log).unwrap();
    again.append(deskhand_core::NewEntry { ts_ms: 2, session: "s".into(), event: "e".into(), app: None, detail: None, result: "ok".into() }).unwrap();
    drop(again);
    assert!(verify_audit_chain(&log).unwrap().broken.is_none());
    // the lock file is hidden and not one of the log's files
    assert!(d.join(".a.jsonl.lock").exists());
    assert!(!std::fs::read_dir(&d).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("a.jsonl.")));
    let _ = std::fs::remove_dir_all(&d);
}
