//! Privacy-safe observability primitives for the daemon (R7.8).
//!
//! Records only aggregate counters, per-action latency histograms, and app-agnostic
//! labels (`tool`, `outcome`). Never stores app names, element titles, typed text,
//! secrets, clipboard contents, or file paths.
use crate::{Action, BrowserOp, Capability, ErrorCode, Metrics, Pointer};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

/// Explicit histogram bucket upper bounds in milliseconds (14 buckets total).
pub const LATENCY_BOUNDS_MS: &[f64] = &[
    1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0,
];

/// Map an `Action` to its app-agnostic static tool name.
pub fn action_tool_name(action: &Action) -> &'static str {
    match action {
        Action::Click(_) => "click",
        Action::AppendText(..) => "append_text",
        Action::SetValue(..) => "set_value",
        Action::Perform(..) => "perform",
        Action::TypeText(_) => "type_text",
        Action::TypeSecret { .. } => "type_secret",
        Action::Key(_) => "press_key",
        Action::Launch { .. } => "launch_app",
        Action::Activate => "activate_app",
        Action::Quit => "quit_app",
        Action::Menu { .. } => "menu_action",
        Action::Undo => "undo",
        Action::Pointer(p) => match p {
            Pointer::Click { .. } => "click_at",
            Pointer::Hover { .. } => "hover",
            Pointer::Drag { .. } => "drag",
            Pointer::Scroll { .. } => "scroll",
        },
        Action::Window { .. } => "manage_window",
    }
}

/// Map a `Capability` to its app-agnostic static tool name.
pub fn capability_tool_name(cap: &Capability) -> &'static str {
    match cap {
        Capability::ClipboardRead => "clipboard_read",
        Capability::ListDisplays => "list_displays",
        Capability::ClipboardWrite { .. } => "clipboard_write",
        Capability::Screenshot { .. } => "screenshot",
        Capability::Zoom { .. } => "zoom",
        Capability::Ocr { .. } => "ocr",
        Capability::MenuList { .. } => "menu_list",
        Capability::Windows { .. } => "list_windows",
        Capability::OpenResource { .. } => "open_resource",
        Capability::FilePickerState { .. } => "file_picker_state",
        Capability::FilePickerChoose { .. } => "file_picker_choose",
        Capability::Browser { op, .. } => match op {
            BrowserOp::Tabs => "browser_list_tabs",
            BrowserOp::OpenTab { .. } => "browser_open_tab",
            BrowserOp::SelectTab { .. } => "browser_select_tab",
            BrowserOp::CloseTab { .. } => "browser_close_tab",
            BrowserOp::ReleaseTab { .. } => "browser_release_tab",
            BrowserOp::HandBack { .. } => "browser_hand_back",
            BrowserOp::Navigate { .. } => "browser_navigate",
            BrowserOp::Screenshot { .. } => "browser_screenshot",
            BrowserOp::ReadText { .. } => "browser_read_text",
            BrowserOp::FormSnapshot => "browser_form_snapshot",
            BrowserOp::Frames => "browser_frames",
            BrowserOp::ElementAt { .. } => "browser_element_at",
            BrowserOp::PageState => "browser_page_state",
            BrowserOp::HandleDialog { .. } => "browser_handle_dialog",
            BrowserOp::PageErrors => "browser_page_errors",
            BrowserOp::UploadFile { .. } => "browser_upload_file",
            BrowserOp::RequestCredentials { .. } => "browser_request_credentials",
            BrowserOp::CredentialsStatus { .. } => "browser_credentials_status",
            BrowserOp::CredentialsCancel { .. } => "browser_credentials_cancel",
            BrowserOp::Dropdown { .. } => "browser_dropdown",
            BrowserOp::WaitSelector { .. } => "browser_wait_selector",
        },
    }
}

/// Map a result to a static outcome kind string (`"ok"` or `ErrorCode::as_str()`).
pub fn outcome_kind<T>(r: &Result<T, ErrorCode>) -> &'static str {
    match r {
        Ok(_) => "ok",
        Err(e) => e.as_str(),
    }
}

/// Cumulative explicit-bucket latency histogram (milliseconds).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LatencyHistogram {
    pub count: u64,
    pub sum_ms: f64,
    pub min_ms: f64,
    pub max_ms: f64,
    pub bucket_counts: Vec<u64>,
}

impl Default for LatencyHistogram {
    fn default() -> Self {
        Self {
            count: 0,
            sum_ms: 0.0,
            min_ms: f64::INFINITY,
            max_ms: 0.0,
            bucket_counts: vec![0; LATENCY_BOUNDS_MS.len() + 1],
        }
    }
}

