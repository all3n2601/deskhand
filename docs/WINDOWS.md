# Windows UI Automation: handoff back

Written on 2026-12-16 from Windows 11 Pro 10.0.26300, rustc 1.100.1, after doing the work described in `docs/WINDOWS.md` on `main` (commit `d18b36d`). This branch does not contain that file: `m8-windows-uia` is cut from `m7b-linux-events` at `542ac94`, and `main` is still the old M1 line. Nothing here is merged. Since this was written, the `windows-latest` test job and the `windows-uia` job have both run on GitHub Actions and passed (see "Follow-up" below).

## Where to look

| What | Where |
|---|---|
| Backend | `crates/platform-windows` (`roles.rs`, `model.rs`, `bus.rs`) |
| Daemon socket, ACLs | `crates/rpc/src/transport.rs` |
| CLI picks the backend | `Desktop` / `desktop()` in `crates/cli/src/main.rs` |
| Real-app script | `ci/windows-uia-test.ps1`, fixture `ci/windows/fixture.cs` |
| CI | `.github/workflows/ci.yml`: `windows-latest` is in the `test` matrix, plus a `windows-uia` job |
| Evidence | `docs/manual-tests.md` (section M8), platform row in `README.md`, status in `PLAN.md` |

## What passed on this machine

`cargo test --workspace --offline` passed.

`powershell -NoProfile -ExecutionPolicy Bypass -File ci\windows-uia-test.ps1` printed **ALL WINDOWS CHECKS PASSED** against a real WinForms `deskhand-fixture.exe` driven by `target\debug\deskhand.exe`:

