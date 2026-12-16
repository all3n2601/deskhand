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