impl LatencyHistogram {
    /// Record one latency observation in milliseconds.
    pub fn record(&mut self, elapsed_ms: f64) {
        let ms = if elapsed_ms.is_finite() && elapsed_ms >= 0.0 { elapsed_ms } else { 0.0 };
        let idx = LATENCY_BOUNDS_MS.partition_point(|&bound| bound < ms);
        self.bucket_counts[idx] += 1;
        self.count += 1;
        self.sum_ms += ms;
        if ms < self.min_ms {
            self.min_ms = ms;
        }
        if ms > self.max_ms {
            self.max_ms = ms;
        }
    }
}

/// One `(tool, outcome)` latency series in a telemetry snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionLatencySeries {
    pub tool: String,
    pub outcome: String,
    pub histogram: LatencyHistogram,
}

/// Point-in-time snapshot of daemon counters and per-action latency histograms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub start_unix_nano: u128,
    pub time_unix_nano: u128,
    pub metrics: Metrics,
    pub latencies: Vec<ActionLatencySeries>,
}

fn unix_nano_now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Daemon telemetry state owned by `Hub`.
#[derive(Debug, Clone)]
pub struct Telemetry {
    start_unix_nano: u128,
    last_action: Option<&'static str>,
    last_outcome: Option<&'static str>,
    histograms: BTreeMap<(&'static str, &'static str), LatencyHistogram>,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl Telemetry {
    pub fn new() -> Self {
        Self {
            start_unix_nano: unix_nano_now(),
            last_action: None,
            last_outcome: None,
            histograms: BTreeMap::new(),
        }
    }

    /// Record one call's latency under `(tool, outcome)`. When `is_action` is true, also updates
    /// `last_action` and `last_outcome`.
    pub fn record(&mut self, tool: &'static str, outcome: &'static str, elapsed_ms: f64, is_action: bool) {
        if is_action {
            self.last_action = Some(tool);
            self.last_outcome = Some(outcome);
        }
        self.histograms
            .entry((tool, outcome))
            .or_default()
            .record(elapsed_ms);
    }

    pub fn last_action(&self) -> Option<&'static str> {
        self.last_action
    }

    pub fn last_outcome(&self) -> Option<&'static str> {
        self.last_outcome
    }

    pub fn snapshot(&self, metrics: Metrics) -> TelemetrySnapshot {
        let latencies = self
            .histograms
            .iter()
            .map(|(&(tool, outcome), hist)| ActionLatencySeries {
                tool: tool.to_string(),
                outcome: outcome.to_string(),
                histogram: hist.clone(),
            })
            .collect();
        TelemetrySnapshot {
            start_unix_nano: self.start_unix_nano,
            time_unix_nano: unix_nano_now(),
            metrics,
            latencies,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ElementId;

    #[test]
    fn histogram_buckets_satisfy_otlp_bounds_and_sum_invariant() {
        let mut h = LatencyHistogram::default();
        for ms in [0.2, 1.0, 1.5, 5.0, 250.0, 15_000.0] {
            h.record(ms);
        }
        assert_eq!(h.bucket_counts.len(), LATENCY_BOUNDS_MS.len() + 1);
        assert_eq!(h.count, 6);
        assert_eq!(h.bucket_counts.iter().sum::<u64>(), h.count);
        // 0.2 and 1.0 fall in bucket 0 (<= 1.0); 1.5 in bucket 1 (1.0..=2.0); 5.0 in bucket 2 (2.0..=5.0);
        // 250.0 in bucket 7 (100.0..=250.0); 15000.0 in last bucket (> 10000.0)
        assert_eq!(h.bucket_counts[0], 2);
        assert_eq!(h.bucket_counts[1], 1);
        assert_eq!(h.bucket_counts[2], 1);
        assert_eq!(h.bucket_counts[7], 1);
        assert_eq!(*h.bucket_counts.last().unwrap(), 1);
        assert_eq!(h.min_ms, 0.2);
        assert_eq!(h.max_ms, 15_000.0);
    }

    #[test]
    fn tool_names_never_leak_payloads_or_secret_names() {
        let secret = "SUPER_SECRET_TOKEN_XYZ";
        assert_eq!(action_tool_name(&Action::TypeText(secret.into())), "type_text");
        assert_eq!(action_tool_name(&Action::TypeSecret { name: secret.into() }), "type_secret");
        assert_eq!(action_tool_name(&Action::AppendText(ElementId("0.1".into()), secret.into())), "append_text");
        assert_eq!(capability_tool_name(&Capability::ClipboardWrite { text: secret.into() }), "clipboard_write");
        assert_eq!(
            capability_tool_name(&Capability::OpenResource {
                resource: format!("https://example.com/{secret}"),
                app: Some(secret.into()),
                activate: false,
            }),
            "open_resource"
        );
    }
}
