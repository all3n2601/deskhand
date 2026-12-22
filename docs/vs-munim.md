# deskhand compared with Munim Computer Use

Written 21 December 2026 against **Munim Computer Use 0.20.1** (released 19 December 2026) and deskhand at version 0.0.1 on `main`. deskhand began as a study of Munim, and the Swift `deskhand-mcp` is a fork of it ([NOTICE](../NOTICE)); no code is shared. This page is for someone choosing between them, so it says where deskhand is behind first.

Sources: Munim's own README and release for what it claims; our own measurements for everything marked *measured*. Where a claim about Munim is "not described", that means its README does not mention it, not that it is absent.

<p align="center"><img src="assets/compare.svg" alt="deskhand against Munim 0.20.1: start-up 4.2 ms against 136 ms, tool list 46.6 KB against 106.7 KB, 55 tools against 60." width="100%"></p>

## The short version

**Munim is the more complete and more mature product today.** It has signed, notarized releases and an npm launcher; it is used on macOS, Windows and Linux; it can click, hover, scroll and type into an app that is behind another window; it draws an agent pointer; it has 60 tools, including network, console, downloads, JavaScript evaluation, a scripting tool, recording, speech and a live screen capture.

**deskhand is the more controlled and more checkable one, and the smaller.** Every write is read back. Every call passes a policy and approval layer the model cannot change, and lands in a hash-chained audit log. Several agents can share one desktop through a daemon with leases. It starts in 4 ms against 136 ms and advertises 55 tools in 47 KB against 60 in 107 KB. It does this without any private macOS API, which is also why it cannot yet work the pointer on a background app.

Pick Munim if you want the most capable agent on your own machine today and you are comfortable with what it can do in the background. Pick deskhand if a person has to be able to say what an agent may touch, approve the risky parts, and audit afterwards, or if you want the smallest, fastest tool surface. Neither has a task-success benchmark with a model in the loop; the claims below are about the tools, not about how well an agent uses them.

## Measured on 21 December 2026

One MacBook (Apple silicon, macOS 27.2.1). Munim is the signed 0.20.1 macOS binary (SHA-256 matched `SHA256SUMS.txt`; valid Developer ID signature). deskhand is `main` built with `cargo build --release`. Each server was started 7 times as a stdio process; the table gives the median time to answer `initialize`, and the size of the `tools/list` array as compact JSON (tokens are roughly bytes / 4; no tokenizer was run). Nothing in this table touched an app.

| | deskhand native | deskhand `--compat` | Munim 0.20.1 |
| --- | --- | --- | --- |
| Tools advertised | 55 | 56 | 60 |
| `tools/list` size | 46,639 B | 70,854 B | 106,668 B |
| Start to `initialize` (median, min) | 4.2 ms (4.0) | 3.9 ms (3.3) | 136 ms (130) |

`--compat` is larger than native because it reproduces the old Swift server's 56 schemas exactly.

### Read and write speed: older numbers, not re-run

The read and write timings in [benchmark.md](benchmark.md) were taken against Munim **0.18.0**. Munim's own README reports faster reads for 0.20.0 (Finder 0.05 to 0.16 s from 100 to 20,000 files) than the 0.18.0 figures we measured, and I did not re-run our harness against 0.20.1. Treat the 0.18.0 results as history: on that version deskhand read a Finder window 15% to 26% faster at every size tried, and wrote 12 of 12 verified in about 44 ms where Munim's background write landed in 5 or 6 of 12 (its time was lower only because most writes did not land). Whether that holds against 0.20.1 is unknown.

### Live tasks: deskhand and the old Swift server, not Munim

