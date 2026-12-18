# Changelog

All notable changes to deskhand are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project follows [semantic versioning](docs/versioning.md) (crates, wire protocol and tool surface each have their own rules there).

No version has been tagged yet: every crate is still `0.0.1` and the wire protocol stands at `0.12.0`. Everything merged so far is listed under **Unreleased**, rebuilt from the merged pull requests (#1 to #32, 16 to 17 Dec 2026) from their titles and descriptions, so it is a summary and not a commit log. The first tagged release is planned as `0.1.0` (see [docs/versioning.md](docs/versioning.md)).

## [Unreleased]

### Added
- Taint-tracking firewall, `--taint-guard off|warn|enforce` (default off): once a session has read an app that carries other people's text (mail, chat, a browser, the clipboard) it may only act in that app, further actions are refused with the new error `tainted`, and the risky gate is raised to deny; `warn` only says so on each result. Lists: `--taint-trust`, `--taint-untrusted`. Shadow policy, `--shadow-risky deny`, `--shadow-taint enforce`, `--shadow-allow`, `--shadow-deny`: stricter rules evaluated for every call without enforcing them, counted in `metrics` and written as `shadow` audit events, summarised by `deskhand shadow-report`. No protocol version change (additive `Metrics` fields and one error code). See [docs/trust.md](docs/trust.md).
- The kernel and the first adapters, in one stacked change: `Platform` trait and `Engine` (policy, timing, metrics, focus-steal detection, opt-in self-heal), structured tree and verified append, the JSON-RPC daemon with sessions, per-app leases and a fail-closed append-only audit log, trace format and replay, a deterministic 22-task eval suite, the MCP adapter over stdio, the browser bridge (MV3 extension and native host, fail-closed site policy), the plugin host with the `workflows` and `watchers` plugins, and the macOS Accessibility and Linux AT-SPI backends ([#1](https://github.com/all3n2601/deskhand/pull/1)).
- Linux change events and active-window (focus) detection ([#2](https://github.com/all3n2601/deskhand/pull/2)).
- Windows UI Automation backend, the `AF_UNIX` daemon socket on Windows, and Windows CI ([#3](https://github.com/all3n2601/deskhand/pull/3)).
- `deskhand mcp --legacy-names`, a compatibility mode that speaks four of `deskhand-mcp`'s tool names and refuses the rest clearly; `Platform::apps` ([#4](https://github.com/all3n2601/deskhand/pull/4)).
- Tree views: closed menus collapsed by default, no empty lines, `query`, markers and quoting ([#5](https://github.com/all3n2601/deskhand/pull/5)) ([#8](https://github.com/all3n2601/deskhand/pull/8)).
- `set_value` (verified replace) and `return_state` on action tools ([#12](https://github.com/all3n2601/deskhand/pull/12)).
- An opt-in focus settle after a press (`--focus-settle-ms`) ([#16](https://github.com/all3n2601/deskhand/pull/16)).
- Focus protection: the front is watched after every action, late steals are reported, and the front is handed back safely unless the person used the keyboard or mouse (R0.1) ([#17](https://github.com/all3n2601/deskhand/pull/17)).
- Credits and sourcing rules, the Munim parity matrix with guard tests, and snapshots of the tool lists (R0.2, R0.3) ([#19](https://github.com/all3n2601/deskhand/pull/19)).
- Reading Electron apps (`AXManualAccessibility`) and scoping a view to an open dialog (R2.1, R2.2; protocol 0.7.0 `note`) ([#22](https://github.com/all3n2601/deskhand/pull/22)).
- The `perform` tool: accessibility-only actions such as scroll into view, focus, show menu, increment, decrement and select a range (R1.1; protocol 0.8.0) ([#23](https://github.com/all3n2601/deskhand/pull/23)).
- `type_text` and `press_key`, which yield to the person while they type (R1.2) ([#24](https://github.com/all3n2601/deskhand/pull/24)).
- `launch_app` and `activate_app`, with a quiet-launch guard (R3.5; protocol 0.10.0) ([#25](https://github.com/all3n2601/deskhand/pull/25)).
- `run_steps`: up to 20 validated actions in one call ([#26](https://github.com/all3n2601/deskhand/pull/26)).
- `find` and `read_text` (R2.8) ([#27](https://github.com/all3n2601/deskhand/pull/27)).
- `screenshot`, `clipboard_read` and `clipboard_write` through one capability call; the clipboard is off unless `--clipboard` is given (R2.5, R3.7; protocol 0.11.0) ([#28](https://github.com/all3n2601/deskhand/pull/28)).
- macOS release path: a universal build script, hardened-runtime signing, optional notarization, a tag-triggered draft release (R8.1, started) ([#29](https://github.com/all3n2601/deskhand/pull/29)).
- Node bounds on the wire, `include_bounds` on `read_tree` and the `element_at` tool (R2.3; protocol 0.12.0) ([#32](https://github.com/all3n2601/deskhand/pull/32)).
- Documentation and the benchmark against Munim 0.18.0 (R0.4), the roadmap, and the audit ([#6](https://github.com/all3n2601/deskhand/pull/6)) ([#13](https://github.com/all3n2601/deskhand/pull/13)) ([#18](https://github.com/all3n2601/deskhand/pull/18)) ([#20](https://github.com/all3n2601/deskhand/pull/20)).
- `deskhand doctor` prints a `fix:` line under each failing check (the exact System Settings path or command), and `deskhand doctor --fix` opens the System Settings pane for each missing permission (macOS). The `doctor` tool shows the same hints to the model. Wire: `Check` gains an optional `fix` field, omitted when empty.
- A tool reference generated from `tools/list` ([docs/tools.md](docs/tools.md)) and a [quick start](docs/quickstart.md); a test fails when the reference is stale.
- [docs/versioning.md](docs/versioning.md): the versioning rules and the wire-protocol history.
- Size guards for the tool list and for a read of a fixed tree.
- Unpublished scaffolds for distribution: an npm launcher (`npm/`) that verifies a SHA-256 before installing, and a registry entry (`npm/server.json`).
- Windows and Linux input (R1.5): `perform` (all six verbs), `type_text`, `launch_app` and `activate_app` on both, `press_key` on Windows and on X11, each behind a trait with a mock. Windows uses UI Automation patterns, and `SendInput` only when the app is the foreground app and the person has been idle for 0.35 s (else `foreground_required` or `user_active`, with nothing sent); Linux uses AT-SPI interfaces, XTEST through `xdotool` on X11, and says `unsupported` for keys and activation on Wayland (no safe synthetic input). The yield-to-the-person rule moved into the core and is shared with macOS. With a password field focused only Tab, Return, Escape, the arrows, Home and End may be pressed (no paste, cut, undo or delete), on every platform; Windows typing stops at each Tab or Return to look at the focus again; a Linux launch goes ahead with no policy, needs the desktop id on the allow-list when there is one (a deny on the id, the id without its prefix or `Name=` still refuses), and is refused under a deny list alone because a launcher can start another program (`policy_blocked`, with what to do); after a launch the normal check judges the running process's names; `Exec=` is deliberately never read (see docs/trust.md). The conformance suite gains two scenarios and a `linux-x11` column. No wire change; mock-tested only: the real UI Automation, AT-SPI and `SendInput` calls are not exercised by CI.
- Browser tabs and forms, extension-only (R6.1 to R6.3, decision D2; no `debugger` permission, no manifest change): `browser_tabs`, `browser_open_tab`, `browser_select_tab`, `browser_close_tab` and `browser_navigate` (every address is checked against the site policy before, and again for where the tab lands after redirects; a forbidden landing closes or blanks the tab; only tabs the agent opened or took over can be closed; tabs it opened close when it disconnects and adopted ones are released); `browser_fill` (replace and read back: text, textarea, rich text, checkbox), `browser_select_option`, `browser_hover`, `browser_press_key` (synthetic key events, `isTrusted` false: page handlers run, typing, Tab focus and Enter submit do not happen) and `browser_screenshot` (the visible tab, through `captureVisibleTab` under the existing `<all_urls>`; refused for forbidden sites and dropped if the page moves to one meanwhile). `set_value`, `hover` and `press_key` now work on a browser too. Wire: `Capability::Browser`, `CapResult::Tabs` and `CapResult::Tab`, additive, no protocol bump. Look-alike IPv4 spellings (`2130706433`, `0x7f.1`) are no longer accepted as hosts, so a deny entry for an address cannot be dodged. `Composite` now forwards `capability` and the Escape-twice stop to the desktop backend (it did not before: a daemon with the bridge on had no clipboard, screenshot or user stop).

### Changed
- Self-heal is on by default for `mcp` and `daemon`, is aware of ancestors, and the lease has a time-to-live, a timeout and reconnect ([#9](https://github.com/all3n2601/deskhand/pull/9)).
- Safety fixes from review: policy aliases, plugins' app default, workflow count check, trace redaction ([#10](https://github.com/all3n2601/deskhand/pull/10)).
- Reads are smaller and faster: long lists fold, and rows scrolled out of view are left out (R2.11), so read time stays flat as a folder grows ([#15](https://github.com/all3n2601/deskhand/pull/15)) ([#21](https://github.com/all3n2601/deskhand/pull/21)).
- Linux and Windows backends make fewer round trips, with timeouts and markers; clippy is a CI gate ([#11](https://github.com/all3n2601/deskhand/pull/11)).
- Allow-list identity matching was tightened ([#26](https://github.com/all3n2601/deskhand/pull/26)).
- The release workflow is split into build, sign and publish jobs, so signing secrets never reach build code, and actions are pinned to commit SHAs ([#30](https://github.com/all3n2601/deskhand/pull/30)).

### Fixed
- macOS: in-process lookups, batched reads, labels and values, passwords left alone, insert-append, verified toggles ([#7](https://github.com/all3n2601/deskhand/pull/7)).
- A stale-window bug found by the first benchmark ([#6](https://github.com/all3n2601/deskhand/pull/6)).
- The Windows CI job waits for daemon threads to settle before judging a leak ([#14](https://github.com/all3n2601/deskhand/pull/14)).

### Security
- The release signing step treats the build job's output as untrusted: strict version pattern, only the two expected binaries as plain Mach-O files, stale archives removed ([#31](https://github.com/all3n2601/deskhand/pull/31)).

[Unreleased]: https://github.com/all3n2601/deskhand/commits/main
