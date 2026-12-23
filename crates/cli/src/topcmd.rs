//! `deskhand top`: live view of daemon metrics (R7.8).
use crate::args::Cli;
use deskhand_core::{Api, ErrorCode, Metrics};
use deskhand_observability::top::{render_frame, TopTracker};
use deskhand_rpc::{unreachable_message, Client};
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const DEFAULT_INTERVAL_SECS: u64 = 1;

/// Render frames from `fetch` into `out`, sleeping `interval` between ticks.
/// Extracted so unit tests can drive fake snapshots without a live socket.
pub fn run_loop<F>(
    mut fetch: F,
    out: &mut dyn Write,
    is_tty: bool,
    once: bool,
    json: bool,
    interval: Duration,
    max_frames: Option<u64>,
) -> Result<(), String>
where
    F: FnMut() -> Result<Metrics, ErrorCode>,
{
    let mut tracker = TopTracker::new();
    let mut frame_idx = 0u64;
    loop {
        let m = fetch().map_err(|e| format!("failed to fetch daemon metrics: {e}"))?;
        let now = Instant::now();
        let rate = tracker.update(now, &m);
        let text = if json {
            let mut v = serde_json::to_value(&m).unwrap_or_default();
            if let Some(obj) = v.as_object_mut() {
                obj.insert("actions_per_minute".into(), serde_json::json!(rate));
            }
            format!("{v}\n")
        } else {
            // Never emit terminal control codes on `--once` or when stdout is not a TTY.
            let clear = !once && frame_idx > 0 && is_tty;
            let sep = if !once && frame_idx > 0 && !is_tty { "\n" } else { "" };
            format!("{sep}{}", render_frame(&m, rate, is_tty, clear))
        };
        if let Err(e) = out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
            if e.kind() == std::io::ErrorKind::BrokenPipe {
                return Ok(());
            }
            return Err(format!("write failed: {e}"));
        }
        frame_idx += 1;
        if once || max_frames.is_some_and(|n| frame_idx >= n) {
            return Ok(());
        }
        std::thread::sleep(interval);
    }
}

pub fn run(cli: &Cli, socket: &Path) -> Result<(), String> {
    let mut client = Client::connect_named(socket, "top")
        .map_err(|code| unreachable_message(code, socket))?;
    let is_tty = std::io::stdout().is_terminal();
    let interval = Duration::from_secs(cli.interval_secs.unwrap_or(DEFAULT_INTERVAL_SECS));
    let mut out = std::io::stdout().lock();
    run_loop(
        || client.metrics(),
        &mut out,
        is_tty,
        cli.once,
        cli.json,
        interval,
        cli.count,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_prints_one_frame_without_terminal_control_codes() {
        let m = Metrics {
            active_sessions: 1,
            uptime_ms: 10_000,
            actions: 5,
            last_action: Some("click".into()),
            last_outcome: Some("ok".into()),
            focus_steals: 2,
            rate_limited: 1,
            window_cache_hits: 8,
            window_cache_misses: 2,
            hung_app_refusals: 1,
            ..Metrics::default()
        };
        let mut out = Vec::new();
        run_loop(
            || Ok(m.clone()),
            &mut out,
            false,
            true,
            false,
            Duration::from_secs(1),
            None,
        )
        .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(!s.contains('\x1b'));
        assert!(s.contains("sessions 1"));
        assert!(s.contains("click"));
        assert!(s.contains("hung-app refusals"));
    }

    #[test]
    fn non_tty_multi_frame_never_emits_escape_codes() {
        let m = Metrics::default();
        let mut out = Vec::new();
        run_loop(
            || Ok(m.clone()),
            &mut out,
            false,
            false,
            false,
            Duration::ZERO,
            Some(2),
        )
        .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(!s.contains('\x1b'));
        assert_eq!(s.matches("deskhand top").count(), 2);
    }

    #[test]
    fn tty_multi_frame_clears_after_first_frame() {
        let m = Metrics::default();
        let mut out = Vec::new();
        run_loop(
            || Ok(m.clone()),
            &mut out,
            true,
            false,
            false,
            Duration::ZERO,
            Some(2),
        )
        .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert_eq!(s.matches("\x1b[2J\x1b[H").count(), 1);
    }
}
