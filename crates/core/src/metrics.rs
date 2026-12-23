use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Counts accessibility / platform calls made during tree reads (R0.5). Backends with direct OS or
/// bus access increment this inside their read path and expose it via `Platform::platform_calls`.
#[derive(Debug, Default)]
pub struct CallCounter {
    calls: AtomicU64,
}

impl CallCounter {
    pub fn new() -> Arc<Self> { Arc::new(Self::default()) }
    pub fn inc(&self) { self.calls.fetch_add(1, Ordering::Relaxed); }
    pub fn add(&self, n: u64) { self.calls.fetch_add(n, Ordering::Relaxed); }
    pub fn count(&self) -> u64 { self.calls.load(Ordering::Relaxed) }
}

/// Counters the plan's benchmarks read from. Plain integers; the engine owns them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Metrics {
    pub reads: u64,
    pub read_bytes: u64,
    pub read_ms: u64,
    pub actions: u64,
    pub action_ms: u64,
    pub unverified_actions: u64,
    pub verify_failures: u64,
    pub focus_steals: u64,
    /// Of `focus_steals`, those noticed only after the action had returned (the app came forward later).
    pub late_focus_steals: u64,
    /// Times the previous app was brought back to the front after a steal.
    pub focus_restored: u64,
    /// Times bringing it back did not work.
    pub focus_restore_failures: u64,
    pub policy_blocks: u64,
    /// Audit entries that could not be written after the fact (the action had already run).
    pub audit_failures: u64,
    /// The audit log's hash chain was found broken when it was opened (see `doctor` for where).
    pub audit_chain_broken: bool,
    /// Actions redirected to a different element id by self-heal.
    pub heals: u64,
    /// Actions refused because the element could not be re-found unambiguously.
    pub heal_refusals: u64,
    /// Extra tree reads self-heal spent (the cost of the safety).
    pub heal_reads: u64,
    /// Trees served from a `PixelProvider` because the platform returned an empty one.
    pub pixel_fallbacks: u64,
    /// Times the OCR (pixel) provider ran: for an empty tree, for the `ocr` tool, or to find a text again before
    /// a pointer action aimed at it.
    pub pixel_reads: u64,
    /// Reads cut down to an open dialog or sheet.
    pub dialog_scoped: u64,
    /// Clipboard reads, clipboard writes and screenshots served.
    pub clipboard_reads: u64,
    pub clipboard_writes: u64,
    pub screenshots: u64,
    /// Times the person stopped the session (Escape twice), actions refused while stopped, and resumes.
    pub user_stops: u64,
    pub stopped_refusals: u64,
    pub resumes: u64,
    /// Presses refused by the risky-action gate, and the extra tree reads the gate spent.
    pub risky_blocks: u64,
    pub risky_reads: u64,
    /// Calls refused by a per-session budget.
    pub rate_limited: u64,
    // ---- taint guard and shadow policy (wave 2) ----
    /// Reads of an app (or the clipboard) the taint guard takes for untrusted content, and the sessions
    /// those reads first tainted.
    pub taint_reads: u64,
    pub taint_sessions: u64,
    /// Actions refused with `tainted`, and actions let through with a warning in `--taint-guard warn`.
    pub taint_refusals: u64,
    pub taint_warnings: u64,
    /// Calls a stricter shadow rule would have refused (and, per rule, which), and the extra reads the
    /// shadow risky rule spent. Nothing was refused for these.
    pub shadow_would_block: u64,
    pub shadow_risky: u64,
    pub shadow_taint: u64,
    pub shadow_taint_risky: u64,
    pub shadow_allow: u64,
    pub shadow_deny: u64,
    pub shadow_reads: u64,
    // ---- approvals (R4.2) ----
    /// Actions parked for a person's approval, requests they approved, requests they denied, requests that lapsed
    /// unanswered, approvals that were used to let an action through, and calls refused because an approval
    /// was missing, unknown, for another action or session, or already used (or nobody could be asked).
    pub approvals_requested: u64,
    pub approvals_approved: u64,
    pub approvals_denied: u64,
    pub approvals_expired: u64,
    pub approvals_used: u64,
    pub approval_refusals: u64,
    // ---- r5.5: event-id caches and reads without the hub lock ----
    /// Window and element lookups made to name the source of a change event: answered by the short-lived cache
    /// (`window_cache_hits`) or asked of the OS again (`window_cache_misses`). One enumeration per event was the old cost.
    pub window_cache_hits: u64,
    pub window_cache_misses: u64,
    /// Reads whose platform call was made without the hub lock, so a hung app could not hold it.
    pub unlocked_reads: u64,
    /// Actions refused because the app did not answer a quick probe, before the hub lock was taken (nothing was sent).
    pub hung_app_refusals: u64,
    // ---- F5: actions whose platform call is made without the hub lock ----
    /// Actions whose platform call was made without the hub lock, so a hung app could not hold it.
    pub unlocked_actions: u64,
    /// Actions that had to wait for an earlier action on the same app to end before they started (one app takes one action at a time).
    pub lane_waits: u64,
    /// Actions that had to wait for an earlier action that uses what every app shares (the front, the keyboard focus) to end, whichever app it was on.
    pub front_lane_waits: u64,
    /// Reads an action's decision (self-heal, the risky gate, anchors, an undo's check, a window list) took from a read made without the hub lock
    /// just before it, instead of reading while it held the lock.
    pub unlocked_decide_reads: u64,
    /// Requests for a screenshot, the clipboard, a window or menu list, a file panel or a tab operation whose platform call was made without the hub lock.
    pub unlocked_capabilities: u64,
    /// How long the hub lock was held, per code path that took it (`lockhold::path`): a platform call that finds its way back under the
    /// lock shows as long holds on the path it went into. Only path names; empty for an in-process engine (no hub).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub hub_lock: std::collections::BTreeMap<String, crate::LockHold>,
    // ---- r0.5: accessibility / platform call counters ----
    /// Accessibility / platform calls made during tree reads (AX on macOS, D-Bus / AT-SPI on Linux,
    /// UI Automation on Windows, or `Platform::tree` / `Platform::tree_view` boundary calls for backends
    /// without finer-grained counting).
    pub platform_calls: u64,
    // ---- r7.8 observability (additive on 0.12.0) ----
    /// Currently open sessions on the daemon (0 for an in-process engine).
    #[serde(default)]
    pub active_sessions: u64,
    /// Daemon uptime in milliseconds as reported by its clock.
    #[serde(default)]
    pub uptime_ms: u64,
    /// App-agnostic tool name of the last action/capability handled by the daemon (never text, paths, secrets, or app names).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_action: Option<String>,
    /// Outcome kind of `last_action` (`"ok"` or an `ErrorCode` string).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_outcome: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R5.5 added four counters. They are additive on the wire: a payload from before has none of them and still reads (as 0), and a
    /// payload from now has all of them, so a client that wants them can find them by these names.
    #[test]
    fn the_r5_5_counters_are_additive_and_named_as_documented() {
        let before: Metrics = serde_json::from_str(r#"{"reads":3,"approval_refusals":1}"#).unwrap();
        assert_eq!((before.reads, before.window_cache_hits, before.window_cache_misses, before.unlocked_reads, before.hung_app_refusals), (3, 0, 0, 0, 0));
        let now = serde_json::to_value(Metrics { window_cache_hits: 5, window_cache_misses: 2, unlocked_reads: 4, hung_app_refusals: 1, ..Metrics::default() }).unwrap();
        for (k, v) in [("window_cache_hits", 5), ("window_cache_misses", 2), ("unlocked_reads", 4), ("hung_app_refusals", 1)] {
            assert_eq!(now[k], v, "{k}");
        }
    }

    /// F5 added two more, the same way: a payload from before has neither (read as 0), and a payload from now names them as documented.
    #[test]
    fn the_f5_counters_are_additive_and_named_as_documented() {
        let before: Metrics = serde_json::from_str(r#"{"reads":3,"unlocked_reads":2}"#).unwrap();
        assert_eq!((before.unlocked_actions, before.lane_waits), (0, 0));
        let now = serde_json::to_value(Metrics { unlocked_actions: 7, lane_waits: 2, ..Metrics::default() }).unwrap();
        assert_eq!((now["unlocked_actions"].as_u64(), now["lane_waits"].as_u64()), (Some(7), Some(2)));
    }

    /// F5's last cuts add three more, the same way (a payload from before has none of them; one from now names them as documented).
    #[test]
    fn the_f5_front_prefetch_and_capability_counters_are_additive_and_named_as_documented() {
        let before: Metrics = serde_json::from_str(r#"{"reads":3,"unlocked_actions":2,"lane_waits":1}"#).unwrap();
        assert_eq!((before.front_lane_waits, before.unlocked_decide_reads, before.unlocked_capabilities), (0, 0, 0));
        let now = serde_json::to_value(Metrics { front_lane_waits: 3, unlocked_decide_reads: 5, unlocked_capabilities: 7, ..Metrics::default() }).unwrap();
        assert_eq!((now["front_lane_waits"].as_u64(), now["unlocked_decide_reads"].as_u64(), now["unlocked_capabilities"].as_u64()), (Some(3), Some(5), Some(7)));
    }

    /// R0.5 adds `platform_calls`: additive on the wire (absent payloads decode as 0, serialized payloads carry it).
    #[test]
    fn the_r0_5_platform_calls_counter_is_additive_and_named_as_documented() {
        let before: Metrics = serde_json::from_str(r#"{"reads":2}"#).unwrap();
        assert_eq!((before.reads, before.platform_calls), (2, 0));
        let now = serde_json::to_value(Metrics { platform_calls: 9, ..Metrics::default() }).unwrap();
        assert_eq!(now["platform_calls"], 9);
    }
}
