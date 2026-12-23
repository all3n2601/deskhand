//! Live `deskhand top` tracker and table renderer (R7.8).
//!
//! Computes actions/minute from daemon `Metrics` snapshots and formats a fixed-column
//! summary table. Never emits terminal control sequences when stdout is not a TTY.
use deskhand_core::{one_line, Metrics};
use std::time::Instant;

/// Tracks consecutive `Metrics` snapshots to compute live actions/minute.
#[derive(Debug, Default)]
pub struct TopTracker {
    prev: Option<(Instant, u64)>,
}

impl TopTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Update tracker with the newest sample and return actions per minute.
    pub fn update(&mut self, now: Instant, m: &Metrics) -> f64 {
        let rate = match self.prev {
            Some((prev_at, prev_actions)) => {
                let dt = now.saturating_duration_since(prev_at).as_secs_f64();
                if dt > 0.0 {
                    m.actions.saturating_sub(prev_actions) as f64 * 60.0 / dt
                } else {
                    0.0
                }
            }
            None => {
                if m.uptime_ms > 0 && m.actions > 0 {
                    m.actions as f64 * 60_000.0 / m.uptime_ms as f64
                } else {
                    0.0
                }
            }
        };
        self.prev = Some((now, m.actions));
        rate
    }
}

/// Format one `deskhand top` frame.
///
/// Emits ANSI clear-screen/home control codes ONLY when both `is_tty` and `clear_screen` are true.
pub fn render_frame(m: &Metrics, actions_per_min: f64, is_tty: bool, clear_screen: bool) -> String {
    let mut out = String::new();
    if is_tty && clear_screen {
        out.push_str("\x1b[2J\x1b[H");
    }
    let last_act = m.last_action.as_deref().map(one_line).unwrap_or_else(|| "none".into());
    let last_out = m.last_outcome.as_deref().map(one_line).unwrap_or_else(|| "-".into());
    let cache_total = m.window_cache_hits + m.window_cache_misses;
    let hit_pct = if cache_total > 0 {
        format!("{:.1}%", m.window_cache_hits as f64 * 100.0 / cache_total as f64)
    } else {
        "n/a".into()
    };
    let uptime_s = m.uptime_ms / 1000;
    let taint_note = if m.taint_sessions > 0 {
        format!(" (tainted={})", m.taint_sessions)
    } else {
        String::new()
    };
    let chain_note = if m.audit_chain_broken { "  AUDIT_CHAIN_BROKEN" } else { "" };

    out.push_str(&format!(
        "deskhand top  uptime {uptime_s}s  sessions {}{taint_note}{chain_note}\n",
        m.active_sessions
    ));
    out.push_str(&format!("{:<19} {:<24} {}\n", "METRIC", "VALUE", "DETAIL"));
    out.push_str(&format!(
        "{:<19} {:<24} action_ms={} unverified={} verify_fail={}\n",
        "actions/min",
        format!("{actions_per_min:.1} (total {})", m.actions),
        m.action_ms,
        m.unverified_actions,
        m.verify_failures
    ));
    out.push_str(&format!(
        "{:<19} {:<24} outcome={}\n",
        "last action", last_act, last_out
    ));
    out.push_str(&format!(
        "{:<19} {:<24} late={} restored={} restore_fail={}\n",
        "focus steals",
        m.focus_steals,
        m.late_focus_steals,
        m.focus_restored,
        m.focus_restore_failures
    ));
    out.push_str(&format!(
        "{:<19} {:<24} actions={} read_bytes={} steals={}\n",
        "budget use",
        format!("rate_limited={}", m.rate_limited),
        m.actions,
        m.read_bytes,
        m.focus_steals
    ));
    out.push_str(&format!(
        "{:<19} {:<24} misses={} hit_rate={}\n",
        "cache hits", m.window_cache_hits, m.window_cache_misses, hit_pct
    ));
    out.push_str(&format!(
        "{:<19} {:<24} unlocked_reads={} reads={}\n",
        "hung-app refusals", m.hung_app_refusals, m.unlocked_reads, m.reads
    ));
    // F5: the longest any code path held the hub lock (a platform call back under the lock shows here as seconds)
    let (worst_path, worst_us) = m.hub_lock.iter().max_by_key(|(_, h)| h.max_us).map_or(("-", 0), |(p, h)| (p.as_str(), h.max_us));
    out.push_str(&format!(
        "{:<19} {:<24} on={} holds={}\n",
        "hub lock longest", format!("{:.1} ms", worst_us as f64 / 1000.0), worst_path, m.hub_lock.values().map(|h| h.holds).sum::<u64>()
    ));
    out.push_str(&format!(
        "{:<19} {:<24} approvals={}/{}/{} (req/ok/refused)\n",
        "guards & blocks",
        format!(
            "policy={} risky={} taint={}",
            m.policy_blocks, m.risky_blocks, m.taint_refusals
        ),
        m.approvals_requested,
        m.approvals_approved,
        m.approval_refusals
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn non_tty_frame_contains_all_fields_and_zero_control_codes() {
        let m = Metrics {
            active_sessions: 2,
            uptime_ms: 30_000,
            actions: 15,
            action_ms: 210,
            last_action: Some("click".into()),
            last_outcome: Some("ok".into()),
            focus_steals: 1,
            late_focus_steals: 1,
            rate_limited: 3,
            read_bytes: 4096,
            window_cache_hits: 9,
            window_cache_misses: 1,
            hung_app_refusals: 4,
            ..Metrics::default()
        };
        let mut tracker = TopTracker::new();
        let t0 = Instant::now();
        let rate1 = tracker.update(t0, &m);
        assert!((rate1 - 30.0).abs() < 0.01, "15 actions in 30s = 30/min, got {rate1}");

        let mut m = m;
        let mut slow = deskhand_core::LockHold::default();
        slow.record(Duration::from_micros(2_500));
        let mut quick = deskhand_core::LockHold::default();
        quick.record(Duration::from_micros(40));
        quick.record(Duration::from_micros(60));
        m.hub_lock.insert("act.record".into(), slow);
        m.hub_lock.insert("tree.decide".into(), quick);
        let frame = render_frame(&m, rate1, false, true);
        assert!(!frame.contains('\x1b'), "non-TTY must emit no ANSI escapes: {frame:?}");
        for expected in [
            "sessions 2",
            "actions/min",
            "30.0 (total 15)",
            "last action",
            "click",
            "outcome=ok",
            "focus steals",
            "budget use",
            "rate_limited=3",
            "cache hits",
            "90.0%",
            "hung-app refusals",
            "4",
            "hub lock longest",
            "2.5 ms",
            "on=act.record",
            "holds=3",
        ] {
            assert!(frame.contains(expected), "missing {expected:?} in:\n{frame}");
        }

        // Next sample 2s later with 4 more actions -> 120.0 actions/min.
        let mut m2 = m;
        m2.actions += 4;
        let rate2 = tracker.update(t0 + Duration::from_secs(2), &m2);
        assert!((rate2 - 120.0).abs() < 0.01, "got {rate2}");

        // TTY with clear_screen=true prefixes clear+home, TTY with clear_screen=false (--once) does not.
        assert!(render_frame(&m2, rate2, true, true).starts_with("\x1b[2J\x1b[H"));
        assert!(!render_frame(&m2, rate2, true, false).contains('\x1b'));
    }
}
