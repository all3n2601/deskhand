//! `deskhand watch`: print an app's change events as they happen.
use crate::args::{Cli, Command};
use deskhand_core::{Engine, ErrorCode, Event, EventKind, EventSink, Platform};
use deskhand_rpc::Client;
use std::io::Write;
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn parse_kinds(names: &Option<Vec<String>>) -> Result<Option<Vec<EventKind>>, ErrorCode> {
    let Some(names) = names else { return Ok(None) };
    names
        .iter()
        .map(|n| serde_json::from_str::<EventKind>(&format!("\"{n}\"")).map_err(|_| ErrorCode::InvalidInput))
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

pub fn format_event(e: &Event, json: bool) -> String {
    if json {
        return serde_json::to_string(e).unwrap_or_default();
    }
    let kind = serde_json::to_string(&e.kind).unwrap_or_default().trim_matches('"').to_string();
    if e.kind == EventKind::Overflow {
        return format!("overflow: {} events dropped", e.dropped.unwrap_or(0));
    }
    let mut s = format!("{kind} {}", e.app);
    if let Some(id) = &e.id { s.push_str(&format!(" [{id}]")); }
    if let Some(r) = &e.role { s.push_str(&format!(" {r}")); }
    if let Some(t) = &e.title { s.push_str(&format!(" {}", deskhand_core::quote(t))); }
    if let Some(v) = &e.value { s.push_str(&format!(" = {}", deskhand_core::quote(v))); }
    s
}

/// Stops at `--count` events or `--for` seconds, whichever comes first; with
/// neither it runs until killed.
struct Limits { count: Option<u64>, deadline: Option<Instant> }

impl Limits {
    fn new(cli: &Cli) -> Self {
        Self { count: cli.count, deadline: cli.for_secs.map(|s| Instant::now() + Duration::from_secs(s)) }
    }
    fn wait(&self) -> Duration {
        let left = self.deadline.map(|d| d.saturating_duration_since(Instant::now()));
        left.map_or(Duration::from_millis(500), |l| l.min(Duration::from_millis(500)))
    }
    fn done(&self, seen: u64) -> bool {
        self.count.is_some_and(|c| seen >= c) || self.deadline.is_some_and(|d| Instant::now() >= d)
    }
}

pub fn run_remote(client: &mut Client, cli: &Cli, out: &mut dyn Write) -> Result<(), ErrorCode> {
    let Command::Watch { app } = &cli.command else { return Err(ErrorCode::InvalidInput) };
    let kinds = parse_kinds(&cli.kinds)?;
    client.subscribe(app, kinds.as_deref())?;
    let (limits, mut seen) = (Limits::new(cli), 0u64);
    while !limits.done(seen) {
        if let Some(ev) = client.next_event(limits.wait()) {
            writeln!(out, "{}", format_event(&ev.event, cli.json)).map_err(|_| ErrorCode::Unsupported)?;
            out.flush().ok();
            seen += 1;
        }
    }
    Ok(())
}

pub fn run_local<P: Platform>(engine: &mut Engine<P>, cli: &Cli, out: &mut dyn Write) -> Result<(), ErrorCode> {
    let Command::Watch { app } = &cli.command else { return Err(ErrorCode::InvalidInput) };
    let kinds = parse_kinds(&cli.kinds)?;
    engine.check(app)?;
    let (tx, rx) = channel();
    let sink: EventSink = Arc::new(move |e: Event| {
        if kinds.as_ref().is_none_or(|k| k.contains(&e.kind)) {
            let _ = tx.send(e);
        }
    });
    let _guard = engine.platform.subscribe(app, sink)?;
    let (limits, mut seen) = (Limits::new(cli), 0u64);
    while !limits.done(seen) {
        if let Ok(ev) = rx.recv_timeout(limits.wait()) {
            writeln!(out, "{}", format_event(&ev, cli.json)).map_err(|_| ErrorCode::Unsupported)?;
            out.flush().ok();
            seen += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_events_for_humans_and_machines() {
        let e = Event::new("TextEdit", EventKind::ValueChanged).with_id("0.1").with_role("AXTextArea").with_value("hi");
        assert_eq!(format_event(&e, false), "value_changed TextEdit [0.1] AXTextArea = \"hi\"");
        assert!(format_event(&e, true).starts_with("{\"app\":\"TextEdit\""));
        let mut o = Event::new("", EventKind::Overflow);
        o.dropped = Some(5);
        assert_eq!(format_event(&o, false), "overflow: 5 events dropped");
    }

    #[test]
    fn kinds_parse_or_fail_closed() {
        assert_eq!(parse_kinds(&Some(vec!["value_changed".into()])).unwrap(), Some(vec![EventKind::ValueChanged]));
        assert_eq!(parse_kinds(&None).unwrap(), None);
        assert_eq!(parse_kinds(&Some(vec!["bogus".into()])).unwrap_err(), ErrorCode::InvalidInput);
    }
}
