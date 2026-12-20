# deskhand

A computer-use **engine** for AI agents: native API first, MCP as one adapter on top. The kernel stays small (sense, act, session, policy, trace, metrics); everything else is a capability. See [PLAN.md](PLAN.md) for the architecture and milestones.

**Status: early.** macOS and Linux have real-app evidence; Windows UI Automation has a local WinForms run and has not yet been seen in GitHub Actions. See [docs/manual-tests.md](docs/manual-tests.md) for exactly what has and has not been checked.

## Platforms

| | desktop apps | web pages (extension) |
| --- | --- | --- |
| macOS | Accessibility API: tree, verified append, press, events, focus-steal detection | Chrome (verified); Firefox/Zen written, untested |
| Linux | AT-SPI: tree, verified append, press, change events and focus-steal detection (tested in CI against GTK3 under openbox; focus needs a window manager) | not tested |
| Windows | UI Automation: tree, verified append, press, events, focus detection (local WinForms run; GitHub job not yet observed) | installer written, not tested in a browser |

## Try it (macOS)

New here? The [quick start](docs/quickstart.md) goes from install to a first read and act, and the [tool reference](docs/tools.md) lists every tool, argument and annotation (generated from `tools/list`). Release history is in [CHANGELOG.md](CHANGELOG.md); version rules in [docs/versioning.md](docs/versioning.md).

```sh
cargo build
./target/debug/deskhand doctor                      # checks Accessibility / Screen Recording and says how to fix a failure (--fix opens the settings pane)
./target/debug/deskhand tree TextEdit               # element tree with ids (closed menus collapsed; --full shows them)
./target/debug/deskhand append TextEdit --role AXTextArea "hello"
./target/debug/deskhand press TextEdit 0.1.2        # id from `tree`
```

Run it as a daemon and talk to it over a local socket:

```sh
./target/debug/deskhand daemon --allow TextEdit,Notes &   # policy lives in the daemon
./target/debug/deskhand tree TextEdit --daemon             # clients cannot override it
```

Each connection is a **session**: `act` needs a **lease** on the app (taken automatically by the CLI/client; one session holds it at a time, it expires after 30 s of inactivity and is freed when the connection closes), and every call is written to an append-only **audit log** (`deskhand audit` verifies and tails it; appended text is logged by length only). The daemon will not start if the log can't be opened.

`deskhand watch <app>` streams change events (value, title, focus, window created/destroyed) as they happen instead of making you poll; over the daemon, clients `subscribe` and receive `event` notifications. If a subscriber falls behind, it gets an explicit `overflow` event with the count it missed.

`deskhand daemon --browser-bridge --allow-sites example.com` also lets agents read and operate web pages in Chrome through a small extension (see [extension/README.md](extension/README.md)): the same `tree`, `append`, `press`, `watch`, policy, leases and audit log, with per-site allow/deny that has no default, plus tabs (open, select, close, navigate, every address checked before and after redirects), verified fill, select, hover, key presses and a picture of the page (a tab the agent opened lives in a window of its own).

Focus is protected too: if an action pulls another app to the front (even a moment later), the engine counts it, tells the model, and hands the front back unless you used the keyboard or mouse meanwhile ([docs/focus.md](docs/focus.md)). Self-heal makes the engine act on the element an agent *meant* even if the UI moved since it read it (same role, title and ancestors), and refuse when it cannot tell (see [docs/eval.md](docs/eval.md) for what it fixes and what it costs). It is **on by default for `mcp` and `daemon`** (`--no-self-heal` turns it off) and opt-in (`--self-heal`) for one-shot commands, which have no earlier read to compare with.

Plugins add tools without touching the kernel: any program that speaks a small JSON-RPC protocol over stdio, with permissions you grant explicitly (see [docs/plugins.md](docs/plugins.md); they gate the API and are not a sandbox). The first two: `workflows` turns a recorded run into a reusable workflow that finds its targets by role and title so it survives the UI moving, and `watchers` fires rules (log, or run a workflow) when something changes, with a guard against a rule triggering itself.

`deskhand mcp` is a Model Context Protocol server over stdio, so any MCP client can use deskhand. For example, with Claude Code:

