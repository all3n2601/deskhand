# deskhand: plan v2

## Positioning
A computer-use **engine** other things are built on. Native API first, MCP is one adapter. Kernel stays small; features ship as capabilities.

## Sourcing rule (updated)
Reading Munim's code is allowed. Apache-2.0 lets us reuse or adapt it if we keep their LICENSE/NOTICE, mark changed files, and credit them in README. Default: write our own where our design differs (event stream, record/replay, plugins); borrow only for platform-quirk knowledge (private macOS APIs, native-messaging details) and cite it in the file header.

## Kernel (core crate owns only these)
1. **Sense**: element tree, screenshots, OCR, **event stream** (window/title/value/focus changes) so agents subscribe instead of poll.
2. **Act**: click/type/scroll/drag/keys by element id, background-first, every action read-back verified, returns a structured `Outcome` (before/after diff).
3. **Session**: leases, isolation, per-session policy, append-only audit log.
4. **Policy**: capability grants, app/site allow+deny, fail closed, secrets never shown to the model.
5. **Trace**: every session is a replayable trace (actions + observations + timings).

## Capabilities (plugins, out-of-process, JSON-RPC, versioned)
| Capability | What it unlocks |
| --- | --- |
| workflows | record once, replay, parameterize, schedule |
| app-adapters | semantic tools per app (Notes, Mail, Finder, Calendar) over raw UI |
| watchers | "tell me when X changes", triggers into other systems |
| multi-agent | many agents, one desktop, window-level locks |
| remote | same API over socket/TLS for phone, Hermes HQ, CI |
| eval | replay traces vs agents, score success, cost, recovery |
| self-heal | re-find an element by role/label/neighbors when UI shifts |
| vision-fallback | screenshot+OCR only when the tree is empty (games, canvas, Electron) |
| human-in-loop | pause for approval/secret entry, resume, hand tab to user |

## Surfaces
Native JSON-RPC (primary) -> Rust SDK, Python SDK, TS SDK -> CLI -> MCP adapter (thin). Hermes plugin as first real consumer.

## Milestones
- M0 done: workspace, types, fail-closed policy, CI (macOS + Linux).
- M1 done (compiles, CI green): macOS AX tree, press, verified append. **Untested on a real app.**
- M1.5: `deskhand` CLI (`tree`, `press`, `append`, `doctor`); manual test on Allen's Mac vs TextEdit.
- M2: event stream (AXObserver) + daemon + JSON-RPC + sessions/leases.
- M3: trace record/replay + eval harness (our moat: deterministic tests for agents).
- M4: MCP adapter + Hermes plugin.
- M5: browser bridge (own extension + native host), Chrome then Firefox/Zen.
- M6: plugin API (capabilities), first plugins: workflows, watchers.
- M7: Linux (AT-SPI) then Windows (UIA); publish benchmarks with method.

## How "better than Munim" is measured
Latency + tokens per read; action success on a shared trace suite; recovery after UI change; focus steals = 0; time to add a new capability (hours, not core edits). Publish method and numbers; no claims on unrun comparisons.

## Risks
- Build host is Linux arm64, no cargo: CI is the compiler, Allen's Mac the only real test.
- macOS permissions (Accessibility, Screen Recording) and notarization.
- Mozilla add-on signing needs an AMO account.
- Scope creep: kernel stays tiny, everything else is a plugin.
