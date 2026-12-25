# Observability: `deskhand top` and OpenTelemetry OTLP export

`deskhand` collects aggregate counters and per-action latency histograms inside the daemon with **no telemetry exported by default**. Both `deskhand top` and the opt-in OTLP/HTTP JSON exporter expose operational state without ever exporting app names, element titles, typed text, secrets, clipboard contents, tree text, or file paths.

---

## Live view: `deskhand top`

Connects to a running daemon over its control socket and displays a refreshing summary table built from the daemon's `metrics` RPC response:

```sh
deskhand top
deskhand top --once
deskhand top --interval 2 --socket /tmp/deskhand.sock
deskhand top --once --json
```

### Options

| Flag | Meaning |
|---|---|
| `--once` | Print a single frame and exit (`0`). Never emits terminal control codes. |
| `--interval <seconds>` | Poll interval in seconds (default `1`). |
| `--daemon` / `--socket <path>` | Connect to the daemon at the default socket (`$DESKHAND_SOCKET`) or `<path>`. |
| `--json` | Emit each snapshot as one JSON line with `actions_per_minute` added. |

### Fields shown

- **sessions**: active open sessions on the daemon (plus `tainted=N` when any session is tainted, and `AUDIT_CHAIN_BROKEN` if the audit chain has a break).
- **actions/min**: live actions per minute computed from counter deltas between refreshes (or average over daemon uptime on `--once`), plus total `actions`, `action_ms`, `unverified`, and `verify_fail`.
- **last action**: app-agnostic tool name of the last action or capability handled by the daemon (for example `click`, `append_text`, `type_text`, `clipboard_write`) and its outcome kind (`ok` or error code such as `policy_blocked`).
- **focus steals**: `focus_steals`, `late_focus_steals`, `focus_restored`, and `focus_restore_failures`.
- **budget use**: `rate_limited` refusals alongside `actions`, `read_bytes`, and `focus_steals`.
- **cache hits**: `window_cache_hits`, `window_cache_misses`, and cache hit percentage.
- **hung-app refusals**: `hung_app_refusals`, `unlocked_reads`, and total `reads`.
- The other hub-lock counters (`unlocked_actions`, `lane_waits`, `front_lane_waits`, `unlocked_decide_reads`, `unlocked_capabilities`; see [hub-lock.md](hub-lock.md)) are in `metrics`, in `top --json`, and in the OpenTelemetry export as `deskhand.actions.unlocked`, `deskhand.actions.lane_waits`, `deskhand.actions.front_lane_waits`, `deskhand.decide_reads.unlocked` and `deskhand.capabilities.unlocked`.
- **hub lock longest**: the longest single hold of the hub lock since the daemon started, the path it was held on (`on=act.record`, `on=tree.decide`, ...) and the total number of holds. Every path's holds, total, longest and a histogram of hold times are in `metrics` as `hub_lock` (the MCP `metrics` tool leaves the histogram out); see [hub-lock.md](hub-lock.md#time-under-the-hub-lock).
- **guards & blocks**: `policy_blocks`, `risky_blocks`, `taint_refusals`, and approval counters (`requested / approved / refused`).

### Terminal control codes

When `stdout` is a TTY and `deskhand top` is refreshing, frames are preceded by `\x1b[2J\x1b[H` to clear and redraw in place. When `stdout` is **not** a TTY (piped or redirected) or `--once` is used, zero ANSI/VT terminal control codes are emitted.

---

## Opt-in OpenTelemetry export (`--otel-endpoint`)

The daemon can periodically push metrics as OpenTelemetry **OTLP/HTTP JSON** (`ExportMetricsServiceRequest`) to a collector.

- **Off by default**: no background exporter thread is started and no network connections are made unless `--otel-endpoint` or an environment variable is set.
- **Configuration** (precedence order):
  1. `--otel-endpoint <url>` on `deskhand daemon`
  2. `DESKHAND_OTEL_ENDPOINT`
  3. `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT`
  4. `OTEL_EXPORTER_OTLP_ENDPOINT`
- **Interval**: `--otel-interval <seconds>` (default `10`).

### Transport and endpoint safety

- **Loopback `http://` allowed by default**: `http://127.0.0.1:4318`, `http://localhost:4318`, and `http://[::1]:4318` are accepted without extra flags.
- **Non-loopback `http://` refused by default**: plain HTTP to any non-loopback address or hostname is refused before the daemon binds its socket unless `--otel-insecure-remote` is also passed.
- **No TLS stack bundled**: `https://` endpoints are refused at startup with a clear error. To send metrics off-host over TLS, run a local OpenTelemetry Collector on `http://127.0.0.1:4318` and configure the collector to forward over TLS.
- **URL hygiene**: URLs with embedded credentials (`user:pass@...`), spaces, or control characters are refused.
- **Path normalization**: when the URL path is empty or `/`, `/v1/metrics` is used; explicit paths (such as `/v1/metrics` or a custom path) are preserved.
- **Lock-free network I/O**: the exporter holds the daemon hub mutex only long enough to copy the telemetry snapshot and releases it before connecting or writing to the socket. Export failures log a throttled warning to `stderr` and never fail agent actions.

