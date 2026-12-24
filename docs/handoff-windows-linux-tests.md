# Handoff: live Windows and Linux tests for deskhand

Written 24 Dec 2026 (about 03:00 EST) by the orchestrator thread of the overnight build run.
Repo: GitHub `all3n2601/deskhand`, default branch `main`. Rust workspace plus a browser extension.
Audience: the next Claude Code session, which will be connected to your Windows machine (tonight) and, later, a Linux desktop.

## 1. Why this exists

Almost everything in deskhand is tested on fakes and on CI-hosted runners. The roadmap deliberately gives at most half credit for
that. What is left is proof on a real Windows desktop and a real Linux desktop, run by a person with a machine. Every item below
already has a written checklist in `docs/manual-tests.md` (section names are given so you can grep them) and, where one exists, a
script. This file is the order to do them in, the safety rules, and what to record.

Nothing in the build run was ever run on a real Windows desktop except one early WinForms pass (M8 in `docs/manual-tests.md`,
Windows 11 Pro 10.0.26300). Nothing was ever run on a person's own Linux desktop.

## 2. State of the repo at handoff

Merged to `main` in the overnight run (squash): #164 (dialog scoping Linux/Windows), #165 (notify approver, MCP elicitation,
audit export), #166 (window leases for MCP), #167 (fuzzers, bounded readers), #169 (capability matrix, policy hot reload),
#170 (`deskhand selftest` live check kit, macOS), #171 (docs site), #172 (hub lock split), #173 (browser e2e CI), #174 (real
Firefox in CI), #175 (recipes, `--allow-risky`), #176 (Windows WinForms/WPF/WinUI fixtures in CI), #177 (flaky test fixes),
#178 (cache timing guards, visible-rows folding), #179 (package validation CI), #180 (sandbox X11 screenshot/OCR/keys).

Open when this was written:
- **#181** (fixes from a security audit: window leases are now judged as reads, a person's window hold is widened instead of
  dropped on an ambiguous title, the Linux window write re-checks the title, more files are protected). It had a fix-first review
  and its builder was fixing it. Do not assume it is merged; check `gh pr view 181`.
- **#182** (docs: CHANGELOG and roadmap re-score, whole plan 71.6%, P0 70.1%). Waiting on the last CI job and a merge.

Rules the whole run followed, keep them: merge only on green CI on every leg plus a review by a different model than the builder;
squash with the expected head sha; never auto-merge; never tag, publish to a registry, or create a non-draft release; the owner's
`deskhand` and `deskhand-engine` MCP registrations are never changed.

## 3. Safety rules for the Windows and Linux sittings

These are the owner's rules, translated from the Mac ones:
1. **Scratch windows only.** Notepad, Calculator, the repo's own fixtures (`ci/windows/fixture.cs`, `ci/windows/list_fixture.cs`,
   `ci/linux/fixture.py`, `ci/linux/toolkits/*.py`, `gedit`, `gnome-calculator`). Never a private app, never a window with unsaved
   text you did not type for the test. Answer every dialog with Cancel.
2. **No foreground unless a step says so.** Do not run anything with `--foreground allow` except the one checklist step that names
   it, and tell the person before you do. Background input is the default; deskhand refuses otherwise.
3. **Never touch the person's own browsers or profiles** (Chrome, Edge, Firefox, Zen). Browser checks use Chrome for Testing from
   Playwright's cache, headless, with a throwaway `--user-data-dir`, on 127.0.0.1. Never run `extension/test/firefox.mjs` by hand
   without naming a throwaway Firefox (on Windows/Linux it picks `firefox` from PATH).
4. Do not read or write the real native-messaging host registrations (Windows registry `HKCU\Software\Google\Chrome\NativeMessagingHosts`
   and the Mozilla equivalent, `~/.config/google-chrome/NativeMessagingHosts`, `~/.mozilla/native-messaging-hosts`). Tests that need
   a manifest write it into a throwaway profile.
5. No secrets, personal names or emails in anything you commit, paste into a PR, or send to an outside service.
6. Machine load: use `cargo ... -p <crate> -j 4`; do not run the whole workspace test suite if the machine is shared.
7. A real Windows machine: do not install system packages without telling the person (`winget`, Windows App SDK). The WinUI
   fixture needs the .NET SDK and downloads the Windows App SDK package; ask first.

## 4. Windows checklist (do in this order)

Setup: install Rust (stable, `x86_64-pc-windows-msvc`), Python 3, Node 18 or 22, the .NET Framework `csc.exe` (ships with Windows),
git. Then:
```powershell
git clone https://github.com/all3n2601/deskhand ; cd deskhand
cargo build --release -p deskhand-cli
.\target\release\deskhand.exe doctor
```
Record `doctor` output (it prints the focus-watch line and the active-window read cost).

