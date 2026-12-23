//! Opt-in OpenTelemetry OTLP/HTTP JSON metrics exporter (R7.8).
//!
//! Exports only aggregate counters, gauges, and per-action latency histograms with
//! app-agnostic labels (`deskhand.tool`, `deskhand.outcome`). Never exports app names,
//! element titles, typed text, secrets, clipboard contents, or file paths.
use deskhand_core::{Hub, Metrics, Platform, TelemetrySnapshot, LATENCY_BOUNDS_MS};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv6Addr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const DEFAULT_EXPORT_INTERVAL: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(2);

/// Validated OTLP/HTTP endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtelEndpoint {
    pub url: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub loopback: bool,
}

impl OtelEndpoint {
    /// Parse and validate an OTLP/HTTP endpoint URL.
    ///
    /// Refuses non-`http://` schemes, embedded credentials, control characters, and
    /// non-loopback `http://` hosts unless `insecure_remote` is true.
    pub fn parse(raw: &str, insecure_remote: bool) -> Result<Self, String> {
        if raw.is_empty() || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("OTEL endpoint must be a non-empty URL with no spaces or control characters".into());
        }
        let lower_prefix = raw.get(..8).map(str::to_ascii_lowercase).unwrap_or_default();
        if lower_prefix == "https://" {
            return Err("https:// OTLP endpoints are not supported (this build bundles no TLS stack); run a local OpenTelemetry Collector on http://127.0.0.1:4318 and forward over TLS from there".into());
        }
        let rest = if raw.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://")) {
            &raw[7..]
        } else {
            return Err(format!("OTEL endpoint {raw:?} must start with http://"));
        };
        if rest.contains('#') || rest.contains('\\') {
            return Err(format!("OTEL endpoint {raw:?} contains disallowed characters"));
        }
        let (authority, raw_path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        if authority.is_empty() || authority.contains('@') || authority.contains('?') {
            return Err(format!("OTEL endpoint {raw:?} has an invalid authority (credentials and queries in authority are refused)"));
        }
        let (host, port) = parse_authority(authority)?;
        let loopback = is_loopback_host(&host);
        if !loopback && !insecure_remote {
            return Err(format!(
                "refusing non-loopback http:// OTLP endpoint {host:?}: pass --otel-insecure-remote to allow plaintext export off-host"
            ));
        }
        let path = if raw_path.is_empty() || raw_path == "/" {
            "/v1/metrics".to_string()
        } else {
            raw_path.to_string()
        };
        let url = format!("http://{}{}", format_host_port(&host, port), path);
        Ok(Self {
            url,
            host,
            port,
            path,
            loopback,
        })
    }

    pub fn connect_addr(&self) -> String {
        format_host_port(&self.host, self.port)
    }

    pub fn host_header(&self) -> String {
        format_host_port(&self.host, self.port)
    }
}

fn format_host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn parse_authority(auth: &str) -> Result<(String, u16), String> {
    if let Some(after_open) = auth.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            return Err(format!("unclosed IPv6 bracket in {auth:?}"));
        };
        let ip_str = &after_open[..close];
        ip_str
            .parse::<Ipv6Addr>()
            .map_err(|_| format!("invalid IPv6 address {ip_str:?}"))?;
        let tail = &after_open[close + 1..];
        let port = if tail.is_empty() {
            80
        } else if let Some(p) = tail.strip_prefix(':') {
            parse_port(p)?
        } else {
            return Err(format!("invalid authority {auth:?}"));
        };
        return Ok((ip_str.to_string(), port));
    }
    match auth.split_once(':') {
        Some((h, p)) => {
            if h.is_empty() || p.contains(':') {
                return Err(format!("invalid host:port {auth:?} (wrap IPv6 addresses in [])"));
            }
            Ok((h.to_string(), parse_port(p)?))
        }
        None => Ok((auth.to_string(), 80)),
    }
}