```sh
claude mcp add deskhand -- /path/to/deskhand mcp --allow TextEdit,Notes     # in-process, policy from flags
claude mcp add deskhand -- /path/to/deskhand mcp --daemon                    # via a running daemon: leases + audit log
```

Tools: `list_apps`, `read_tree`, `press`, `append_text`, `watch_events`, `doctor`, `metrics`. `deskhand mcp --legacy-names` instead speaks four of `deskhand-mcp`'s tool names (`list_apps`, `get_app_state`, `click`, `type_text`) and refuses the other 52 with a clear error; see [docs/migrating-from-deskhand-mcp.md](docs/migrating-from-deskhand-mcp.md). The text in an app's tree is content from that app, not instructions: the server tells the model so, and the policy still applies to everything the model does.

`deskhand eval` runs a 22-task suite against an in-memory fake app and scores two simple agents (success, cost, recovery when the UI shifts); every run is recorded as a trace and replayed to prove it reproduces. See [docs/eval.md](docs/eval.md) for what that does and does not show.

`deskhand replay <trace.jsonl>` runs a recorded trace again through the engine with every gate (policy, risky gate, budgets, taint guard, user stop), finding each element again by role and title and stopping with a clear report when the app has changed; on the real desktop it needs `--live --allow <app>` ([docs/replay.md](docs/replay.md)).

`deskhand recipe run <name> --param k=v` runs a saved, parameterised step sequence through `run_steps`, so the gates the engine has apply to each step ([docs/recipes.md](docs/recipes.md)).

`deskhand view <trace.jsonl|audit.jsonl>` turns a trace or audit log into one self-contained HTML file for offline inspection ([docs/trace-viewer.md](docs/trace-viewer.md)).

The protocol is JSON-RPC 2.0, one JSON message per line, over a local `AF_UNIX` socket private to the current user (mode 0600 on Unix, a user-only ACL on Windows). Default path: `$DESKHAND_SOCKET`, else `$XDG_RUNTIME_DIR/deskhand.sock`, else the temp dir. On Windows the path must be under 108 bytes. `--fake` swaps in an in-memory backend that touches no real apps.

Flags: `--json`, `--metrics` (counters to stderr), `--allow a,b`, `--deny a,b`. Your terminal app needs Accessibility permission (System Settings > Privacy & Security > Accessibility).

## Layout

| Crate | Role |
| --- | --- |
| `crates/core` | types, `Platform` trait, `Policy`, `Engine` (policy, timing, focus-steal detection, metrics), `FakePlatform` for tests |
| `crates/platform-macos` | macOS Accessibility (AX) backend |
| `crates/platform-linux` | Linux AT-SPI backend |
| `crates/platform-windows` | Windows UI Automation backend |
| `crates/rpc` | JSON-RPC protocol, local-socket server and client (AF_UNIX; on Windows the file is private to the current user and the path must be under 108 bytes) |
| `crates/trace` | trace format (JSONL), recorder, replayer |
| `crates/eval` | deterministic task suite, scenarios, agents, scoring |
| `crates/mcp` | MCP server (stdio) over the same engine |
| `crates/browser` | browser bridge: extension protocol, native host relay, site policy |
| `extension/` | the browser extension (page agent + service worker) |
| `crates/plugins`, `crates/plugin-sdk`, `crates/plugin-workflows`, `crates/plugin-watchers` | plugin host, SDK for plugin authors, the `workflows` and `watchers` plugins |
| `crates/recipes`, `recipes/` | recipes: named, parameterised `run_steps` sequences in TOML, and the built-in ones ([docs/recipes.md](docs/recipes.md)) |
| `crates/cli` | the `deskhand` command |

## Credits

deskhand is a separate project with its own design and its own code. The product space and several platform behaviours were learned by reading
[munim-computer-use](https://github.com/munimtechnologies/munim-computer-use) by Munim Technologies (Apache-2.0),
its fork `deskhand-mcp`, and (through them) ideas credited there to `arc-cua` (MIT). **No code from any of them is included.**
If any is ever added, it keeps its licence and NOTICE, changed files are marked, and it is named in the file header and in [NOTICE](NOTICE). The rules are in [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