### OTLP/HTTP JSON payload

Payloads follow the OpenTelemetry OTLP/JSON specification (`Content-Type: application/json`):

- `resourceMetrics[0].resource.attributes`: `service.name = "deskhand"` and `service.version`.
- `scopeMetrics[0].scope.name`: `"deskhand.observability"`.
- **Counters** (`sum` with `"aggregationTemporality": 2` cumulative, `"isMonotonic": true`, and `"asInt"` serialized as a decimal string): all counters exposed by `Metrics` (`deskhand.reads`, `deskhand.read.bytes`, `deskhand.read.duration_ms`, `deskhand.actions`, `deskhand.action.duration_ms`, `deskhand.focus.steals`, `deskhand.budget.rate_limited`, `deskhand.cache.window_hits`, `deskhand.hung_app.refusals`, `deskhand.reads.unlocked`, `deskhand.actions.unlocked`, `deskhand.actions.lane_waits`, `deskhand.actions.front_lane_waits`, `deskhand.decide_reads.unlocked`, `deskhand.capabilities.unlocked`, policy/risky/taint/shadow/approval counters, etc.).
- **Gauges** (`gauge` with `"asInt"` string): `deskhand.sessions.active` and `deskhand.audit.chain_broken`.
- **Per-action latency histogram** (`deskhand.action.latency`, unit `"ms"`, `histogram` with `"aggregationTemporality": 2`):
  - One data point per observed `(deskhand.tool, deskhand.outcome)` pair.
  - `explicitBounds`: `[1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0]` ms.
  - `bucketCounts`: 14 stringified integers (`explicitBounds.len() + 1`) summing to `count`.

- **Hub-lock hold histogram** (`deskhand.hub_lock.hold`, unit `"ms"`, `histogram` with `"aggregationTemporality": 2`), sent only once the lock has been held:
  - One data point per lock path (`deskhand.lock_path`, a fixed name such as `act.decide`, `tree.record`, `plan.whole`, `diagnostics`).
  - `explicitBounds`: `[1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0]` ms.

### Privacy guarantees

- `deskhand.tool` is mapped exhaustively from static enum variants (`click`, `append_text`, `type_text`, `type_secret`, `clipboard_write`, `read_tree`, `browser_navigate`, etc.).
- `deskhand.outcome` is `"ok"` or a static `ErrorCode` string (`policy_blocked`, `not_found`, `unavailable`, etc.).
- App names, window/element titles, typed text, secret names or values, clipboard text, URLs, and file paths never appear in `metrics`, `deskhand top`, or OTLP payloads.

---

## Checked against a real collector

CI's `observability-live` job (`.github/workflows/ci.yml`, script `ci/linux-otel-top.sh`) runs the pieces above against
real things instead of a test listener:

- **A real desktop daemon**: `deskhand daemon` with the AT-SPI backend (not `--fake`) on a virtual X display, driving a
  real GTK3 app (`ci/linux/fixture.py`): one tree read and one verified `append` into a text field.
- **`deskhand top` against it**: `--once` (the last action is `append_text` with `outcome=ok`, a session is counted, no
  control codes, no app name or typed text), `--once --json` (counts and `actions_per_minute`), and `--interval 1`
  piped for four seconds (at least three frames, no control codes).
- **A real OpenTelemetry Collector**: the `otel/opentelemetry-collector-contrib` image pinned by digest, configured by
  `ci/otel-collector.yaml` (OTLP/HTTP receiver on loopback, file exporter). The daemon exports with
  `--otel-endpoint http://127.0.0.1:4318 --otel-interval 1`. `ci/otel-collector-check.py` reads what the collector's
  file exporter wrote, which is what its receiver parsed, re-encoded. It checks: `service.name`, a cumulative
  monotonic `deskhand.actions` of at least 1, the `deskhand.sessions.active` gauge, and a `deskhand.action.latency`
  point for `append_text`/`ok` whose buckets fit its bounds and sum to its count. It also checks that the app name
  and the typed text appear nowhere in what the collector received. The daemon must log no
  `otel exporter warning` (it warns when the collector answers anything but 2xx).

Not covered: a collector reached over a network (the exporter only speaks plain HTTP; TLS goes through a local
collector, above), a long-running daemon, a real person's desktop, and the macOS and Windows backends. `top` against a
real macOS daemon ran once in the live check kit (`docs/manual-tests.md`).