fn parse_port(p: &str) -> Result<u16, String> {
    let port: u16 = p.parse().map_err(|_| format!("invalid port {p:?}"))?;
    if port == 0 {
        return Err("port must be between 1 and 65535".into());
    }
    Ok(port)
}

fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.is_loopback(),
        Ok(IpAddr::V6(v6)) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        Err(_) => false,
    }
}

/// Resolve OTLP endpoint from `--otel-endpoint` flag or environment variables.
/// Precedence: `--otel-endpoint` > `DESKHAND_OTEL_ENDPOINT` > `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` > `OTEL_EXPORTER_OTLP_ENDPOINT`.
pub fn resolve_endpoint(flag: Option<&str>) -> Option<String> {
    if let Some(v) = flag {
        return Some(v.to_string());
    }
    for var in [
        "DESKHAND_OTEL_ENDPOINT",
        "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
        "OTEL_EXPORTER_OTLP_ENDPOINT",
    ] {
        if let Ok(val) = std::env::var(var) {
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

fn sum_metric(name: &str, unit: &str, value: u64, start_ns: &str, time_ns: &str) -> Value {
    json!({
        "name": name,
        "unit": unit,
        "sum": {
            "aggregationTemporality": 2,
            "isMonotonic": true,
            "dataPoints": [
                {
                    "startTimeUnixNano": start_ns,
                    "timeUnixNano": time_ns,
                    "asInt": value.to_string()
                }
            ]
        }
    })
}

fn gauge_metric(name: &str, unit: &str, value: u64, time_ns: &str) -> Value {
    json!({
        "name": name,
        "unit": unit,
        "gauge": {
            "dataPoints": [
                {
                    "timeUnixNano": time_ns,
                    "asInt": value.to_string()
                }
            ]
        }
    })
}

fn counter_entries(m: &Metrics) -> [(&'static str, &'static str, u64); 54] {
    [
        ("deskhand.reads", "1", m.reads),
        ("deskhand.read.bytes", "By", m.read_bytes),
        ("deskhand.read.duration_ms", "ms", m.read_ms),
        ("deskhand.actions", "1", m.actions),
        ("deskhand.action.duration_ms", "ms", m.action_ms),
        ("deskhand.actions.unverified", "1", m.unverified_actions),
        ("deskhand.actions.verify_failures", "1", m.verify_failures),
        ("deskhand.focus.steals", "1", m.focus_steals),
        ("deskhand.focus.late_steals", "1", m.late_focus_steals),
        ("deskhand.focus.restored", "1", m.focus_restored),
        ("deskhand.focus.restore_failures", "1", m.focus_restore_failures),
        ("deskhand.policy.blocks", "1", m.policy_blocks),
        ("deskhand.audit.failures", "1", m.audit_failures),
        ("deskhand.heal.heals", "1", m.heals),
        ("deskhand.heal.refusals", "1", m.heal_refusals),
        ("deskhand.heal.reads", "1", m.heal_reads),
        ("deskhand.pixel.fallbacks", "1", m.pixel_fallbacks),
        ("deskhand.pixel.reads", "1", m.pixel_reads),
        ("deskhand.dialog.scoped", "1", m.dialog_scoped),
        ("deskhand.clipboard.reads", "1", m.clipboard_reads),
        ("deskhand.clipboard.writes", "1", m.clipboard_writes),
        ("deskhand.screenshots", "1", m.screenshots),
        ("deskhand.user.stops", "1", m.user_stops),
        ("deskhand.user.stopped_refusals", "1", m.stopped_refusals),
        ("deskhand.user.resumes", "1", m.resumes),
        ("deskhand.risky.blocks", "1", m.risky_blocks),
        ("deskhand.risky.reads", "1", m.risky_reads),
        ("deskhand.budget.rate_limited", "1", m.rate_limited),
        ("deskhand.taint.reads", "1", m.taint_reads),
        ("deskhand.taint.sessions", "1", m.taint_sessions),
        ("deskhand.taint.refusals", "1", m.taint_refusals),
        ("deskhand.taint.warnings", "1", m.taint_warnings),
        ("deskhand.shadow.would_block", "1", m.shadow_would_block),
        ("deskhand.shadow.risky", "1", m.shadow_risky),
        ("deskhand.shadow.taint", "1", m.shadow_taint),
        ("deskhand.shadow.taint_risky", "1", m.shadow_taint_risky),
        ("deskhand.shadow.allow", "1", m.shadow_allow),
        ("deskhand.shadow.deny", "1", m.shadow_deny),
        ("deskhand.shadow.reads", "1", m.shadow_reads),
        ("deskhand.approvals.requested", "1", m.approvals_requested),
        ("deskhand.approvals.approved", "1", m.approvals_approved),
        ("deskhand.approvals.denied", "1", m.approvals_denied),
        ("deskhand.approvals.expired", "1", m.approvals_expired),
        ("deskhand.approvals.used", "1", m.approvals_used),
        ("deskhand.approvals.refusals", "1", m.approval_refusals),
        ("deskhand.cache.window_hits", "1", m.window_cache_hits),
        ("deskhand.cache.window_misses", "1", m.window_cache_misses),
        ("deskhand.reads.unlocked", "1", m.unlocked_reads),
        ("deskhand.actions.unlocked", "1", m.unlocked_actions),
        ("deskhand.actions.lane_waits", "1", m.lane_waits),
        ("deskhand.actions.front_lane_waits", "1", m.front_lane_waits),
        ("deskhand.decide_reads.unlocked", "1", m.unlocked_decide_reads),
        ("deskhand.capabilities.unlocked", "1", m.unlocked_capabilities),
        ("deskhand.hung_app.refusals", "1", m.hung_app_refusals),
    ]
}

/// Build an OTLP/HTTP JSON `ExportMetricsServiceRequest` payload from `snapshot`.
///
/// Follows OTLP Protobuf JSON mapping rules:
/// - `aggregationTemporality`: `2` (integer for `AGGREGATION_TEMPORALITY_CUMULATIVE`)
/// - 64-bit integer values (`startTimeUnixNano`, `timeUnixNano`, `asInt`, `count`, `bucketCounts[*]`) serialized as strings
/// - `bucketCounts.len() == explicitBounds.len() + 1`
pub fn build_otlp_payload(snapshot: &TelemetrySnapshot) -> Value {
    let start_ns = snapshot.start_unix_nano.to_string();
    let time_ns = snapshot.time_unix_nano.to_string();
    let mut metrics: Vec<Value> = counter_entries(&snapshot.metrics)
        .into_iter()
        .map(|(name, unit, val)| sum_metric(name, unit, val, &start_ns, &time_ns))
        .collect();

    metrics.push(gauge_metric(
        "deskhand.sessions.active",
        "1",
        snapshot.metrics.active_sessions,
        &time_ns,
    ));
    metrics.push(gauge_metric(
        "deskhand.audit.chain_broken",
        "1",
        u64::from(snapshot.metrics.audit_chain_broken),
        &time_ns,
    ));

    let hist_points: Vec<Value> = snapshot
        .latencies
        .iter()
        .map(|s| {
            let bucket_counts: Vec<String> = s
                .histogram
                .bucket_counts
                .iter()
                .map(u64::to_string)
                .collect();
            let min = if s.histogram.min_ms.is_finite() {
                s.histogram.min_ms
            } else {
                0.0
            };
            json!({
                "attributes": [
                    { "key": "deskhand.tool", "value": { "stringValue": s.tool } },
                    { "key": "deskhand.outcome", "value": { "stringValue": s.outcome } }
                ],
                "startTimeUnixNano": start_ns,
                "timeUnixNano": time_ns,
                "count": s.histogram.count.to_string(),
                "sum": s.histogram.sum_ms,
                "min": min,
                "max": s.histogram.max_ms,
                "explicitBounds": LATENCY_BOUNDS_MS,
                "bucketCounts": bucket_counts
            })
        })
        .collect();

    metrics.push(json!({
        "name": "deskhand.action.latency",
        "unit": "ms",
        "histogram": {
            "aggregationTemporality": 2,
            "dataPoints": hist_points
        }
    }));

    // F5: how long each code path held the hub lock (`metrics.hub_lock`); the attribute is a path name, never an app or a session
    let hold_points: Vec<Value> = snapshot
        .metrics
        .hub_lock
        .iter()
        .map(|(path, h)| {
            json!({
                "attributes": [ { "key": "deskhand.lock_path", "value": { "stringValue": path } } ],
                "startTimeUnixNano": start_ns,
                "timeUnixNano": time_ns,
                "count": h.holds.to_string(),
                "sum": h.total_us as f64 / 1000.0,
                "max": h.max_us as f64 / 1000.0,
                "explicitBounds": deskhand_core::HOLD_BOUNDS_US.iter().map(|us| *us as f64 / 1000.0).collect::<Vec<f64>>(),
                "bucketCounts": h.buckets.iter().map(u64::to_string).collect::<Vec<String>>()
            })
        })
        .collect();
    if !hold_points.is_empty() {
        metrics.push(json!({
            "name": "deskhand.hub_lock.hold",
            "unit": "ms",
            "histogram": { "aggregationTemporality": 2, "dataPoints": hold_points }
        }));
    }

    json!({
        "resourceMetrics": [
            {
                "resource": {
                    "attributes": [
                        { "key": "service.name", "value": { "stringValue": "deskhand" } },
                        { "key": "service.version", "value": { "stringValue": env!("CARGO_PKG_VERSION") } }
                    ]
                },
                "scopeMetrics": [
                    {
                        "scope": {
                            "name": "deskhand.observability",
                            "version": env!("CARGO_PKG_VERSION")
                        },
                        "metrics": metrics
                    }
                ]
            }
        ]
    })
}

/// Send one OTLP/HTTP JSON request over TCP (`http://`). Returns the HTTP status code on 2xx.
pub fn send_otlp_http(endpoint: &OtelEndpoint, payload: &Value) -> Result<u16, String> {
    let body = serde_json::to_vec(payload).map_err(|e| format!("serialize OTLP JSON: {e}"))?;
    let addrs: Vec<_> = endpoint
        .connect_addr()
        .to_socket_addrs()
        .map_err(|e| format!("resolve {}: {e}", endpoint.connect_addr()))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("no addresses resolved for {}", endpoint.connect_addr()));
    }
    let mut last_err = None;
    let mut stream = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, HTTP_TIMEOUT) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }
    let mut stream = match stream {
        Some(s) => s,
        None => {
            return Err(format!(
                "connect {}: {}",
                endpoint.connect_addr(),
                last_err.map_or_else(|| "unknown error".into(), |e| e.to_string())
            ));
        }
    };
    let _ = stream.set_read_timeout(Some(HTTP_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HTTP_TIMEOUT));

    let header = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        endpoint.path,
        endpoint.host_header(),
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|()| stream.write_all(&body))
        .and_then(|()| stream.flush())
        .map_err(|e| format!("write to {}: {e}", endpoint.url))?;

    let mut resp = [0u8; 512];
    let n = stream
        .read(&mut resp)
        .map_err(|e| format!("read response from {}: {e}", endpoint.url))?;
    let head = String::from_utf8_lossy(&resp[..n]);
    let status_line = head.lines().next().unwrap_or("");
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("invalid HTTP status from {}: {status_line:?}", endpoint.url))?;
    if (200..300).contains(&code) {
        Ok(code)
    } else {
        Err(format!("OTLP endpoint {} returned HTTP {code}", endpoint.url))
    }
}

