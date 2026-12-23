# Continuing deskhand on Windows

> **Status (2026-12-16): this work has been done.** The Windows backend, the `AF_UNIX` daemon socket with ACLs and the Windows CI jobs are in `main`. What was proven, what was not, and the decisions that are now load-bearing are in [WINDOWS-handback.md](WINDOWS-handback.md). The text below is the original plan; where it says something "does not compile on Windows yet", that is no longer true.

Handoff for whoever picks up the Windows (UI Automation) work. Written on 2026-12-16 from a Mac, where none of the Windows code could be run or tested, so everything below about Windows was a plan, not a result when it was written.

## Start here: `main` is old

`main` only has milestone M1 and plan v2. All later work is in two open pull requests and is **not merged**:

| PR | Branch | Contents |
|---|---|---|
| #1 | `m7-linux-atspi` | M1.5 to M7: CLI, daemon, sessions/leases/audit, events, trace/eval, MCP, browser bridge, plugins, self-heal, watchers, Linux backend |
| #2 | `m7b-linux-events` | Linux change events and active-window detection (stacked on #1) |

Do your work on a branch cut from `m7b-linux-events` (or from `main` once the PRs are merged):

```
git clone https://github.com/all3n2601/deskhand
cd deskhand
git checkout m7b-linux-events
git checkout -b m8-windows-uia
```

Read `PLAN.md` (its "Status" section is honest about what is and is not done), `README.md`, and `docs/manual-tests.md` (the evidence log; it shows how each claim was checked).

## Goal

A Windows backend that implements the same `Platform` trait as macOS and Linux, so every surface (CLI, daemon, MCP, plugins, eval) works on Windows without changes to the kernel. The bar is the one Linux met:

1. unit tests against an in-memory tree on any OS,
2. a CI job on `windows-latest` that drives a **real** app through the **real** `deskhand` CLI and daemon,
3. the evidence and the caveats written into `docs/manual-tests.md`.

## What a backend must provide

The trait lives in `crates/core/src/lib.rs`:

- `tree(app) -> Node`: element tree. Roles use the shared AX-style vocabulary (`AXButton`, `AXTextField`, ...). Ids are positional paths (`0.1.2`).
- `act(app, Action)`: `Click(id)` and `AppendText(id, text)`. Append must be **verified by reading the value back** and return `VerifyFailed` if it did not stick. Click is reported unverified unless a read-back exists.
- `frontmost() -> Option<String>`: used for focus-steal detection (`None` means blind, and `doctor` says so).
- `subscribe(app, sink) -> Subscription`: change events pushed from the backend's thread. Dropping the `Subscription` must really stop delivery and free the thread.
- `diagnostics()`: checks shown by `deskhand doctor`.

Rules every backend has kept (and tests enforce):

