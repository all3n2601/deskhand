//! Results files and the leaderboard (R7.4): JSON plus a markdown summary per run, a history file that grows by one line a run,
//! and a generated page. The generator reads no clock and no environment: the same history gives the same bytes.
use deskhand_eval::leaderboard::{append_run, load_history, render_html, render_markdown};
use deskhand_eval::results::{render_summary, utc_timestamp, ResultsFile, RunRecord, TaskRecord, RESULTS_SCHEMA};
use std::path::PathBuf;

fn t(task: &str, success: bool, steps: u64, tin: u64, tout: u64, ms: u64) -> TaskRecord {
    TaskRecord { task: task.into(), success, steps, input_tokens: tin, output_tokens: tout, latency_ms: ms, error: None }
}

fn run(id: &str, ts: &str, agent: &str, model: Option<&str>, tasks: Vec<TaskRecord>) -> RunRecord {
    RunRecord { schema: RESULTS_SCHEMA, run_id: id.into(), timestamp: ts.into(), commit: Some("abc1234".into()), suite: "fake-desktop".into(), agent: agent.into(), model: model.map(String::from), tasks }
}

fn sample() -> Vec<RunRecord> {
    vec![
        run("r1", "2026-12-20T10:00:00Z", "llm", Some("claude-opus-5-5"), vec![t("a@normal", true, 2, 3000, 100, 4000), t("b@normal", false, 6, 9000, 300, 12000)]),
        run("r2", "2026-12-22T10:00:00Z", "llm", Some("claude-opus-5-5"), vec![t("a@normal", true, 2, 3200, 90, 3500), t("b@normal", true, 4, 7000, 250, 9000)]),
        run("r3", "2026-12-22T11:00:00Z", "role", None, vec![t("a@normal", true, 2, 0, 0, 1), t("b@normal", true, 3, 0, 0, 1)]),
    ]
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dh-lb-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_run_record_round_trips_and_checks_itself() {
    let r = &sample()[0];
    let file = ResultsFile { schema: RESULTS_SCHEMA, runs: vec![r.clone()] };
    let text = file.to_json();
    let back = ResultsFile::from_json(&text).unwrap();
    assert_eq!(back.runs, vec![r.clone()]);
    // wrong schema, no agent, no tasks, an absurd timestamp: all refused
    assert!(ResultsFile::from_json(&text.replace("\"schema\": 1", "\"schema\": 99")).is_err());
    let mut bad = r.clone();
    bad.agent = String::new();
    assert!(bad.validate().is_err());
    let mut bad = r.clone();
    bad.tasks.clear();
    assert!(bad.validate().is_err());
    let mut bad = r.clone();
    bad.timestamp = "yesterday".into();
    assert!(bad.validate().is_err());
    let mut bad = r.clone();
    bad.run_id = "has space\nnewline".into();
    assert!(bad.validate().is_err());
    assert!(ResultsFile::from_json("not json").is_err());
}

#[test]
fn the_pass_rate_and_the_means_are_what_the_tasks_say() {
    let r = &sample()[0];
    assert_eq!(r.passed(), 1);
    assert_eq!(r.pass_rate(), 0.5);
    assert_eq!(r.mean_steps(), 4.0);
    assert_eq!(r.mean_tokens(), (3100.0 + 9300.0) / 2.0);
    assert_eq!(r.mean_latency_ms(), 8000.0);
}

#[test]
fn the_summary_names_each_run_and_lists_what_failed() {
    let md = render_summary(&sample()[..1]);
    assert!(md.contains("llm") && md.contains("claude-opus-5-5"), "{md}");
    assert!(md.contains("1/2") && md.contains("50%"), "{md}");
    assert!(md.contains("b@normal"), "the failed task is listed: {md}");
    assert!(!md.contains("`a@normal`"), "a task that passed is not listed as failed: {md}");
}

#[test]
fn timestamps_are_utc_and_exact() {
    assert_eq!(utc_timestamp(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc_timestamp(1_000_000_000), "2001-09-09T01:46:40Z");
    assert_eq!(utc_timestamp(1_798_000_000), "2026-12-23T04:26:40Z");
    assert_eq!(utc_timestamp(951_782_400), "2000-02-29T00:00:00Z");
}

#[test]
fn appending_writes_one_line_a_run_and_refuses_a_repeat() {
    let dir = tmp("append");
    let path = dir.join("history.jsonl");
    for r in sample() { append_run(&path, &r).unwrap(); }
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.lines().count(), 3);
    assert!(text.ends_with('\n'));
    let loaded = load_history(&text).unwrap();
    assert_eq!(loaded, sample());
    // the same run (same id and agent) twice would double its weight: refused, file unchanged
    let e = append_run(&path, &sample()[1]).unwrap_err();
    assert!(e.contains("already"), "{e}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    // a damaged history is an error with its line number, not a quiet skip
    let e = load_history("{\"not\": \"a run\"}\n").unwrap_err();
    assert!(e.contains("line 1"), "{e}");
}

#[test]
fn the_generator_is_deterministic() {
    let runs = sample();
    let a = render_markdown(&runs);
    assert_eq!(a, render_markdown(&runs), "same input, same bytes");
    let mut shuffled = runs.clone();
    shuffled.reverse();
    shuffled.swap(0, 1);
    assert_eq!(a, render_markdown(&shuffled), "the order of the history file does not matter");
    assert_eq!(render_html(&runs), render_html(&shuffled));
    // no clock: nothing in the page is the time it was made
    assert!(!a.contains("Generated at"));
}

#[test]
fn the_page_shows_pass_rate_steps_tokens_and_latency_per_agent_and_per_task_over_time() {
    let md = render_markdown(&sample());
    // per agent, latest run: r2 beat r1
    assert!(md.contains("100%"), "{md}");
    assert!(md.contains("claude-opus-5-5"));
    // steps/task of r2 = 3, tokens/task = (3290 + 7250) / 2 = 5270, latency = 6250 ms
    assert!(md.contains("3.0"), "{md}");
    assert!(md.contains("5,270"), "{md}");
    assert!(md.contains("6.2 s") || md.contains("6.3 s") || md.contains("6,250 ms"), "{md}");
    // over time: both dates of the llm agent appear, in order
    let sec = &md[md.find("## Over time: llm").unwrap()..];
    let (i, j) = (sec.find("2026-12-20").unwrap(), sec.find("2026-12-22").unwrap());
    assert!(i < j, "oldest first: {sec}");
    // per task: both tasks are rows
    assert!(md.contains("| a@normal") && md.contains("| b@normal"), "{md}");
    // the deterministic agent has no tokens: a dash, not 0
    assert!(md.contains("–"), "{md}");
}

#[test]
fn an_empty_history_says_so_and_html_escapes_what_it_shows() {
    assert!(render_markdown(&[]).contains("No runs yet"));
    let mut r = sample();
    r[0].agent = "<script>alert(1)</script>".into();
    let html = render_html(&r);
    assert!(!html.contains("<script>alert"), "{html}");
    assert!(html.contains("&lt;script&gt;"));
    assert!(html.starts_with("<!DOCTYPE html>"));
}

#[test]
fn the_committed_leaderboard_is_what_the_generator_makes_from_the_committed_history() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let history = std::fs::read_to_string(root.join("leaderboard-history.jsonl")).expect("docs/leaderboard-history.jsonl");
    let now = render_markdown(&load_history(&history).unwrap());
    let page = root.join("leaderboard.md");
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&page, &now).unwrap();
        return;
    }
    let was = std::fs::read_to_string(&page).expect("docs/leaderboard.md").replace("\r\n", "\n");
    assert!(was == now, "docs/leaderboard.md is out of date: run `UPDATE_SNAPSHOTS=1 cargo test -p deskhand-eval --test results_leaderboard` and commit it");
}