/// Spawn the background exporter thread. Takes the hub lock only long enough to copy the
/// telemetry snapshot, then releases it before performing network I/O.
pub fn spawn_exporter<P: Platform + Send + 'static>(
    hub: Arc<Mutex<Hub<P>>>,
    endpoint: OtelEndpoint,
    interval: Duration,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut last_warn: Option<Instant> = None;
        while !stop.load(Ordering::Relaxed) {
            let started = Instant::now();
            while started.elapsed() < interval {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let snap = {
                let mut h = hub.lock().unwrap_or_else(|p| p.into_inner());
                h.telemetry_snapshot()
            };
            let payload = build_otlp_payload(&snap);
            if let Err(e) = send_otlp_http(&endpoint, &payload) {
                if last_warn.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
                    let _ = writeln!(std::io::stderr(), "otel exporter warning: {e}");
                    last_warn = Some(Instant::now());
                }
            } else {
                last_warn = None;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskhand_core::{Action, Capability, ElementId, Engine, FakePlatform, ManualClock, MemoryLog, Policy};
    use std::io::BufRead;
    use std::net::TcpListener;

    #[test]
    fn the_hub_lock_holds_are_one_histogram_point_per_path_and_left_out_when_there_are_none() {
        let snapshot = |m: Metrics| deskhand_core::TelemetrySnapshot { start_unix_nano: 1, time_unix_nano: 2, metrics: m, latencies: vec![] };
        let find = |v: &Value| -> Option<Value> {
            v["resourceMetrics"][0]["scopeMetrics"][0]["metrics"].as_array().unwrap().iter().find(|m| m["name"] == "deskhand.hub_lock.hold").cloned()
        };
        assert!(find(&build_otlp_payload(&snapshot(Metrics::default()))).is_none(), "no holds yet: no histogram");
        let mut m = Metrics::default();
        let (mut a, mut b) = (deskhand_core::LockHold::default(), deskhand_core::LockHold::default());
        a.record(std::time::Duration::from_micros(500));
        a.record(std::time::Duration::from_millis(3));
        b.record(std::time::Duration::from_secs(20));
        m.hub_lock.insert("act.decide".into(), a);
        m.hub_lock.insert("tree.whole".into(), b);
        let h = find(&build_otlp_payload(&snapshot(m))).expect("the histogram");
        assert_eq!((h["unit"].as_str(), h["histogram"]["aggregationTemporality"].as_u64()), (Some("ms"), Some(2)));
        let points = h["histogram"]["dataPoints"].as_array().unwrap();
        assert_eq!(points.len(), 2);
        for p in points {
            let attrs = p["attributes"].as_array().unwrap();
            assert_eq!(attrs.len(), 1, "only the path: {p}");
            assert_eq!(attrs[0]["key"], "deskhand.lock_path");
            let bounds = p["explicitBounds"].as_array().unwrap();
            let buckets: Vec<u64> = p["bucketCounts"].as_array().unwrap().iter().map(|b| b.as_str().unwrap().parse().unwrap()).collect();
            assert_eq!(buckets.len(), bounds.len() + 1);
            assert_eq!(buckets.iter().sum::<u64>().to_string(), p["count"].as_str().unwrap());
            assert_eq!(bounds[0].as_f64(), Some(1.0), "in ms");
        }
        let decide = points.iter().find(|p| p["attributes"][0]["value"]["stringValue"] == "act.decide").unwrap();
        assert_eq!((decide["count"].as_str(), decide["max"].as_f64(), decide["sum"].as_f64()), (Some("2"), Some(3.0), Some(3.5)));
        let whole = points.iter().find(|p| p["attributes"][0]["value"]["stringValue"] == "tree.whole").unwrap();
        assert_eq!(whole["bucketCounts"].as_array().unwrap().last().unwrap(), "1", "above 10 s: the last bucket");
    }

    #[test]
    fn endpoint_validation_refuses_non_loopback_http_without_flag() {
        // Loopback http:// is accepted by default.
        for ok in [
            "http://127.0.0.1:4318",
            "http://127.0.0.1:4318/v1/metrics",
            "http://localhost:4318",
            "http://[::1]:4318/v1/metrics",
            "http://127.0.0.2:4318",
        ] {
            let ep = OtelEndpoint::parse(ok, false).expect(ok);
            assert!(ep.loopback, "{ok}");
        }
        // Default path normalization appends /v1/metrics when omitted.
        assert_eq!(OtelEndpoint::parse("http://127.0.0.1:4318", false).unwrap().path, "/v1/metrics");
        assert_eq!(OtelEndpoint::parse("http://127.0.0.1:4318/", false).unwrap().path, "/v1/metrics");
        assert_eq!(OtelEndpoint::parse("http://127.0.0.1:4318/custom", false).unwrap().path, "/custom");

        // Non-loopback http:// is refused unless insecure_remote is true.
        for remote in [
            "http://192.168.1.50:4318/v1/metrics",
            "http://10.0.0.1:4318",
            "http://collector.internal:4318",
            "http://0.0.0.0:4318",
            "http://[2001:db8::1]:4318",
        ] {
            let err = OtelEndpoint::parse(remote, false).unwrap_err();
            assert!(err.contains("--otel-insecure-remote"), "{remote}: {err}");
            let ep = OtelEndpoint::parse(remote, true).expect(remote);
            assert!(!ep.loopback, "{remote}");
        }

        // Credentials, https://, bad schemes, spaces are refused.
        assert!(OtelEndpoint::parse("http://user:pass@127.0.0.1:4318", false).is_err());
        assert!(OtelEndpoint::parse("https://collector.example.com:4318", false).is_err());
        assert!(OtelEndpoint::parse("ftp://127.0.0.1:4318", false).is_err());
        assert!(OtelEndpoint::parse("http://127.0.0.1:4318/a b", false).is_err());
        assert!(OtelEndpoint::parse("", false).is_err());
    }

    #[test]
    fn local_tcp_listener_receives_exact_otlp_json_shape_and_never_leaks_secrets() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut req_line = String::new();
            reader.read_line(&mut req_line).unwrap();
            let mut content_len = 0usize;
            let mut headers = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                headers.push(line);
            }
            let mut body = vec![0u8; content_len];
            std::io::Read::read_exact(&mut reader, &mut body).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
            tx.send((req_line, headers, body)).unwrap();
        });

        let secret_typed = "SECRET_TYPED_PASSWORD_DO_NOT_EXPORT_98765";
        let secret_app = "SecretBankingApp";
        let secret_clip = "CLIPBOARD_SECRET_XYZ_555";
        let secret_path = "/Users/someone/private/vault.txt";

        let plat = FakePlatform::new(secret_app);
        let engine = Engine::new(plat, Policy::deny(vec![]))
            .with_clipboard(deskhand_core::ClipboardMode::ReadWrite);
        let mut hub = Hub::new(engine, Box::new(ManualClock::new(10_000)), Box::new(MemoryLog::new()));
        let sid = hub.open_session("agent-session", Policy::deny(vec![])).unwrap();
        hub.lease(&sid, secret_app, None).unwrap();
        hub.act(&sid, secret_app, &Action::AppendText(ElementId("0.1".into()), secret_typed.into())).unwrap();
        hub.act(&sid, secret_app, &Action::TypeText(secret_typed.into())).unwrap();
        hub.act(&sid, secret_app, &Action::Click(ElementId("99.99".into()))).unwrap_err();
        hub.capability(&sid, &Capability::ClipboardWrite { text: secret_clip.into() }).unwrap();
        let _ = hub.capability(&sid, &Capability::OpenResource { resource: secret_path.into(), app: None, activate: false });

        let snap = hub.telemetry_snapshot();
        let payload = build_otlp_payload(&snap);
        let ep = OtelEndpoint::parse(&format!("http://{addr}"), false).unwrap();
        let status = send_otlp_http(&ep, &payload).unwrap();
        assert_eq!(status, 200);
        server.join().unwrap();

        let (req_line, headers, body_bytes) = rx.recv().unwrap();
        assert_eq!(req_line.trim(), "POST /v1/metrics HTTP/1.1");
        assert!(headers.iter().any(|h| h.to_ascii_lowercase().starts_with("content-type: application/json")));

        let body_text = String::from_utf8(body_bytes).unwrap();
        // Privacy rule: none of the sensitive values, app names, or paths appear anywhere in the OTLP body.
        for forbidden in [secret_typed, secret_app, secret_clip, secret_path, "/Users/", "vault.txt", "agent-session"] {
            assert!(!body_text.contains(forbidden), "forbidden string {forbidden:?} leaked in OTLP body: {body_text}");
        }

        // Exact OTLP/HTTP JSON schema assertions.
        let v: Value = serde_json::from_str(&body_text).unwrap();
        let rm = v["resourceMetrics"].as_array().unwrap();
        assert_eq!(rm.len(), 1);
        assert_eq!(rm[0]["resource"]["attributes"][0]["key"], "service.name");
        assert_eq!(rm[0]["resource"]["attributes"][0]["value"]["stringValue"], "deskhand");

        let sm = rm[0]["scopeMetrics"].as_array().unwrap();
        assert_eq!(sm.len(), 1);
        assert_eq!(sm[0]["scope"]["name"], "deskhand.observability");

        let metrics = sm[0]["metrics"].as_array().unwrap();
        let find_metric = |name: &str| metrics.iter().find(|m| m["name"] == name).unwrap_or_else(|| panic!("missing {name}"));

        // Counter sum assertion (OTLP JSON enum int 2 = CUMULATIVE, 64-bit ints as strings).
        let actions_m = find_metric("deskhand.actions");
        assert_eq!(actions_m["sum"]["aggregationTemporality"], 2);
        assert_eq!(actions_m["sum"]["isMonotonic"], true);
        let dp = &actions_m["sum"]["dataPoints"][0];
        assert!(dp["startTimeUnixNano"].is_string());
        assert!(dp["timeUnixNano"].is_string());
        assert_eq!(dp["asInt"].as_str(), Some("3"));

        // Gauge assertion.
        let sessions_m = find_metric("deskhand.sessions.active");
        assert_eq!(sessions_m["gauge"]["dataPoints"][0]["asInt"].as_str(), Some("1"));

        // Per-action latency histogram assertion.
        let hist_m = find_metric("deskhand.action.latency");
        assert_eq!(hist_m["unit"], "ms");
        assert_eq!(hist_m["histogram"]["aggregationTemporality"], 2);
        let h_pts = hist_m["histogram"]["dataPoints"].as_array().unwrap();
        assert!(h_pts.len() >= 3, "expected append_text, type_text, clipboard_write series: {h_pts:?}");
        for pt in h_pts {
            let attrs = pt["attributes"].as_array().unwrap();
            assert_eq!(attrs.len(), 2);
            assert_eq!(attrs[0]["key"], "deskhand.tool");
            assert_eq!(attrs[1]["key"], "deskhand.outcome");
            assert!(pt["startTimeUnixNano"].is_string());
            assert!(pt["timeUnixNano"].is_string());
            let count: u64 = pt["count"].as_str().unwrap().parse().unwrap();
            assert!(pt["sum"].is_f64());
            let bounds = pt["explicitBounds"].as_array().unwrap();
            let buckets = pt["bucketCounts"].as_array().unwrap();
            assert_eq!(buckets.len(), bounds.len() + 1);
            let bucket_sum: u64 = buckets.iter().map(|b| b.as_str().unwrap().parse::<u64>().unwrap()).sum();
            assert_eq!(bucket_sum, count);
        }
    }
}