A. **The scripted ones first (cheap, they exit non-zero on failure):**
   1. `powershell -NoProfile -ExecutionPolicy Bypass -File ci\windows-uia-test.ps1` (WinForms fixture, events, thread count). This
      was the M8 pass; it is the regression baseline on a real desktop.
   2. `... -File ci\windows-uia-toolkits.ps1 winforms`, then `wpf`, then `winui` (needs .NET SDK). Expect `ALL [<toolkit>] CHECKS PASSED`;
      dumps land in `toolkit-dumps\<toolkit>\`. Section: "Windows toolkit fixtures (R2.10)".
B. **Dialog scoping (R2.2)**, section "Dialog-first scoping on Linux and Windows". Notepad File > Open, then a "save changes" box,
   then Find (non-modal). The one unverified Windows call is `WindowPattern.IsModal`. If the compact `read_tree` does not narrow, say
   which app and which box: `IsModal` can be false in some providers. Also note the review follow-up: on Windows `IsModal` may hide
   sibling top-level windows, and there is no web-document guard (an Electron/WebView2 app's dialogs).
C. **Window management (R3.6)**, section "Window management on Windows and Linux X11". Two Notepad windows: `list_windows`, `move`,
   `resize` (watch the invisible resize border), `minimize`/`restore`, `close` an untouched one, `fullscreen` must say `unsupported`,
   `raise` must say `foreground_required` unless `--foreground allow`. The Windows wire calls (`WindowPattern`, `TransformPattern`,
   `SetWindowPos`) have never run.
D. **Focus watch (R5.2)**, section "R5.2: the focus watch on Windows and Linux X11". Steps 1 to 5. Expect the Windows hand-back to
   fail often (foreground lock); record which and whether the taskbar button flashed.
E. **Cache timing (R5.3, R2.11)**, section "R5.3 & R2.11 cached vs uncached tree reads". Windows part: compile
   `ci\windows\list_fixture.cs`, run `bench\cache_bench.py` with the exact flags in the section, record the speedup column
   (CI-hosted runners gave 2.21x to 2.92x; the replaced subtree request was slower, 0.44x to 0.91x), then the
   `cache_request_variants` ignored test, then the 5000-row `--scroll-end` read. WPF/WinUI cache speed is not covered by CI: compare
   `deskhand tree <app> --metrics` with `DESKHAND_NO_CACHE=1`.
F. **Hub lock timing (R5.5)**, section "R5.5, the rest of the hub-lock split". The Windows listings/watches/pixel reads only ran
   against mocks. Run `deskhand daemon` on a private socket, do the "time under the lock, healthy" steps with Notepad/Calculator,
   record every `hub_lock.*.max_us`, and the `DESKHAND_HUB_LOCK=whole` way out.
G. **OCR on Windows (R2.6, #152 `Windows.Media.Ocr`):** put known text in a scratch Notepad (for example `QUICK BROWN FOX`), call
   `ocr` and `screenshot` on it through `deskhand mcp --allow notepad`. There is no Windows OCR checklist in `manual-tests.md` yet:
   write one from what you do (that is a deliverable below).
H. **OS notification approver (R4.2)**, section "OS notification approver, MCP elicitation, and audit export": the Windows bullet.
   Toast through PowerShell WinRT, XML characters shown literally, notification cannot approve, `deskhand approvals approve ap-... `
   does. Also `deskhand audit export` and its 0600 equivalent on Windows (file permissions are different there: note what holds).
I. **Window leases (R7.6)** and **policy hot reload (R4.1)**: the macOS-written checklists ("Window leases over MCP", "Policy v2
   capabilities and hot reload") are mostly OS-neutral. Run the policy-file reload steps on Windows (file replacement semantics and
   symlink refusal differ there) and the lease steps with two Notepad windows. Note: if #181 is merged, also check that a denied
   app's window title is NOT returned by `manage_window` lease (the audit found it leaked before the fix), and that two same-title
   Notepad windows do not silently drop a person's hold.
J. **Windows-specific known gaps to probe if time allows:** hard links to protected files are not detected on Windows (docs say so);
   Windows 8.3 short names and trailing dots for the protected-file check; the `type_secret` path into a real password box; the
   risky gate against a real "Send" button in a throwaway mail compose window (never send).

What `deskhand selftest` / `scripts/live-check.sh` covers: **macOS only** (TextEdit, Finder, `osascript`). Do not run it on Windows
or Linux.

## 5. Linux checklist (a desktop VM of the person's own, not their everyday session)

Setup: `at-spi2-core`, `python3-gi`, GTK3/GTK4/Qt 6 bindings as in `ci/linux-atspi-toolkits.sh` (read it), `xdotool` is NOT required,
`tesseract-ocr` for OCR, `notify-send` plus a notification daemon for the notify approver. Build: `cargo build --release -p deskhand-cli`.

A. `ci/linux-atspi-test.sh` and `ci/linux-atspi-toolkits.sh` against the real desktop session instead of Xvfb (read them first:
   they start their own Xvfb/openbox; adapt with `DISPLAY` only if you understand what they will do to the session; prefer a VM).
B. **Real X server tests:** `DISPLAY=:0 cargo test -p deskhand-platform-linux --test x11_live -- --ignored --nocapture` and
   `--test window_live`. Record the `active_window` microseconds and the `RESULT:` lines.
C. **R5.2 focus watch, R3.6 window management, R2.2 dialog scoping** (GTK file chooser in gedit; Qt `QDialog` `MODAL` state in Kate),
   same sections as Windows. Wayland sessions must answer `unsupported` with a reason.
D. **R5.3 cache bench** on GTK3, GTK4, Qt 6 and Electron exactly as in the section (flags are there). Note any desktop whose
   `at-spi2-core` answers `Cache.GetItems` (a `cache-trace[linux]: ok raw=N` line with N near the element count would be new).
E. **R7.5 / R2.5 / R2.6 sandbox and X11 capture**, section "Sandbox image extension (R7.5) and Linux screenshots and OCR on X11":
   the five manual checks, including: with a compositing manager (GNOME/KDE on X11) `screenshot`/`ocr` must refuse; with a plain
   window manager, a window dragged half over the target must come out black; and the stale-pixel probe (a denied window under a
   freshly mapped allowed window). Docker: never `--privileged`, no home mounts.
F. **R4.2 notify approver on Linux** (the Linux bullet): `<img src=x>` and `&` must show as literal text, a title starting with `-`
   must not be parsed as a flag, and with `notify-send` absent three failed asks detach the notifier.
G. **R5.5** Linux part (an app that does not answer on the AT-SPI bus must not block other sessions).

## 6. What to record, and where

For every checklist item: PASS, FAIL or SKIPPED (with the reason), the exact command, the version of the OS and toolkit, and the
raw numbers asked for. A failure is a finding, not something to hide; say what the code did.
Deliverables:
1. A new section appended to `docs/manual-tests.md` ("Live pass on Windows, <date>" and "Live pass on Linux, <date>") with the
   results. That file is append-only; never restructure it. Put the raw tool output in a collapsible or a short code block.
2. If a check fails because of a bug, open a PR from a branch off `origin/main` with a failing test first, then the fix, in your own
   git worktree. Do not edit `docs/roadmap.md` or `CHANGELOG.md` in a fix PR; leave a "Roadmap evidence" section in the PR body
   (what ran, where, what did not). The owner folds those in at the next consolidation (the one that is #182 right now).
3. Windows OCR and Windows window-lease checklists, written from what you did, in `docs/manual-tests.md`.
Roadmap effect: a row's "live" credit only counts if the check ran on a real desktop by a person's machine. CI runners do not
count. Say so plainly when you report.

## 7. Known flakes (do not chase these on a real desktop)

- macOS `pixels::a_read_without_the_lock_waits_for_its_turn_but_not_for_ever` (timing, deskhand-core).
- Chrome-start timing: the `extension` CI job ("chromium did not start") and `extension_js::the_page_agent_works_in_a_real_browser`.
- `windows-uia` thread-count leak check; macOS `browser-e2e` dialog timing.
Rerun a failing leg once before treating it as real. CI job logs are readable only after the whole run (including the long `fuzz`
job) finishes: `gh run view --repo all3n2601/deskhand --job <id> --log-failed`.

## 8. Follow-ups already identified (small, unclaimed unless #181 took them)

- `crates/cli/src/notify.rs` `run_bounded`: `reader.join()` can block when a grandchild holds the notifier's stderr after a normal
  exit, so the 10 s deadline does not apply. Fix with a bounded wait.
- `audit export --out`: the reserved-name check is case-sensitive and ignores trailing dots/spaces (Windows and case-insensitive
  disks); export is not bounded-memory.
- #180: the XRes-missing and window-gone error paths are tested only at helper level (a reverted call site did not fail a test);
  `reply_code` maps every X11 error to "window went away"; unpainted pixels inside a fresh window are not detected.
- #175: a second Finder window with the same-named item selected passes the selected-row check; roles `AXTextField`/`AXSelected`
  for Finder rows unverified live. macOS, not part of tonight's work.
- R8: nothing is published or signed. The npm launcher downloads its binary in `postinstall`, which npm 11 blocks; decide before
  any publish (see `docs/packaging-validation.md`, `docs/releasing.md`). Owner-blocked: signing certificates (R8.1), the `arc-cua`
  credit decision (R0.2), a real Firefox or Zen run for R6.5.

## 9. How to connect and continue

On the Windows machine, tell the session: "read docs/handoff-windows-linux-tests.md and start at section 4". If this file is not
reachable from there, `git clone` the repo and use `docs/manual-tests.md` plus this list of section names. Use the `deskhand`
skill rules for any desktop driving: look, act, verify; ids from the latest read; background input; never take the foreground.
Start with `deskhand doctor` and report what it says before touching anything.
