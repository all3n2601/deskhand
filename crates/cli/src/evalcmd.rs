//! `deskhand eval` and `deskhand replay`.
use crate::args::{Cli, Command};
use deskhand_core::Engine;
use deskhand_eval::{render, run_suite, tasks};
use deskhand_trace::{replay, Trace};
use std::path::Path;

pub fn run_eval(cli: &Cli) -> Result<(), String> {
    let report = run_suite();
    if let Some(dir) = &cli.traces {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {dir}: {e}"))?;
        for r in &report.results {
            if let Some(t) = &r.trace {
                let name = format!("{}.{}.jsonl", r.agent, r.task.replace('@', "-"));
                std::fs::write(Path::new(dir).join(name), t.to_jsonl()).map_err(|e| format!("cannot write trace: {e}"))?;
            }
        }
    }
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
    } else {
        print!("{}", render(&report));
    }
    if report.summaries.iter().any(|s| !s.all_replays_identical) {
        return Err("some runs did not replay identically".into());
    }
    Ok(())
}

pub fn run_replay(cli: &Cli) -> Result<(), String> {
    let Command::Replay { file } = &cli.command else { return Err("not a replay command".into()) };
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let trace = Trace::from_jsonl(&text)?;
    if trace.header.backend != "fake" {
        return Err(format!(
            "this trace was recorded on the {:?} backend; replay currently runs only fake-backend traces \
             (a real app would have to be put back in its recorded starting state first)",
            trace.header.backend
        ));
    }
    let id = trace.header.scenario.clone().ok_or("trace has no scenario to replay against")?;
    let task = tasks().into_iter().find(|t| t.id == id).ok_or_else(|| format!("unknown scenario {id:?}"))?;
    let mut engine = Engine::new(task.platform(), task.policy.clone());
    let report = replay(&trace, &mut engine);
    println!("{file}: {} steps replayed against {id}", report.steps);
    if report.identical() {
        println!("identical: every result matched the recording");
        Ok(())
    } else {
        for m in &report.mismatches {
            println!("step {}: expected {:?}, got {:?}", m.step, m.expected, m.got);
        }
        Err(format!("{} step(s) differ", report.mismatches.len()))
    }
}
