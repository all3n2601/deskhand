# deskhand: plan v3

> **Forward plan:** [docs/roadmap.md](docs/roadmap.md) (December 2026) sets out what remains, in order, with the scoreboard that decides whether we beat Munim. It supersedes the unfinished milestones below (M3.5, the rest of M4, M5, M7).

## Positioning
A computer-use **engine** other things are built on. Native API first, MCP is one adapter. The kernel stays small and exposes a few fixed extension points; features ship as capabilities.

## Status (honest, as of v3)
- `cargo test --workspace` passes (326 tests, macOS arm64, cargo 1.96) and CI runs it on macOS, Linux and Windows; `cargo clippy --workspace --all-targets -- -D warnings` is clean on all three targets and is a CI job. The audit of December 2026 and what was done about it is in [docs/audit-2026-12.md](docs/audit-2026-12.md); the benchmark against deskhand-mcp is in [docs/benchmark.md](docs/benchmark.md).
- Built in M7 so far (branch `m7-linux-atspi`): `deskhand-platform-linux`, an AT-SPI backend (tree, click, verified append) with the logic behind an `A11y` trait (unit-tested with an in-memory tree on any OS) and a thin zbus transport (zbus 5; v6 dropped the blocking API). The CLI picks the backend per OS. A CI job `linux-atspi` runs a real GTK3 app under Xvfb with the AT-SPI bus and drives it through the real `deskhand` CLI and daemon: tree, verified append into a single-line and a multi-line widget, press, password never read or written, hidden widgets pruned, policy, audit log. **Added on `m7b-linux-events`:** change events from AT-SPI signals (value, title, focus, window created, destruction), under the same visibility and password rules as the tree, with ids that match `tree`; and frontmost-app detection from the ACTIVE window state (so focus-steal metrics work when a window manager is running; `doctor` says when none is). Cancelling a watch ends its reader thread (checked in CI by counting daemon threads). **Not done on Linux:** screenshots, the browser bridge was not exercised on Linux, only tested against GTK3 under openbox on one Ubuntu image (no Qt, Electron, GTK4, Wayland), and events of an app that never registers with AT-SPI. **Windows (UI Automation), branch `m8-windows-uia`:** the daemon socket, audit log, plugin host and browser-host installer run on Windows (`cargo test --workspace` passed locally on Windows 11, rustc 1.100.1). `deskhand-platform-windows` reads and acts through UI Automation; WinForms does not raise UI Automation property events, so value, name and focus changes are also taken from WinEvents. A local run of `ci/windows-uia-test.ps1` against a real WinForms window passed (tree, verified append, press, password refusal, hidden control absent, focus detection, watch, daemon audit, no thread leak). The GitHub `windows-latest` and `windows-uia` jobs are in the workflow and have not been observed running. Not tried: WPF, WinUI, Electron, or the browser extension in a real Windows browser. **Benchmarks against Munim (M3.5) are not done.**
- Added to M6 (branch `m6b-self-heal-watchers`): opt-in **self-heal** in the engine (`--self-heal`: remembers what each id meant, re-reads before acting, redirects to the element where it is now, refuses when ambiguous; evaluated by a new "UI drifts mid-run" table: read-once agent 0/4 -> 4/4, at one extra read per action), the **`PixelProvider` hook** for apps with an empty tree (kernel side only, tested with a fake provider; **no OCR or vision model is included**), a `subscribe_events` plugin permission with event delivery to plugins, SDK hooks (`on_start`, `on_event`) and mid-call message queueing, and the first-party **`watchers`** plugin (rules, trigger log, workflow action, loop guard and rate limit).
- Built in M6 so far (branch `m6-plugins`): plugin protocol v1 (JSON-RPC over stdio), `deskhand-plugins` (manifest validation with a closed permission set, discovery, host: spawn with a minimal environment, handshake, requested-AND-granted permissions, per-plugin session narrowed to declared apps, audited kernel calls, one call at a time with timeouts, crash cleanup), `Extension` hook in the daemon (plugin calls run outside the hub lock), `deskhand plugin list|call`, `daemon --plugins --grant`, `deskhand-plugin-sdk`, a plain-Python example plugin (zero kernel edits), and the first-party `workflows` plugin (trace -> parameterized, selector-based workflow; verified on the eval suite's shifted UI). Docs: `docs/plugins.md`. **Not done:** scheduling, watchers, in-process `self-heal` and `vision-fallback` (the extension points `Resolver`/`PixelProvider` are still only designed), plugin tools in MCP, a plugin restart policy. Permissions gate the API and are not an OS sandbox (stated in the docs).
- Built in M5 (branch `m5-browser-bridge`): `deskhand-browser` crate (bridge protocol, `BrowserPlatform`, native-messaging relay, installer, fail-closed `SitePolicy`), `extension/` (MV3 service worker + page agent, Chrome and Firefox manifests, pinned Chrome id), `deskhand-browser-host`, `deskhand browser install|uninstall`, `daemon --browser-bridge --allow-sites ...`. The tree, actions, events, policy, leases, audit and MCP all work on web pages unchanged (same `Node`/`Action`/`Event`). Verified end to end in a real Chrome for Testing with the real extension, host and daemon (read, verified append, click, watch events, password refusal, site policy, navigation to a forbidden site). Details and limits in `extension/README.md` and `docs/manual-tests.md`.
- Built in M4 so far (branch `m4-mcp-adapter`): `deskhand-mcp` crate and `deskhand mcp`: MCP over stdio in both protocol eras (legacy `initialize` handshake for 2025-03-26 to 2025-11-25, and the stateless 2026-07-28 form with `server/discover` and per-request `_meta`, including the `-32022` unsupported-version error). Six tools (`read_tree`, `press`, `append_text`, `watch_events`, `doctor`, `metrics`) with schemas and read-only/destructive hints; errors come back as tool errors with a hint for the model; trees can be depth- and line-capped to save tokens; the server `instructions` tell the model to treat tree text as data. Runs in-process, or against the daemon (`--daemon`/`--socket`) to get sessions, leases and the audit log. **Not done:** the Hermes plugin (needs Hermes's plugin API, which I do not have) and the full `deskhand-mcp` migration shim. **Partly done after M7:** `deskhand mcp --legacy-names` (removed in the one-list change) maps the four `deskhand-mcp` tools the engine can honour exactly (`list_apps`, `get_app_state`, `click` by element id, `type_text` into an element, with stricter per-snapshot ids) and refuses the other 52 with an explicit error; tool-for-tool table in `docs/migrating-from-deskhand-mcp.md`. Supporting this added `Platform::apps`/`Api::apps` (policy-filtered, audited) and RPC protocol 0.4.0 (additive). Not done: `set_value`-style replace, key/pointer input, screenshots, window/app control, clipboard, browser tools.
- Built in M3 (branch `m3-trace-eval`): `deskhand-trace` (trace format v1 in JSON Lines, `Recorder` that wraps any `Api`, `replay` that compares every result), `deskhand-eval` (4 fake-app scenarios x normal/shifted UI, 22 tasks, two built-in agents, a judge that reads the backend's real final state, per-run replay check), `deskhand eval` and `deskhand replay`. Details and limits in `docs/eval.md`.
- Built in M2c (branch `m2c-event-stream`): `Platform::subscribe` (backends push events to a sink from their own thread; dropping the `Subscription` unsubscribes), real macOS backend on `AXObserver` (window created, focus, title, value, element destroyed; ids are tree paths worked out via AXParent), `EventQueue` per connection with exact overflow accounting, RPC `subscribe`/`unsubscribe` and `event` notifications (protocol 0.3.0, additive), client reader thread + `next_event`, `deskhand watch`. Subscribing is read-only (no lease), policy-checked, audited, capped at 16 per connection.
- Built in M2b (branch `m2b-sessions-leases-audit`): `Hub` in core owns sessions, per-app leases and the audit log. A session belongs to a connection and dies with it (leases freed). Leases expire (default 30 s, clamped 1 s to 10 min, renewed by every successful act). Per-session policy can only narrow the daemon's. `act` needs a lease; reads do not. Audit log: append-only JSONL, mode 0600, fsync per record, gap-checked sequence, refuses to open if damaged, daemon will not start without it, appended text is never logged (length only). Protocol bumped to 0.2.0 (breaking: every call but `hello` needs `session.open`). New CLI: `deskhand audit`, `daemon --audit`.
- Built in M2a (branch `m2a-daemon-rpc`): `deskhand-rpc` crate (JSON-RPC 2.0, newline-delimited, over a 0600 unix socket; `hello` version negotiation, `tree`, `act`, `diagnostics`, `metrics`), `Api` trait implemented by both `Engine` and the RPC `Client`, `deskhand daemon` and `--daemon`/`--socket` client mode. The daemon owns policy; clients cannot override it. Process lookup now uses exact-name matching (a security review found `pgrep -x` treated names as regexes, letting `Fin.er` slip past a deny/allow list).
- Built in M1.5 (branch `m1.5-cli-structured-tree`): structured `Node` tree, `Outcome`, allow+deny `Policy`, `Engine` with metrics and focus-steal detection, `FakePlatform`, the `deskhand` CLI (`doctor`, `tree`, `press`, `append`), README and NOTICE.
- Verified on a real app: the AX tree read (Finder, 361 nodes), `doctor`, and the M1.5 exit check: verified `append` into TextEdit with Hearth staying frontmost and `focus_steals: 0` (details and caveats in `docs/manual-tests.md`). **Not yet verified on a real app:** a focus steal actually being detected (unit-tested only), and `press` effects (by design unverified).
- Still missing vs. this plan: site rules and per-session grants (M2b), the GitHub repo description reword (still says "clean-room"), screenshots.

## Sourcing and licensing
- Reading Munim's code is allowed. Apache-2.0 lets us reuse or adapt it if we keep their LICENSE and NOTICE, mark changed files, and credit them in the README.
- Default: write our own where our design differs (event stream, trace/replay, plugins). Borrow only platform-quirk knowledge (private macOS APIs, native-messaging details) and cite the source in the file header.
- **Gate:** before the first borrowed line lands, the repo has a `README.md` crediting Munim, a `NOTICE`, and a header convention for borrowed or modified files. Until then, no borrowing.
- The repo description says "clean-room"; reword it to match this rule (own design, credited borrowing).

## Kernel (core crate owns only these)
1. **Sense**: structured element tree, screenshots, **event stream** (window, title, value, focus changes) so agents subscribe instead of poll. The kernel also owns the *fallback hook*: when the tree is empty or low-confidence it emits a typed `NoTree` signal and calls a registered `PixelProvider`. OCR and vision models are not in the kernel (see `vision-fallback`).
2. **Act**: click, type, scroll, drag, keys by element id. Background-first. Every action is read-back verified and returns a structured `Outcome` (before/after diff, verification result, timings, focus-stolen flag).
3. **Session**: leases, isolation, per-session policy, append-only audit log. The daemon is the single source of truth for leases.
4. **Policy**: capability grants, app and site allow+deny, fail closed, secrets never shown to the model.
5. **Trace**: every session is a replayable trace (actions, observations, timings).
6. **Metrics**: latency, bytes/tokens per read, focus steals and verify failures are counted in the kernel from M1.5, so every benchmark claim has a data source from day one.

### Kernel extension points (in-process, trait-based, so the hot path pays no IPC)
- `PixelProvider`: supplies pixels/OCR when the tree is empty.
- `Resolver`: re-finds an element when its id no longer matches (self-heal plugs in here).
- `Platform` backend: per-OS implementation of sense and act.
- `FakePlatform` (ships in core): a scripted, deterministic backend used by tests, trace replay and the eval harness.

## Capabilities (plugins, out-of-process, JSON-RPC)
Capabilities that sit in the action loop (self-heal, vision-fallback) ship as in-process crates behind the extension points above. Everything else runs out-of-process.

| Capability | Runs | What it unlocks |
| --- | --- | --- |
| workflows | out-of-process | record once, replay, parameterize, schedule |
| app-adapters | out-of-process | semantic tools per app (Notes, Mail, Finder, Calendar) over raw UI |
| watchers | out-of-process | "tell me when X changes", triggers into other systems |
| multi-agent | kernel + plugin | many agents, one desktop, window-level locks (leases live in the kernel) |
| remote | out-of-process | same API over socket/TLS for phone, Hermes HQ, CI |
| eval | out-of-process | replay traces against agents, score success, cost, recovery |
| self-heal | in-process (`Resolver`) | re-find an element by role/label/neighbors when UI shifts |
| vision-fallback | in-process (`PixelProvider`) | screenshot + OCR only when the tree is empty (games, canvas, Electron) |
| human-in-loop | out-of-process | pause for approval or secret entry, resume, hand tab to user |

### Plugin contract (defined in M6, designed now)
- **Protocol:** JSON-RPC 2.0 over stdio or unix socket. One `protocol_version` (semver). The daemon refuses a plugin whose major version it does not speak and tells it which versions it supports. Unknown fields are ignored; removed fields need a major bump.
- **Manifest:** name, version, `requires` (kernel API range), `permissions` requested.
- **Permissions:** a plugin gets only what the manifest asks for *and* the user grants, per session: `read_tree`, `act`, `screenshot`, `read_audit`, `subscribe_events`, `secrets` (never raw values; secret entry goes through human-in-loop). Everything fails closed. Plugins cannot see other sessions or edit the audit log.
- **Failure:** a crashing or hung plugin never blocks the kernel; calls time out and the failure is logged in the trace.

## Surfaces
Native JSON-RPC (primary) -> Rust SDK, Python SDK, TS SDK -> CLI -> MCP adapter (thin). Hermes plugin is the first real consumer.

## Milestones
Each milestone has an **exit check**; "done" means the check passed and is recorded in the repo.

- **M0 done:** workspace, types, fail-closed policy, CI (macOS + Linux). Gaps carried forward: structured tree, `Outcome`, allow-list policy.
- **M1 built, unverified:** macOS AX tree, press, verified append. Compiles and unit tests pass. *Exit check moves to M1.5.*
- **M1.5: first real run + hygiene. Done; exit check passed (see `docs/manual-tests.md`).**
  - Replace `String` tree with a structured `Node` tree; add `Outcome`; add allow+deny `Policy`.
  - `deskhand` CLI: `tree`, `press`, `append`, `doctor` (checks Accessibility and Screen Recording permissions).
  - Metrics counters in core.
  - Add `README.md`, `NOTICE`, fix repo description.
  - *Exit check:* on the dev Mac, `deskhand append` writes text into TextEdit while another app stays frontmost; read-back confirms; focus-steal counter is 0; result recorded in `docs/manual-tests.md`.
- **M2a: daemon + JSON-RPC. Built; exit check passed on the fake backend and read-only on Finder.** Long-running process, native RPC, `FakePlatform`, request/response only. *Exit:* CLI talks to the daemon; an integration test drives `FakePlatform` over RPC. (`crates/cli/tests/daemon_e2e.rs`, `crates/rpc/tests/socket.rs`.) Known limits: single shared engine behind a mutex (requests serialize), no authentication beyond socket file mode (sessions and leases are M2b), no streaming (M2c).
- **M2b: sessions + leases + audit log. Built; exit check passed on the fake backend (`crates/rpc/tests/socket.rs`) and read-only on Finder.** Per-session policy, lease expiry, append-only log. *Exit:* two concurrent sessions cannot both hold the same window; log survives a daemon restart. Known limits: leases are per app, not per window (the API has no window ids yet); the audit log is not tamper-evident (no hash chain), it detects gaps and corruption only; any local process that can open the socket can open a session (socket mode 0600 is the only gate); one engine behind one mutex.
- **M2c: event stream. Built; exit check passed (fake backend burst tests; real TextEdit value/focus/window events).** AXObserver on macOS, `subscribe` over RPC, backpressure rules. *Exit:* a title or value change reaches a subscriber without polling; no events lost under a scripted burst. Backpressure rule: a bounded queue per connection (1024); when full, new events are dropped and an `overflow` marker with the exact count is delivered at the point of loss, so loss is explicit. Known limits: `title_changed` not yet observed on a real app (value, focus and window events were); element ids are positional paths, so they shift when siblings are added or removed (a new window renumbers the others); overflow is only reachable under extreme load and was exercised with 20,000 synthetic events; events are not yet recorded into the audit log or traces (M3).
- **M3: trace record/replay + eval harness. Built; exit check passed on the fake backend (all 44 recorded runs replay identically; the harness scores success, cost and recovery).** Not done: recording from real apps through the CLI, replaying events, a trace suite of real-app tasks, LLM agents driving the suite over RPC. Scope note: the ~20-task suite is synthetic (fake app, our own perturbations, two simple agents); it proves the harness, not a comparison.
- *(original M3 text)* Traces are recorded against any backend; replay runs against `FakePlatform` fixtures, which is what makes tests deterministic (live UIs are not). A small shared **trace suite** (~20 tasks) is the benchmark base. *Exit:* an agent run replays bit-for-bit on `FakePlatform`; the eval harness scores success, cost, recovery.
- **M3.5: baseline.** Run the trace suite and the metrics against Munim and `deskhand-mcp` with a published method. *Exit:* a results table with commands to reproduce. No comparison is claimed before this exists.
- **M4: MCP adapter + Hermes plugin. Partly built: the MCP adapter is done and tested (stdio e2e through the real binary, in-process and via the daemon, and read-only against Finder); the Hermes plugin and the migration shim are not.** Thin adapter over native RPC. Includes a **migration shim** so `deskhand-mcp` users can switch tool-for-tool. *Exit:* the Hermes plugin completes a trace-suite task end to end. (Unmet: needs the Hermes plugin API. An MCP client can already drive the suite's equivalent tools; the suite itself is not yet runnable over MCP.)
- **M5: browser bridge. Chrome built and verified in a real browser; Firefox/Zen written but untested; the exit check as worded is not met.** Own extension + native host, Chrome first, then Firefox/Zen. Parity with `deskhand-mcp` browser tools is the goal; until M5 ships, `deskhand-mcp` stays the browser path. *Exit:* trace-suite browser tasks pass on Chrome. (Unmet: the eval suite has no browser tasks yet. What exists: a real-browser end-to-end run, 43 page-agent checks, and bridge/e2e tests. Also not done: tab switching, iframes, shadow DOM, Firefox/Zen testing and signing, Chrome Web Store, parity with every `deskhand-mcp` browser tool.)
- **M6: plugin API + first plugins. Partly built; the stated exit check passes.** Freeze the contract above; ship `workflows` and `watchers`; in-process `self-heal` and `vision-fallback`. *Exit:* a third-party-style plugin is added with zero kernel edits (target: hours). Met: `examples/plugins/word-count` (plain Python) runs against the real daemon with no change to any kernel crate, plus `workflows`. Unmet: a real `vision-fallback` provider (only the hook exists), workflow scheduling. The contract is *versioned (protocol 1) but not frozen*: it has had one real consumer in two languages, which is not enough to promise stability.
- **M7: Linux then Windows. Linux is verified in CI against GTK3. Windows UI Automation has a local WinForms run (`ci/windows-uia-test.ps1` on Windows 11); the GitHub jobs have not been seen to run.** Unmet: other toolkits (Qt, Electron, GTK4, WPF, WinUI), a real Windows browser, published benchmarks (a first deskhand-mcp comparison is in `docs/benchmark.md`; the Munim runs are still missing).

## How "better than Munim" is measured
Measured, not asserted, on the shared trace suite (M3.5 onward), same machine, same method, published with commands:

| Metric | How |
| --- | --- |
| Latency per read and per action | kernel timers, p50/p95 |
| Tokens per read | tokenizer count of the serialized tree sent to the model |
| Action success | trace-suite pass rate |
| Recovery after UI change | trace suite with perturbed fixtures; pass rate with and without self-heal |
| Focus steals | kernel counter; target 0 |
| Time to add a capability | hours from empty repo to working plugin, no core edits |

## Risks
- **macOS permissions and signing:** Accessibility and Screen Recording grants; notarization for distribution. Mitigation: `doctor` command in M1.5, notarization tracked before first release.
- **Private macOS APIs break across OS releases.** Mitigation: isolate behind `platform-macos`, keep a compatibility note per OS version.
- **Replay determinism** depends on `FakePlatform` fixtures staying faithful to real apps. Mitigation: record fixtures from real runs, re-verify periodically.
- **Plugin security:** an over-permissioned plugin is a privilege escalation. Mitigation: explicit permission model, fail closed, tested in M6.
- **Mozilla add-on signing** needs an AMO account (M5).
- **Scope creep:** the kernel stays tiny; anything not in the list of six is a capability.
- **Licensing slips:** borrowed code without a NOTICE/credit. Mitigation: the sourcing gate above.
- **Single real test machine:** CI covers compilation and fake-backend tests; real-app checks are manual on the dev Mac, so each is recorded in `docs/manual-tests.md`.

## Open decisions
- Wire format for the structured tree: leaning to the compact text form for models (~24% fewer bytes than JSON on one Finder sample) and JSON for SDKs; confirm on more apps. Nested JSON vs. flat list with parent ids is still open.
- Daemon-per-user vs. daemon-per-session.
- ~~Where the trace format is specified~~: decided, its own crate (`deskhand-trace`, format v1).