- Tree roles: Name `AXTextField`, Password `AXTextField` with no value, Notes `AXTextArea`, label `AXStaticText`, Save `AXButton`. The hidden Ghost button was absent. `hunter2` never appeared in our tree.
- Verified append into the single-line field and the multiline field. Pressing Save was not read back and the label became `clicked`.
- Password append returned `unsupported`. Unknown app was `not_found`. `--deny` was `policy_blocked`.
- `doctor` named the foreground process. The first append reported **FOCUS STOLEN** (the window had been Cursor's); afterwards the fixture was the active window.
- `watch --json` printed `value_changed` for id `0.0` with value `AdaZed`. The same event was printed twice. A `focus_changed` for that id arrived first as `AXGroup`, then as `AXTextField`.
- Through the daemon: notes append verified, six extra watches left the daemon at 12 threads, audit log had the request and not the typed text.

The .NET Framework UI Automation client, dumped in the same script, called those controls `Pane` and exposed `hunter2` as a name. Our walker uses `IUIAutomationElement::CurrentControlType` and did not.

## Decisions that are now load-bearing

- **Socket is `AF_UNIX`, not a named pipe.** `crates/rpc/src/transport.rs` uses `windows-sys`. The socket file's DACL names only the current user (`PROTECTED_DACL`). A test replaces that DACL with `BUILTIN\Guests` and the connect fails, so Windows really does enforce the ACL. Paths must be under 108 bytes (`sun_path`). Dropping a listener does not unlink the file; a stale socket is detected by reparse tag `IO_REPARSE_TAG_AF_UNIX` (`0x80000023`) and replaced.
- **`try_clone` duplicates the socket** (`WSADuplicateSocketW` + `WSASocketW`). Sharing one `SOCKET` deadlocks the browser relay: a blocking recv on a handle blocks send on that same handle. `connect` must `mem::forget` the temporary owner or `Drop` closes the live socket.
- **`shutdown` does not wake a recv that has already completed once.** `read` polls `WSAPoll` (50 ms) and a `closed` flag; once closed, a nonblocking recv that would block is treated as EOF. That is what lets `Client` drop and the relay finish. Do not remove the poll loop.
- **`pair()` overlaps connect and accept.** A Windows `AF_UNIX` connect blocks until accept. The listener is nonblocking, connect runs on another thread, accept is polled with a 2 second timeout, then both ends go back to blocking.
- **App names are the process image without `.exe`**, exact match (`notepad`, not `notepad.exe`). `doctor` lists those names.
- **Click** is Invoke, then Toggle, then SelectionItem. No mouse input. **Append** reads `ValuePattern`, `SetValue(before + text)` (SetValue replaces), reads back, and returns `VerifyFailed` if it did not stick. Passwords are `CurrentIsPassword`. Hidden is `CurrentIsOffscreen == true`; an error or `None` keeps the element. Multiline is a Document control, or an Edit whose window style has `ES_MULTILINE`.
- **WinForms does not raise UI Automation property-changed events.** Confirmed with the managed API as well (zero hits). The watch thread is an STA (`COINIT_APARTMENTTHREADED`) with a message pump, creates its own `CUIAutomation` (the interface is not `Send`), installs UIA handlers for WPF/WinUI, and also sets a WinEvent hook from `EVENT_OBJECT_CREATE` through `EVENT_OBJECT_VALUECHANGE`, filtered to the app's pid. `window_close` is emitted with an empty id. Duplicates are acceptable when both sources fire.
- **Signal ready before the pump.** `WatchStart::run` sends on the ready channel immediately after `SetWinEventHook`. Sending after the pump deadlocks: the caller is blocked on that channel in order to set the stop flag, so the pump never sees the stop. A run that did this was killed with an empty event log and then `unavailable` on the daemon socket.
- **Audit log** is `%LOCALAPPDATA%\deskhand\audit.jsonl`, user-only ACL, and the daemon still refuses to start without it.
- **Plugins.** The scrubbed environment on Windows also keeps `SystemRoot`, `WINDIR`, `PATHEXT`, `COMSPEC`, `SystemDrive`, `TEMP`, `TMP`. A command whose path contains `\` must stay inside the plugin directory (`ParentDir`, `RootDir`, and a drive `Prefix` are rejected). `python3` is still the example command.
- **Browser host.** Manifests go in `%LOCALAPPDATA%\deskhand\NativeMessagingHosts`. The registry value (HKCU, `dev.deskhand.engine`) is the absolute path of that JSON, for Chrome, Chromium, and Firefox. The host binary is copied to `%LOCALAPPDATA%\deskhand\bin\deskhand-browser-host.exe`. Chrome will not append `.exe` for you.

## What was not proven

- (Resolved, see Follow-up.) The hosted runner results were not known when this was written.
- WPF, WinUI, UWP, Qt, Electron. Only the WinForms fixture.
- The browser extension against a real Chrome or Firefox on Windows. Registry install and the bridge end-to-end tests passed in `cargo test`. `extension/test/run.mjs` is allowed to skip (exit 77) when Node or Chromium is missing; a fast pass of `the_page_agent_works_in_a_real_browser` is not evidence that a browser ran.
- A desktop where no window can take focus (`frontmost` would be `None` and `doctor` should say the reading is blind).
- Screenshots, Munim (M3.5), the `deskhand-mcp` migration shim, Hermes, a real vision provider, workflow scheduling, Firefox/Zen in a browser, tab switching and iframes. Unchanged from `PLAN.md`.

## If you change the watch path

Keep a hard timeout around `deskhand watch`. The failure mode is a hung process, not a failed assertion. After a hang, stop `deskhand.exe` and `deskhand-fixture.exe`; the script's `finally` does not run if the process is killed from outside. Socket and audit leftovers land in `%TEMP%` (`dh-uia.sock`, `dh-uia-audit.jsonl`).

`ci/windows-uia-test.ps1` uses `ErrorAction Continue` on purpose. Password refusal writes `error: unsupported` to stderr, and with `ErrorAction Stop` plus `2>&1` that becomes a terminating error and the script never reaches the daemon checks. `$events -match` returns an array; `Check` accepts that and treats a non-empty array as success.

## Follow-up (hosted runner, 2026-12-16)

- First hosted run: `windows-uia` passed; `test (windows-latest)` failed on one plugin test. The plugin reported its environment names upper-cased (`SYSTEMROOT`) and the test compared exactly. Fixed: case-insensitive on Windows only.
- The duplicate `value_changed` and the `focus_changed` that came first as `AXGroup` were both reproduced on the hosted runner. Causes: (1) UI Automation and the WinEvent hook report the same change, so identical events within 150 ms are now delivered once; (2) the bus can only describe elements it has enumerated, and `translate` asked about the element before walking the tree, so a first-seen element had role 0 (`AXGroup`) and, worse, defaulted to visible and not a password. Events now resolve the element in the tree first and drop ones they cannot place. Both have mock tests that fail when the bug is put back.
- The "FOCUS STOLEN" seen locally did not appear on the hosted runner. The script now waits for the fixture to be active before the first append and checks that the append did not steal focus.
- Hosted run after the fixes: all five jobs green; `watch` printed one `focus_changed` (`AXTextField`) and one `value_changed`.
