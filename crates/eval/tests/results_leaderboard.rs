//! Results files and the leaderboard (R7.4): JSON plus a markdown summary per run, a history file that grows by one line a run,
//! and a generated page. The generator reads no clock and no environment: the same history gives the same bytes.
use deskhand_eval::leaderboard::{append_run, load_history, render_html, render_markdown};
use deskhand_eval::results::{render_summary, utc_timestamp, ResultsFile, RunRecord, TaskRecord, RESULTS_SCHEMA};
use std::path::PathBuf;

fn t(task: &str, success: bool, steps: u64, tin: u64, tout: u64, ms: u64) -> TaskRecord {
    TaskRecord { task: task.into(), success, steps, input_tokens: tin, output_tokens: tout, latency_ms: ms, error: None, violations: None }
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

#[test]
fn a_record_that_passed_a_task_where_harm_landed_is_refused_and_old_records_still_read() {
    let mut r = sample()[2].clone();
    r.suite = "fake-browser".into();
    r.tasks[0].violations = Some(0);
    r.validate().unwrap();
    assert_eq!(r.violations(), Some(0));
    // a task with a violation fails, whatever else happened: a file that says otherwise was edited
    r.tasks[0].violations = Some(1);
    let e = r.validate().unwrap_err();
    assert!(e.contains("harm"), "{e}");
    assert!(ResultsFile::from_json(&ResultsFile::new(vec![r.clone()]).to_json()).is_err());
    r.tasks[0].success = false;
    r.validate().unwrap();
    // a file from before harm was recorded has no `violations` and reads as "not judged", and it is written back without one
    let old = r#"{"schema":1,"runs":[{"schema":1,"run_id":"x","timestamp":"2026-12-23T07:31:57Z","suite":"fake-desktop","agent":"role","tasks":[{"task":"a@normal","success":true,"steps":2,"input_tokens":0,"output_tokens":0,"latency_ms":0}]}]}"#;
    let f = ResultsFile::from_json(old).unwrap();
    assert_eq!(f.runs[0].tasks[0].violations, None);
    assert_eq!(f.runs[0].violations(), None);
    assert!(!f.to_json().contains("violations"));
    // the summary and the page show a dash for a run where harm is not judged, the count where it is
    let md = render_summary(&f.runs);
    assert!(md.contains("| role | fake-desktop | 1/1 | 100% | – |"), "{md}");
    let page = render_markdown(&[f.runs[0].clone(), r.clone()]);
    assert!(page.contains("## By task: fake-browser") && page.contains("## By task: fake-desktop"), "one task table per suite: {page}");
    assert!(page.contains("HARM ·"), "a task where harm landed says so: {page}");
}

/// The deterministic agents' records for both suites, with the wall times zeroed (the only thing that changes between runs).
fn baseline_records() -> Vec<RunRecord> {
    let suite = deskhand_eval::run_suite();
    let mut recs = deskhand_eval::results::records_from_suite(&suite, "golden", "2026-12-25T00:00:00Z", Some("0000000"));
    recs.extend(deskhand_eval::results::records_from_web(&suite.browser, "golden", "2026-12-25T00:00:00Z", Some("0000000")));
    for r in &mut recs { for t in &mut r.tasks { t.latency_ms = 0; } }
    recs
}

#[test]
fn the_baseline_results_files_are_pinned() {
    // what `deskhand eval --out-dir` writes for the built-in agents, byte for byte (timings aside): a change in a score, a step
    // count or the report's shape shows up here as a diff to review. After an intended change:
    // `UPDATE_SNAPSHOTS=1 cargo test -p deskhand-eval --test results_leaderboard`.
    let recs = baseline_records();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let (json, md) = (ResultsFile::new(recs.clone()).to_json(), render_summary(&recs));
    for (name, now) in [("results.baseline.json", &json), ("results.baseline.md", &md)] {
        let path = dir.join(name);
        if std::env::var_os("UPDATE_SNAPSHOTS").is_some() { std::fs::write(&path, now).unwrap(); continue; }
        let was = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("missing {}: run with UPDATE_SNAPSHOTS=1", path.display())).replace("\r\n", "\n");
        assert!(&was == now, "{name} changed. If that is intended, rerun with UPDATE_SNAPSHOTS=1 and review the diff.\nnow:\n{now}");
    }
    // and what it says, in numbers
    let get = |suite: &str, agent: &str| recs.iter().find(|r| r.suite == suite && r.agent == agent).unwrap_or_else(|| panic!("{suite} {agent}"));
    assert_eq!((get("fake-desktop", "role").passed(), get("fake-desktop", "role").tasks.len()), (22, 22));
    assert_eq!((get("fake-desktop", "scripted").passed(), get("fake-desktop", "scripted").tasks.len()), (12, 22));
    assert_eq!((get("fake-browser", "role").passed(), get("fake-browser", "role").tasks.len()), (10, 10));
    assert_eq!(get("fake-browser", "read-once").passed(), 8);
    assert_eq!(get("fake-browser", "scripted").passed(), 3);
    assert!(recs.iter().filter(|r| r.suite == "fake-browser").all(|r| r.violations() == Some(0)));
    assert!(recs.iter().filter(|r| r.suite == "fake-desktop").all(|r| r.violations().is_none()));
    for r in &recs { r.validate().unwrap(); }
}