24 tasks on TextEdit and Calculator, each scored against something outside the engine (AppleScript, `pbpaste`, whether the window's pixels changed), strict background mode, with the frontmost app compared before and after each task. Result: the new engine passed 17 and the old Swift server 15; neither changed focus; the new engine averaged 447 ms a call against 624 ms. This suite was **not** run against Munim, and it did not include the pointer tools. Munim's 0.20.x agent pointer and background input are exactly what it would test, so run it before drawing a conclusion about them.

## Capability by area

✅ yes · ◐ partly · ❌ no. "Munim" is what its README and tool list say.

### Reading

| | deskhand | Munim |
| --- | --- | --- |
| Accessibility tree with element ids | ✅ `read_tree` (compact; `query`; closed menus collapsed; off-screen rows skipped) | ✅ `get_app_state` |
| Changes only (delta) | ✅ `since`, `state_mode: delta` | not described |
| Dialog-first scoping | ❌ not yet | ✅ |
| Electron and Chromium apps | ◐ whatever the app exposes | ✅ asks the app to build its tree |
| OCR when the tree is empty | ✅ Apple Vision (macOS) | ✅ Apple Vision, Windows OCR |
| Screenshot of a window | ✅ one app's window, never a whole display | ✅ window or display |
| Display capture, live capture | ❌ (a blocked app can never appear in a picture) | ✅ live capture, about 1 ms a frame on macOS |
| `zoom`, `list_windows`, `list_displays` | ✅ (`list_displays` only under `--compat`) | ✅ |
| Wait for a condition | ✅ `wait_for`, `settle`, `expect` | ✅ `wait_for` |

### Acting

| | deskhand | Munim |
| --- | --- | --- |
| Press, set value, type, keys, menus by element | ✅ all verified by read-back where the app allows | ✅ |
| Write verified by reading it back | ✅ every write; says `NOT verified` when it cannot | not described |
| Stale id | ✅ re-found or refused (self-heal on by default) | ✅ refused |
| Scroll an area | ✅ by element through its scroll bars, in the background | ✅ |
| Click, hover, drag, scroll at a point | ◐ **only with the app in front** and nothing covering the point | ✅ **in the background** (events addressed to the window with SkyLight on macOS; Windows and Linux differ, see its README) |
| `cmd` shortcuts in a background app | ❌ (use `menu_action`) | ✅ run through the menu bar |
| Agent pointer overlay | ❌ | ✅ lavender pointer, `point_at` with captions |
| Window management | ✅ `list_windows`, `manage_window` | ✅ `list_windows`, `set_window` |
| Quit and launch | ✅ | ✅ |
| Clipboard | ✅ off unless started with `--clipboard` | ✅ |
| Several steps in one call | ✅ `run_steps` (20, all checked first) | ✅ `run_steps` |
| Scripting | ❌ | ✅ `run_script` (sandboxed JavaScript) |
| Recording | ◐ traces and recipes: record, replay and view a run | ✅ `start_recording`, `stop_recording` |
| Speech | ❌ | ✅ `speak`, `listen` |
| Undo of a value change | ✅ `undo` | not described |
| Activity indicator for the person | ◐ macOS only: a pill saying which app is in use ([trust.md](trust.md)); no pointer, no captions | ✅ pointer overlay |

### Browser

Both run through a Chrome extension in your signed-in browser. Munim has 28 browser tools, deskhand 20 native and 24 under `--compat`.

| | deskhand | Munim |
| --- | --- | --- |
| Tabs, navigate, read, snapshot, fill, select, hover, press key, screenshot, dialogs, upload, page errors | ✅ | ✅ |
| Verified form fill; same-origin frames; forms with secrets hidden | ✅ `browser_form_snapshot`, `browser_frames` | ◐ frames listed in snapshots |
| Password entry the model never sees | ✅ `browser_request_credentials` | ✅ same name |
| Network, console, downloads, JavaScript evaluate, browser scroll and drag | ❌ | ✅ (`evaluate` is off unless the user turns it on) |
| Needs Chrome's `debugger` permission | only for press key, dialogs, page errors and upload, and only when the person flips a switch (off by default) | not described |
| Firefox and Zen | written, not verified | not described |
| Run against a real signed-in browser by us | ❌ only a throwaway Chrome for Testing profile | n/a |

### Safety, policy and audit

This is where deskhand spends its effort, and where Munim describes less.

| | deskhand | Munim |
| --- | --- | --- |
| Allow / deny lists for apps and sites | ✅ (`--allow`, `--deny`, `--policy-file`) | ✅ `policy.json` |
| `ask`: a person approves | ✅ prompt, Touch ID or password, or `deskhand approvals`; approval is for that action only | ✅ once per agent task |
| Foreground rule | ✅ refuses pointer and `cmd` use unless the app is in front | ✅ `foreground: allow\|ask\|block` |
| Stop by pressing Escape twice | ✅ | ✅ |
| Risky-label gate (Send, Delete, Buy...) | ✅ `--risky deny\|ask` | not described |
| Taint guard against injected instructions in app text | ✅ `--taint-guard` | not described |
| Per-minute budgets | ✅ | not described |
| Secrets that never reach the model | ✅ `type_secret`, keychain or a 0600 vault | ✅ `browser_request_credentials` |
| Audit log | ✅ append-only, hash-chained, `deskhand audit --verify` | not described |
| Sessions and leases for several agents | ✅ daemon | ◐ several processes share one extension |
| Dry run of an action | ✅ `dry_run` | not described |
| A guarantee about your input | no pointer or keyboard stream is ever posted for the agent | "the server never moves your pointer" (macOS) |

Both are guard rails for an agent that follows its instructions. Neither is a sandbox, and each says so.

### Platforms, packaging and maturity

| | deskhand | Munim |
| --- | --- | --- |
| macOS | ✅ live-checked | ✅ |
| Windows | ◐ UI Automation, one local WinForms run | ✅ release binary, benchmarked on Windows 11 |
| Linux | ◐ AT-SPI, GTK3 on X11 in CI | ✅ release binary, Thunar |
| Release | ❌ version 0.0.1, build from source | ✅ signed and notarized, npm launcher, `server.json` |
| Clients it names | any MCP client; checked by hand with Claude Code | Claude Code, Codex, Cursor, MT Code |
| MCP revisions | 2026-07-28 and three earlier ones, stdio | 2026-07-28 and earlier ones, stdio |
| Embeddable | ◐ Python and TypeScript SDKs, a daemon socket | ✅ documented embedding profile |
| Language | Rust | Swift on macOS, Rust on Windows and Linux |
| Maturity | early, version 0.0.1 | the engine of a company's product (MT Code), many releases |

## Where each is ahead, in one place

**Munim is ahead on:** background pointer input; the agent pointer overlay; live screen capture and display capture; dialog-first reads and Electron support; browser network, console, downloads, evaluate, scroll and drag; scripting; recording; speech; Windows and Linux; signed releases and the npm launcher; and breadth of clients tried.

**deskhand is ahead on:** read-back verification of every write; the approval, taint, risky and budget layers; the hash-chained audit log; multi-agent sessions and leases; start-up time and tool-list size; replay, eval, recipes, schedules and plugins; the `--compat` mode that serves the earlier 56-tool server; and not relying on private macOS APIs.

## Why deskhand cannot click a background app yet

The old Swift server and Munim deliver pointer input to a window that is not in front by posting events through a private macOS interface. deskhand decided against private interfaces ([roadmap](roadmap.md), decision D1), so its pointer code uses only the public `CGEventPostToPid`, and the engine refuses unless the app is in front and nothing covers the point. The code comment says plainly that none of this has been tried live. The options, none yet chosen:

1. Measure whether public background clicks and scrolls work on real apps. Cheap, and may close most of the gap.
2. Add an opt-in `foreground: allow | ask | block` rule like Munim's, so a person can choose to let an agent bring an app forward.
3. Reopen D1 and offer private delivery behind a flag.

Until one is done, any agent task that needs a click on a coordinate in a background window is better served by Munim.

## What was not done

No task-success benchmark with a model in the loop on either server. No tokenizer. No run of Munim on our 24-task suite, and none of our pointer tools live. Reads and writes were not re-benchmarked against 0.20.1. Nothing was run on Windows or Linux. Munim's numbers for versions after 0.18.0 are its own README's, unchecked by us.

## Reproduce

```sh
cargo build --release -p deskhand-cli
gh release download v0.20.1 --repo munimtechnologies/munim-computer-use -p 'munim-computer-use-macos-universal.zip' -p SHA256SUMS.txt
shasum -a 256 -c SHA256SUMS.txt --ignore-missing     # check before running it
ditto -x -k munim-computer-use-macos-universal.zip munim && ./munim/munim-computer-use   # speaks MCP on stdio
python3 bench/bench2.py --munim ./munim/munim-computer-use --mcp <old deskhand-mcp binary> --ours ./target/release/deskhand   # reads and writes, Finder and TextEdit
```

`bench/bench2.py` opens Finder windows (without activating them) and writes into a scratch TextEdit document, so close your own Finder windows first and expect it to touch those two apps.
