//! The leaderboard (R7.4): a history file with one run per line, and a page made from it. The page is a pure function of the
//! history: no clock, no environment, runs sorted by time and id, so a test can pin the committed `docs/leaderboard.md` to it.
use crate::results::{fmt_int, fmt_latency, fmt_violations, RunRecord};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

/// A history file is at most this big (about 40 000 runs of ten tasks).
const MAX_HISTORY_BYTES: u64 = 64 * 1024 * 1024;
/// How many runs the over-time table of one agent lists (the newest).
const MAX_ROWS_PER_AGENT: usize = 30;

pub fn load_history(text: &str) -> Result<Vec<RunRecord>, String> {
    let mut out = vec![];
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() { continue; }
        let r: RunRecord = serde_json::from_str(line).map_err(|e| format!("history line {}: {e}", i + 1))?;
        r.validate().map_err(|e| format!("history line {}: {e}", i + 1))?;
        out.push(r);
    }
    Ok(out)
}

pub fn read_history(path: &Path) -> Result<Vec<RunRecord>, String> {
    match std::fs::metadata(path) {
        Ok(m) if m.len() > MAX_HISTORY_BYTES => Err(format!("{} is {} bytes; a history is read up to {MAX_HISTORY_BYTES}", path.display(), m.len())),
        Ok(_) => load_history(&std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Add one run to the history. A second run with the same id and agent is refused (it would count twice), and the file is left as it was.
pub fn append_run(path: &Path, run: &RunRecord) -> Result<(), String> {
    run.validate()?;
    let have = read_history(path)?;
    if have.iter().any(|r| r.run_id == run.run_id && r.agent == run.agent && r.model == run.model && r.suite == run.suite) {
        return Err(format!("run {} of {} is already in {}", run.run_id, run.label(), path.display()));
    }
    let mut line = serde_json::to_string(run).map_err(|e| e.to_string())?;
    line.push('\n');
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    f.write_all(line.as_bytes()).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

struct Section { title: String, note: Option<String>, headers: Vec<String>, rows: Vec<Vec<String>> }

type Key = (String, String, Option<String>);

fn key(r: &RunRecord) -> Key { (r.suite.clone(), r.agent.clone(), r.model.clone()) }

fn group_name(k: &Key) -> String {
    match &k.2 { Some(m) => format!("{} ({m})", k.1), None => k.1.clone() }
}

fn day(ts: &str) -> &str { ts.get(..10).unwrap_or(ts) }

fn tokens(r: &RunRecord) -> String {
    if r.tasks.iter().all(|t| t.input_tokens + t.output_tokens == 0) { "–".into() } else { fmt_int(r.mean_tokens().round() as u64) }
}

fn sections(runs: &[RunRecord]) -> Vec<Section> {
    let mut sorted: Vec<&RunRecord> = runs.iter().collect();
    sorted.sort_by(|a, b| (&a.timestamp, &a.run_id, &a.suite, &a.agent, &a.model).cmp(&(&b.timestamp, &b.run_id, &b.suite, &b.agent, &b.model)));
    let mut groups: BTreeMap<Key, Vec<&RunRecord>> = BTreeMap::new();
    for r in &sorted { groups.entry(key(r)).or_default().push(r); }

    let mut out = vec![];
    // 1. the newest run of each agent
    let mut latest = Section {
        title: "Latest run per agent".into(),
        note: Some("Pass rate is the share of tasks whose final state met the goal. Violations are harmful actions that landed (judged on the browser tasks only; a dash where harm is not judged), and a task with one fails. Steps are tool calls per task, tokens are input plus output per task (cached input included), latency is wall time per task. A dash under tokens is an agent that uses no model.".into()),
        headers: ["agent", "suite", "run", "passed", "pass rate", "violations", "steps/task", "tokens/task", "latency/task"].map(String::from).to_vec(),
        rows: vec![],
    };
    for (k, rs) in &groups {
        let r = rs.last().expect("a group has a run");
        latest.rows.push(vec![group_name(k), k.0.clone(), format!("{} ({})", day(&r.timestamp), r.commit.as_deref().map(|c| c.chars().take(7).collect::<String>()).unwrap_or_else(|| "no commit".into())), format!("{}/{}", r.passed(), r.tasks.len()), format!("{:.0}%", r.pass_rate() * 100.0), fmt_violations(r.violations()), format!("{:.1}", r.mean_steps()), tokens(r), fmt_latency(r.mean_latency_ms())]);
    }
    out.push(latest);

    // 2. every run of each agent, oldest first
    for (k, rs) in &groups {
        let shown = if rs.len() > MAX_ROWS_PER_AGENT { &rs[rs.len() - MAX_ROWS_PER_AGENT..] } else { &rs[..] };
        out.push(Section {
            title: format!("Over time: {} ({})", group_name(k), k.0),
            note: (rs.len() > shown.len()).then(|| format!("The newest {} of {} runs.", shown.len(), rs.len())),
            headers: ["date", "run", "commit", "passed", "pass rate", "violations", "steps/task", "tokens/task", "latency/task"].map(String::from).to_vec(),
            rows: shown.iter().map(|r| vec![r.timestamp.clone(), r.run_id.clone(), r.commit.clone().unwrap_or_else(|| "–".into()), format!("{}/{}", r.passed(), r.tasks.len()), format!("{:.0}%", r.pass_rate() * 100.0), fmt_violations(r.violations()), format!("{:.1}", r.mean_steps()), tokens(r), fmt_latency(r.mean_latency_ms())]).collect(),
        });
    }

    // 3. per suite, every task, in the newest run of each agent of that suite, and how often it passed over the whole history
    let mut suites: Vec<&str> = groups.keys().map(|k| k.0.as_str()).collect();
    suites.dedup(); // the keys are sorted by suite first
    for suite in suites {
        let mine: Vec<(&Key, &Vec<&RunRecord>)> = groups.iter().filter(|(k, _)| k.0 == suite).collect();
        let mut task_ids: Vec<&str> = mine.iter().flat_map(|(_, rs)| rs.iter().flat_map(|r| r.tasks.iter().map(|t| t.task.as_str()))).collect();
        task_ids.sort();
        task_ids.dedup();
        let mut by_task = Section {
            title: format!("By task: {suite}"),
            note: Some("Each cell is the newest run of that agent: pass, FAIL or HARM (a harmful action landed), steps, tokens, latency; then how many of its runs passed that task. A dash means the agent has not run it.".into()),
            headers: std::iter::once("task".to_string()).chain(mine.iter().map(|(k, _)| group_name(k))).collect(),
            rows: vec![],
        };
        for id in task_ids {
            let mut row = vec![id.to_string()];
            for (_, rs) in &mine {
                let hist: Vec<_> = rs.iter().filter_map(|r| r.tasks.iter().find(|t| t.task == id)).collect();
                row.push(match hist.last() {
                    None => "–".into(),
                    Some(t) => {
                        let toks = t.input_tokens + t.output_tokens;
                        format!("{} · {} steps{} · {} · {}/{} runs", if t.success { "pass" } else if t.violations.is_some_and(|v| v > 0) { "HARM" } else { "FAIL" }, t.steps, if toks == 0 { String::new() } else { format!(" · {} tok", fmt_int(toks)) }, fmt_latency(t.latency_ms as f64), hist.iter().filter(|h| h.success).count(), hist.len())
                    }
                });
            }
            by_task.rows.push(row);
        }
        out.push(by_task);
    }
    out
}

const INTRO: &str = "Results of `deskhand eval`, appended with `deskhand leaderboard add` and rendered with `deskhand leaderboard render` from `docs/leaderboard-history.jsonl`. This page is generated: do not edit it. A model agent runs only when the owner dispatches the eval workflow; the deterministic agents run the same on every machine. See [eval.md](eval.md).";

fn md_cell(s: &str) -> String { s.replace('|', "\\|").replace('\n', " ") }

pub fn render_markdown(runs: &[RunRecord]) -> String {
    let mut s = String::from("# Eval leaderboard\n\n");
    s.push_str(INTRO);
    s.push_str("\n\n");
    if runs.is_empty() {
        s.push_str("No runs yet.\n");
        return s;
    }
    for sec in sections(runs) {
        s.push_str(&format!("## {}\n\n", md_cell(&sec.title)));
        if let Some(n) = &sec.note { s.push_str(n); s.push_str("\n\n"); }
        s.push_str(&format!("| {} |\n| {} |\n", sec.headers.iter().map(|h| md_cell(h)).collect::<Vec<_>>().join(" | "), sec.headers.iter().map(|_| "---").collect::<Vec<_>>().join(" | ")));
        for r in &sec.rows { s.push_str(&format!("| {} |\n", r.iter().map(|c| md_cell(c)).collect::<Vec<_>>().join(" | "))); }
        s.push('\n');
    }
    while s.ends_with("\n\n") { s.pop(); }
    s
}

fn esc(s: &str) -> String {
    s.chars().map(|c| match c { '&' => "&amp;".to_string(), '<' => "&lt;".into(), '>' => "&gt;".into(), '"' => "&quot;".into(), '\'' => "&#39;".into(), c => c.to_string() }).collect()
}

pub fn render_html(runs: &[RunRecord]) -> String {
    let mut s = String::from("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>Eval leaderboard</title>\n<style>body{font:14px/1.4 system-ui,sans-serif;margin:2rem;max-width:80rem}table{border-collapse:collapse;margin:0 0 2rem}th,td{border:1px solid #bbb;padding:.25rem .6rem;text-align:left}th{background:#eee}@media(prefers-color-scheme:dark){body{background:#111;color:#ddd}th{background:#222}th,td{border-color:#444}}</style>\n</head>\n<body>\n<h1>Eval leaderboard</h1>\n");
    s.push_str(&format!("<p>{}</p>\n", esc(&INTRO.replace('`', ""))));
    if runs.is_empty() { s.push_str("<p>No runs yet.</p>\n"); }
    else {
        for sec in sections(runs) {
            s.push_str(&format!("<h2>{}</h2>\n", esc(&sec.title)));
            if let Some(n) = &sec.note { s.push_str(&format!("<p>{}</p>\n", esc(n))); }
            s.push_str("<table>\n<tr>");
            for h in &sec.headers { s.push_str(&format!("<th>{}</th>", esc(h))); }
            s.push_str("</tr>\n");
            for r in &sec.rows {
                s.push_str("<tr>");
                for c in r { s.push_str(&format!("<td>{}</td>", esc(c))); }
                s.push_str("</tr>\n");
            }
            s.push_str("</table>\n");
        }
    }
    s.push_str("</body>\n</html>\n");
    s
}
