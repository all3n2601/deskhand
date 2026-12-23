//! Guard for roadmap R4.7: a loop that reads lines from stdin or a pipe must go through the bounded
//! readers in `deskhand_rpc` (`read_bounded_line*`, `discard_line`), never `read_line` / `.lines()`, which
//! allocate without limit for a peer that never sends a newline. See docs/fuzzing.md, "Bounded readers:
//! rules for new stdio loops". A new loop that trips this test should use the bounded reader; add an
//! allowlist entry below only with a reason that says why the input cannot be untrusted or unbounded.
use std::path::{Path, PathBuf};

/// `(path suffix, reason)`: files allowed to read lines without a bound.
const ALLOWED: &[(&str, &str)] = &[
    ("crates/cli/src/approvals.rs", "reads the person's own typed answer at an interactive terminal prompt (one short reply), not a protocol stream"),
];

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..") }

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display())) {
        let p = e.unwrap().path();
        if p.is_dir() { rust_files(&p, out); } else if p.extension().is_some_and(|x| x == "rs") { out.push(p); }
    }
}

/// Why this source line reads untrusted input without a bound, if it does.
fn unbounded_read(line: &str) -> Option<&'static str> {
    let code = line.split("//").next().unwrap_or("");
    if code.contains(".read_line(") { return Some("read_line"); }
    let streamish = ["stdin", "stdout", "BufReader", "input", "reader", "pipe", "stream", "socket"];
    let on_stream = streamish.iter().any(|w| code.contains(w));
    if code.contains(".lines()") && on_stream { return Some(".lines() on a stream"); }
    if (code.contains(".read_to_string(") || code.contains(".read_to_end(")) && on_stream { return Some("read_to_end/read_to_string on a stream"); }
    None
}

#[test]
fn stdio_loops_read_through_the_bounded_readers() {
    let mut files = Vec::new();
    for krate in ["mcp", "cli"] { rust_files(&root().join("crates").join(krate).join("src"), &mut files); }
    assert!(files.len() > 5, "found only {} source files: is the layout still crates/<name>/src?", files.len());
    let mut hits = Vec::new();
    for f in files {
        let rel = f.strip_prefix(root()).unwrap().to_string_lossy().replace('\\', "/");
        if ALLOWED.iter().any(|(p, _)| rel.ends_with(p)) { continue; }
        for (i, line) in std::fs::read_to_string(&f).unwrap().lines().enumerate() {
            if let Some(why) = unbounded_read(line) { hits.push(format!("{rel}:{}: {why}: {}", i + 1, line.trim())); }
        }
    }
    assert!(hits.is_empty(), "unbounded line reads (use deskhand_rpc::read_bounded_line*, see docs/fuzzing.md):\n{}", hits.join("\n"));
}

#[test]
fn the_guard_recognises_the_patterns_it_exists_for() {
    for bad in [
        "input.read_line(&mut s)?;",
        "for l in std::io::stdin().lock().lines() {",
        "let lines = BufReader::new(child_stdout).lines();",
        "reader.read_to_string(&mut buf)?;",
        "stream.read_to_end(&mut v)?;",
    ] {
        assert!(unbounded_read(bad).is_some(), "not flagged: {bad}");
    }
    for fine in [
        "read_bounded_line(&mut input, MAX_LINE)",
        "let n = text.lines().count();",
        "std::fs::read_to_string(&path)?;",
        "// input.read_line(&mut s) is what not to do",
    ] {
        assert!(unbounded_read(fine).is_none(), "flagged: {fine}");
    }
    for (p, why) in ALLOWED { assert!(root().join(p).exists(), "allowlisted file {p} is gone: drop the entry"); assert!(why.len() > 20); }
}
