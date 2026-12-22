<p align="center"><img src="docs/assets/hero.svg" alt="deskhand: computer use for AI agents. Verified writes, rules you set, a record you can check." width="100%"></p>

A computer-use engine for AI agents. It lets an agent read and operate desktop apps (and, through a small extension, web pages in Chrome) the way a person would, with the rules set by **you** and a record of everything it did.

It reads apps through the accessibility tree, not screenshots, so the agent presses *the Save button* instead of guessing at pixels. Writes are read back and checked. Policy, approvals, a stop key and an audit log sit between the agent and your machine, and the model cannot turn any of them off. It is a single Rust binary, `deskhand`, that speaks the [Model Context Protocol](https://modelcontextprotocol.io) over stdio, so Claude Code, Codex, Cursor or any other MCP client can use it.

**Status: early, version 0.0.1, not released.** There is no signed download and no npm package yet; today you build it from source. macOS is the platform with real-app evidence. Linux and Windows are built and tested in CI, with fewer live checks. [docs/manual-tests.md](docs/manual-tests.md) says exactly what has and has not been run on a real machine.

## Why use it

<p align="center"><img src="docs/assets/loop.svg" alt="A request goes from the agent through policy and approval to the engine and the app; the value is then read back and the agent is told whether it was verified." width="100%"></p>

- **Verified, not hopeful.** A write sets the value through accessibility and reads it back. If the app ignored it, the answer says so. If the UI moved between your read and your action, the engine re-finds the element you meant (same role, title and ancestors) or refuses; it never acts on whatever now sits at the old id.
- **You hold the controls.** (The gates below are checked in order; the model cannot switch any of them off.) Allow and deny lists for apps and sites, per-action approvals a person grants, a risky-label gate (Send, Delete, Buy...), per-minute budgets, a taint guard against prompt injection from the app's own text, and pressing Escape twice halts every action. The policy is set by whoever starts deskhand. On macOS a small pill on screen says which app the agent is using and that Escape twice stops it. See [docs/trust.md](docs/trust.md).
- **A record you can check.** Every call is written to an append-only, hash-chained audit log (`deskhand audit --verify`). Typed text is logged by length only. Any run can be recorded, replayed and viewed as one HTML file.
- **Stays out of your way.** Accessibility actions work on an app in the background and the engine counts, reports and hands back any focus an action steals ([docs/focus.md](docs/focus.md)). The one thing it refuses to do is move the pointer or press `cmd` shortcuts in an app that is not in front: see [Limits](#limits).
- **Small and fast.** 4 ms to start, a 7 MB binary, and a tool list of about 47 KB for 55 tools (see the numbers below).
- **Drop-in for the old server.** `deskhand mcp --compat` offers all 56 tools of the earlier Swift `deskhand-mcp`, with the same names and arguments, run through this engine's gates.

<p align="center"><img src="docs/assets/gates.svg" alt="Six checks an action passes: allow and deny lists, the stop key, the risky-label gate, the taint guard, budgets and a person's approval. A request on a Delete button is stopped with risky_blocked." width="100%"></p>

## Install and try it (macOS)

You need a [Rust toolchain](https://rustup.rs).

```sh
cargo build --release -p deskhand-cli
./target/release/deskhand doctor        # checks Accessibility and Screen Recording; --fix opens the right pane
./target/release/deskhand tree TextEdit # the element tree, with ids
./target/release/deskhand append TextEdit --role AXTextArea "hello"
```

macOS ties permissions to the program, so copy the binary somewhere stable (for example `~/bin/deskhand`) first, grant Accessibility to the app that launches it (your terminal or your MCP client), and restart that app. The [quick start](docs/quickstart.md) walks through it.

Use it from an MCP client:

```sh
claude mcp add deskhand -- /path/to/deskhand mcp --allow TextEdit,Notes   # policy from flags
claude mcp add deskhand -- /path/to/deskhand mcp --daemon                 # through a daemon: leases and audit log
claude mcp add deskhand -- /path/to/deskhand mcp --compat --allow Notes   # the old deskhand-mcp tool names
```

Read the state, then act on ids from that read, then check:

```
list_apps → read_tree TextEdit → set_value e12 "hello" → read_tree (or pass return_state)
```

## What it can do

55 native tools. The full list, every argument and every annotation is in [docs/tools.md](docs/tools.md) (generated from `tools/list`).

| Area | Tools |
| --- | --- |
| Read | `list_apps`, `read_tree` (`query`, `since` deltas, closed menus collapsed, off-screen rows skipped, OCR for apps with no tree), `find`, `read_text`, `element_at`, `ocr`, `list_windows`, `menu_list`, `watch_events`, `wait_for` |
| Act by element | `press`, `set_value`, `append_text`, `type_text`, `type_secret`, `press_key`, `perform` (select, scroll, show menu...), `menu_action`, `undo`, `run_steps` |
| Apps and windows | `launch_app`, `activate_app`, `quit_app`, `manage_window`, `open_resource` |
| Pointer (app in front) | `click_at`, `hover`, `drag`, `scroll` |
| Pictures | `screenshot`, `zoom`, `ocr` |
| Clipboard (off unless you turn it on) | `clipboard_read`, `clipboard_write` |
| Browser (Chrome extension) | tabs (open, select, close, navigate), `read_tree` and `browser_read` on pages, `browser_fill` and `browser_form_snapshot`, `browser_select_option`, `browser_hover`, `browser_press_key`, `browser_screenshot`, `browser_upload_file`, `browser_handle_dialog`, `browser_page_errors`, `browser_request_credentials` (the person types the password; the model never sees it) |
| Engine | `doctor`, `metrics` |

Around the tools: a **daemon** with sessions, leases and the audit log; **approvals** a person grants (`deskhand approvals`, with a prompt or Touch ID option); **recipes** (saved, parameterised `run_steps`) with schedules and triggers; **plugins** over a small JSON-RPC protocol; **trace, replay and eval** for deterministic reruns; and Python and TypeScript SDKs in [`sdk/`](sdk).

## Platforms

| | desktop apps | web pages (extension) |
| --- | --- | --- |
| macOS | Accessibility API: everything above. Checked on real apps | Chrome checked in a throwaway profile; Firefox and Zen written, not verified |
| Linux | AT-SPI: tree, verified append, press, events, focus detection (CI, GTK3 on X11) | not tested |
| Windows | UI Automation: tree, verified append, press, events, focus detection (a local WinForms run; CI builds it) | installer written, not tested in a browser |

## Numbers

One machine (Apple silicon, macOS 27), 21 December 2026, measured against Munim Computer Use 0.20.1 (the signed release, checksum verified). Method, raw files and what was not measured are in [docs/benchmark.md](docs/benchmark.md).

<p align="center"><img src="docs/assets/compare.svg" alt="Bar charts, deskhand against Munim 0.20.1. Start to initialize: 4.2 ms against 136 ms. Tool list size: 46.6 KB against 106.7 KB. Tools advertised: 55 against 60." width="100%"></p>

| | deskhand (native) | deskhand `--compat` | Munim 0.20.1 |
| --- | --- | --- | --- |
| Tools | 55 | 56 | 60 |
| `tools/list` size | 46,639 B | 70,854 B | 106,668 B |
| Start to `initialize`, median of 7 | 4.2 ms | 3.9 ms | 136 ms |

Live task check on TextEdit and Calculator, 24 tasks scored by an outside oracle (AppleScript, `pbpaste`, pixels), strict background mode, no focus change for either engine: the new engine passed 17, the old Swift server 15. The pointer tools were not part of it. Earlier read and write benchmarks against Munim 0.18.0 are in the benchmark page; they have **not** been re-run against 0.20.1.

## How it compares with Munim Computer Use

[Munim Computer Use](https://github.com/munimtechnologies/munim-computer-use) is the more mature project, with signed releases, three platforms in daily use, and background pointer input. deskhand's edge is trust, verification and size. The honest, row-by-row account is in **[docs/vs-munim.md](docs/vs-munim.md)**. In short:

| | deskhand | Munim 0.20.1 |
| --- | --- | --- |
| Clicks and hovers in an app that is **not** in front | refused (`foreground_required`); no private APIs | yes (SkyLight on macOS) |
| Write read back and checked | every write | not described in its README; in our 0.18.0 runs 5 to 6 of 12 background writes landed |
| Stale element id | re-found by role, title and ancestors, or refused | refused |
| Per-app and per-site rules | allow / deny / ask, with a person's approval (prompt or Touch ID) | allow / ask / block |
| Taint guard, risky-label gate, budgets, hash-chained audit log | yes | not described in its README |
| Several agents on one desktop (daemon, leases) | yes | one process per client |
| Agent pointer overlay, live screenshot, `speak`/`listen`, `run_script`, recording | no (macOS has an activity pill that names the app in use, not a pointer) | yes |
| Browser tools | 20 native (24 in `--compat`) | 28, including network, console, downloads, evaluate |
| Platforms in daily use | macOS | macOS, Windows, Linux |
| Release | build from source | signed, notarized, npm launcher |

## Limits

- **Pointer tools need the app in front.** `click_at`, `hover`, `drag` and pointer `scroll` return `foreground_required` unless the app is frontmost and nothing covers the point. This is deliberate (decision D1 in [docs/roadmap.md](docs/roadmap.md): no private macOS APIs), and it means they do not work on a background app the way the earlier Swift server's did. Everything addressed by element id works in the background, including `scroll` through an area's own scroll bars. `cmd` shortcuts need the app in front too; `menu_action` is the background route.
- **Not yet released.** Version 0.0.1; the signing and notarization pipeline ([docs/releasing.md](docs/releasing.md)) is written and not yet used.
- **Not measured:** task success with a model in the loop, a real tokenizer, apps other than Finder, TextEdit and Calculator, Windows and Linux timings, and the browser tools against a real signed-in browser.

## Layout

<p align="center"><img src="docs/assets/architecture.svg" alt="MCP clients, SDKs and the CLI reach the mcp server or the daemon; both run the same engine, which calls the macOS, Linux, Windows or browser backend." width="100%"></p>

| Crate | Role |
| --- | --- |
| `crates/core` | types, the `Platform` trait, `Policy`, `Engine` (policy, approvals, timing, focus-steal detection, metrics), an in-memory `FakePlatform` for tests |
| `crates/platform-macos`, `platform-linux`, `platform-windows` | Accessibility (AX), AT-SPI and UI Automation backends |
| `crates/rpc` | JSON-RPC over a private local socket: server and client |
| `crates/mcp` | the MCP server: native tools, and `--compat` for the old tool names |
| `crates/browser`, `extension/` | the browser bridge and the Chrome/Firefox extension |
| `crates/trace`, `crates/eval` | trace format, recorder and replayer; the deterministic task suite |
| `crates/plugins`, `plugin-sdk`, `plugin-workflows`, `plugin-watchers` | plugin host, SDK and the two built-in plugins |
| `crates/recipes`, `recipes/` | recipes and the built-in ones |
| `crates/cli` | the `deskhand` command |
| `sdk/python`, `sdk/typescript`, `npm/` | client SDKs and the planned npm launcher |

## Documentation

| Start here | |
| --- | --- |
| [Quick start](docs/quickstart.md) | build, permissions, first read and act |
| [Tool reference](docs/tools.md) | every tool, argument and annotation |
| [Trust and safety](docs/trust.md) | policy, approvals, taint guard, the stop key, what is and is not a boundary |
| [Compared with Munim](docs/vs-munim.md) | the full comparison |
| [Benchmarks](docs/benchmark.md) · [Parity](docs/parity.md) | numbers and a tool-by-tool table against Munim |
| [Migrating from deskhand-mcp](docs/migrating-from-deskhand-mcp.md) | the `--compat` mode |
| [Focus](docs/focus.md) · [Replay](docs/replay.md) · [Recipes](docs/recipes.md) · [Plugins](docs/plugins.md) · [Eval](docs/eval.md) | the rest of the engine |
| [Roadmap](docs/roadmap.md) · [PLAN](PLAN.md) · [CHANGELOG](CHANGELOG.md) · [Versioning](docs/versioning.md) | where it is going and what changed |

## Credits

deskhand is a separate project with its own design and its own code. The product space and several platform behaviours were learned by reading [munim-computer-use](https://github.com/munimtechnologies/munim-computer-use) by Munim Technologies (Apache-2.0), its fork `deskhand-mcp`, and, through them, ideas credited there to `arc-cua` (MIT). **No code from any of them is included.** If any is ever added, it keeps its licence and NOTICE, changed files are marked, and it is named in the file header and in [NOTICE](NOTICE). The rules are in [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
