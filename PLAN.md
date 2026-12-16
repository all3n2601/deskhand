# deskhand-core: clean-room plan

## Rules (legal + design)
- Clean room: nobody opens munim-computer-use or deskhand-mcp source while writing. Write from Apple docs + own specs.
- Existing repo `deskhand-mcp` stays as legacy (Munim credit + Apache-2.0 notice intact). New repo = new code only, own LICENSE.
- Core is a library. MCP is one adapter. Native API is the primary surface.

## Layers
1. `core` crate: `Session`, `Element` (stable id), `Action`, `Outcome`, `Policy`, typed `ErrorCode`. No I/O.
2. `platform-macos` crate: Accessibility (AXUIElement) read/act, background events, screenshots. Behind `trait Platform`.
3. `browser` crate: own extension + native-messaging host (Chrome, Firefox/Zen). Own wire format.
4. `daemon` crate: one per-user broker, sessions + leases, Unix socket, JSON-RPC 2.0 (the native API).
5. `adapter-mcp` crate: thin stdio MCP <-> daemon translation. ~1 file.
6. `cli` crate: `deskhand doctor | tree | act | serve`.

## Milestones
- M0: workspace compiles, `Platform` trait, error codes, policy loader (fail closed). Tests on a fake platform.
- M1: macOS read tree + click by id, verified text edit. Prove pointer/frontmost app unchanged.
- M2: daemon + JSON-RPC + sessions/leases.
- M3: MCP adapter.
- M4: Chrome bridge, then Firefox/Zen.
- M5: secrets never reach model (credential prompt), benchmarks with method published.
- Later: Linux (AT-SPI), Windows (UIA).

## Open risks
- Build host is Linux arm64 with no cargo. macOS code needs a Mac (Allen's) or CI macos runner.
- Mozilla add-on signing needs an AMO account.

## Goal: engine beats Munim, built as a platform (added)
Core = small kernel; every feature = a capability built on it. New features need no core change.

### Kernel primitives (the only things core owns)
- **Sense**: element tree, screenshots, OCR, events/streams (window opened, text changed). Event stream is what Munim-style polling lacks.
- **Act**: click/type/scroll/drag/keys by element id, background-first, every action verified (read-back) and reversible where possible.
- **Session**: leases, isolation, per-session policy, audit log.
- **Policy**: capabilities, app/site allowlists, secrets never exposed to the model.
- **Record/Replay**: every session is a trace. Traces replay deterministically = tests, macros, regression suites.

### Capability plugins (built on the kernel, out-of-process, JSON-RPC)
- Workflows/macros: record once, replay, parameterize, schedule.
- App adapters: semantic tools per app (Notes, Mail, Finder) over raw UI.
- Watchers: "tell me when X changes" via the event stream.
- Multi-agent: many agents, one desktop, locks per window.
- Remote/headless: same API over a socket (phone, Hermes HQ, CI).
- Eval harness: replay traces against agents, score success and cost.
- Self-healing selectors: re-find an element when the UI shifts.

### Measurable "better" (published with method, per M5)
Latency and tokens per read, action success rate on a trace suite, recovery after UI change, zero focus steals.