- **App names match exactly**, as plain strings. Never regex or substring. A prefix like `Fin.er` must not reach `Finder`.
- **Passwords are never read or written.** The tree gives them no value; append refuses them; events carry no text for them.
- **Hidden elements are invisible** (off-screen, collapsed). Ids still count them by position so ids stay stable.
- **One visibility/text rule for tree and events** (see `visible()` and `readable_text()` in `crates/platform-linux/src/model.rs`). An event must never say more than a read would.
- Cap depth and node count (the Linux backend uses depth 8 and 2000 nodes).
- Background first: do not steal focus to act. Report it if it happened (`focus_steals`). A watcher reads the foreground window for 1.5 s after each action and hands the front back with `SetForegroundWindow` only (which the foreground lock often refuses, and nothing else is tried): see [focus.md](focus.md#windows-and-linux-r52).

## Suggested design: copy the Linux split

`crates/platform-linux` is the template:

- `roles.rs`: map the platform's role names/ids to the shared roles. Pure, unit-tested.
- `model.rs`: an `A11y`-style trait (the questions you ask the accessibility tree) plus tree walking, id resolution, click, verified append, event translation, `frontmost`. Written against the trait, tested with an in-memory mock, no OS needed.
- `bus.rs`: the thin real transport. On Windows this is UI Automation through the `windows` crate (`IUIAutomation`, `IUIAutomationElement`, `ValuePattern`, `InvokePattern`, `TextPattern`, `IUIAutomationEventHandler`/property-changed handlers).

Create `crates/platform-windows` the same way and gate the transport with `#[cfg(windows)]` so the model and its tests still run on macOS and Linux.

UIA notes to check against current docs before relying on them:

- Click: prefer `InvokePattern`; fall back to `TogglePattern`/`SelectionItemPattern` for checkboxes and radios. Do not synthesize mouse input; that moves the user's cursor.
- Append: `ValuePattern.SetValue` replaces the whole value, so read the current value, set `before + text`, read back, compare. Prefer `TextPattern` insertion only if you can verify it.
- Passwords: `IsPassword` property on the element.
- Hidden: `IsOffscreen` property; some toolkits report nothing, so keep the element when the property is unavailable (same as Linux).
- Active window: `GetForegroundWindow` plus the process name is simpler and more reliable than walking UIA for focus. Compare the foreground window's process to the app name.
- App lookup: match the process name (without `.exe`) or the top-level window's process exactly. Decide and document which names `list`/`doctor` show.
- COM: initialize per thread (`CoInitializeEx`), and keep UIA calls off the event-handler thread where possible.
- Event handlers must be removed on unsubscribe, and the thread must end (the Linux version had a leaked-thread bug that CI now checks by counting daemon threads; do the equivalent).

## Things that do not compile or work on Windows yet

These use Unix-only APIs today. Fixing them is a prerequisite for `cargo test --workspace` on Windows, and should probably be its own first PR:

| Area | Where | Problem |
|---|---|---|
| Daemon transport | `crates/rpc/src/{server,client}.rs`, `crates/rpc/src/lib.rs` (`#[cfg(unix)]`) | `UnixListener`/`UnixStream` and `0600` socket permissions. Windows 10+ supports `AF_UNIX`, but `std::os::unix` is not available; options are the `uds_windows` crate or named pipes. File permissions become ACLs: restrict the socket/pipe to the current user and test that another user cannot connect. |
| CLI daemon | `crates/cli/src/main.rs` (`finish`, `UnixListener`) | Same listener type. |
| Browser bridge | `crates/browser/src/{bridge,host,install}.rs` | Unix sockets, `PermissionsExt`, and the native-messaging install. On Windows, Chrome finds native hosts through the **registry** (`HKCU\Software\Google\Chrome\NativeMessagingHosts\<name>` pointing at the manifest), not a folder. The host binary must also be run outside protected folders (on macOS it is copied to a per-user dir because of privacy rules; check whether Windows needs anything similar). |
| Audit log | `crates/rpc/src/filelog.rs` | Opens with mode `0600`; needs an ACL equivalent. The daemon refuses to start without a working audit log, keep that. |
| Plugins | `crates/plugins/`, `crates/plugin-sdk/` | Spawning with a near-empty environment: Windows needs a few variables (`SystemRoot`, `PATH`) to start processes at all. Retry logic for "text file busy" is Linux-specific. The example plugin is Python; decide how plugins are launched (`.exe`, `python`). |
| Paths and names | `crates/cli`, `crates/browser/src/install.rs` | `~/Library/...` and `$HOME` assumptions. Use per-user data dirs. |
| macOS-only helpers | `crates/platform-macos` | `ps`/`lsappinfo` live only there; do not copy them. |

`crates/core`, `trace`, `eval`, `mcp`, `plugin-workflows`, `plugin-watchers` are expected to be portable (they ran on both macOS and Ubuntu in CI). Confirm on a Windows runner rather than assuming.

## CI plan

1. Add `windows-latest` to the `test` matrix in `.github/workflows/ci.yml` once the Unix-only pieces above are fixed or gated.
2. Add a `windows-uia` job modelled on `linux-atspi` (`ci/linux-atspi-test.sh`, `ci/linux/fixture.py`):
   - Start a small real app with a name field, a password field, a multi-line text box, a label, a Save button, and a never-shown control. A PowerShell + WinForms script is dependency-free; a Python Tk/Qt fixture also works.
   - Drive it with `target\debug\deskhand.exe`: tree roles, verified append (single and multi-line), press, password never read or written, hidden control absent, unknown app `not_found`, policy blocks a denied app, daemon path writes an audit log that never records the typed text.
   - Events: run `deskhand watch --json` while a field is edited; expect a `value_changed` event with the field's tree id and new text.
   - Focus: the fixture window should be reported as active.
   - Leak check: run `watch` repeatedly against a daemon and compare its thread count before and after.
   - Print the toolkit's own control types/names in the log. On Linux the first run failed because GTK called buttons `button`, not `push button`; seeing real names in CI is how that was found.
3. Expect to iterate on CI: GitHub's Windows runners may run in a non-interactive session where windows and focus behave differently. Record what you actually observed.

## Suggested order of work

1. **Portability PR:** make `rpc`, `cli`, audit log and plugins build and pass tests on Windows (named pipes or `AF_UNIX`, ACLs, env, paths). Add Windows to the CI test matrix. Nothing UIA yet.
2. **UIA model + mock tests** in `crates/platform-windows` (roles, tree, ids, append, click, password/hidden rules, events, frontmost). Runs on any OS.
3. **UIA transport** with the `windows` crate, behind `#[cfg(windows)]`; the CLI picks it on Windows (see `Desktop` / `desktop()` in `crates/cli/src/main.rs`).
4. **`windows-uia` CI job** and the evidence entry in `docs/manual-tests.md`.
5. **Browser bridge on Windows** (registry install, pipe/socket host), then run the page-agent tests in `extension/test/`.
6. Update the platform table in `README.md` and the status in `PLAN.md`. Say what was tested, on what, and what was not.

## Working rules this project follows

- Report results honestly. If something was not run, say so. Do not claim a platform works from unit tests with a mock.
- Prove a new guard bites: break it on purpose, watch the test fail, then fix it back.
- Run any test that can hang under a hard timeout.
- Policy and passwords fail closed. Plugin permissions gate the API; they are not an OS sandbox, and the docs must keep saying so.
- Reading another project's code is allowed under its license; keep `LICENSE`/`NOTICE` and credit it.

## Open items elsewhere (not Windows-specific)

Munim benchmark comparison (M3.5), `deskhand-mcp` migration shim, Hermes plugin, a real OCR/vision provider, workflow scheduling, Firefox/Zen testing, tab switching and iframes in the browser bridge, Linux on Wayland ([wayland.md](wayland.md)) / Qt / GTK4 / Electron. See `PLAN.md`.
