# Manual tests

Things CI cannot check: real apps, real permissions. Each entry says what was run, on what, and what happened. Nothing is claimed beyond what is written here.

## M1.5 exit check (passed, with caveats below)

> `deskhand append` writes text into TextEdit while another app stays frontmost; read-back confirms; focus-steal counter is 0.

Steps:
1. `cargo build`; `./target/debug/deskhand doctor` must show Accessibility `ok`.
2. Open TextEdit, create a new plain document, click in another app (e.g. Terminal) so it is frontmost.
3. `./target/debug/deskhand append TextEdit --role AXTextArea "hello from deskhand" --metrics`
4. Expect: `verified`, a before/after diff, no `FOCUS STOLEN`, and `focus_steals":0` in the metrics line. The text must be visible in the TextEdit window.
5. Record the result below (date, macOS version, pass/fail, anything odd).

Result: **passed** on the dev Mac (macOS 27.2.1, Apple silicon), run 2026-12-16 by Claude via the CLI.

- TextEdit was launched in the background (`open -g`) on a scratch `.txt`, so Hearth stayed frontmost throughout.
- `deskhand append TextEdit --role AXTextArea "hello from deskhand" --metrics` -> `verified`, before `""`, after `"hello from deskhand"`, 25 ms. Metrics: `focus_steals":0`, `verify_failures":0`. A separate `deskhand tree` read the text back from the AX tree.
- Frontmost app read `Hearth` before and after (via `lsappinfo`, independent of our code), so TextEdit did not take focus.
- Caveat 1, a bug this run found: the first attempt used an AX-based frontmost check that silently returned nothing (the `doctor` check I then added showed `FAIL`), so that run's `focus_steals: 0` meant nothing. Focus detection now uses `lsappinfo` and `doctor` has a `focus detection` check; the result above is from the fixed build.
- Caveat 2: the focus-steal *positive* case (counter goes to 1) is only covered by the `FakePlatform` unit test, not yet seen against a real app that steals focus.
- Caveat 3: the text reached TextEdit's AX value; on disk the scratch file was only written once the document was saved/closed (autosave is asynchronous), so "verified" means the app reports the new value, not that it is saved.
- Press: in the first run I pressed window button `0.1` without identifying it; it was the window's close button, so the document window closed (the scratch file was saved with the text). Harmless here, but `press` needs a known-safe target; I did not repeat it. `press` reports `NOT verified`, as designed.

## Log

### Finder tree read (read-only)
- Machine: Apple silicon Mac, macOS (Darwin 27.2.0), terminal granted Accessibility and Screen Recording.
- `deskhand doctor`: all three checks ok.
- Closed-menu collapsing (macOS, Finder with no windows open, one run, 2026-12): `deskhand tree Finder --full` 362 lines / 16,549 bytes; the default (menus collapsed) 35 lines / 1,214 bytes; `mcp --legacy-names` (since removed) `get_app_state` 35 lines / 897 bytes. The same read through `deskhand-mcp` was about 14 lines / 700 bytes. One app, one sample: it shows the size drop, not a benchmark.
- `deskhand tree Finder --metrics`: 361 nodes, text 16,635 bytes vs json 21,831 bytes, read in ~100 ms. Policy deny and unknown-app errors behaved as expected (`policy_blocked`, `not_found`, exit 1).
- Not tested: any write action, `press`, focus-steal detection against a real app.

### Daemon against Finder (read-only)
- `deskhand daemon --allow Finder`, then `deskhand tree Finder --socket ...` returned the same 361-node tree as in-process mode. Socket file mode was `srw-------`.
- `tree Mail` and `tree "Fin.er"` were both `policy_blocked`. The second one is the regex-lookalike case a security review flagged: before the fix to exact-name process lookup, `Fin.er` would have resolved to Finder while the policy saw a different string.
- A second daemon on the same socket was refused (`already listening`).
- Security review follow-up: a second review suggested `ps -c` might truncate names to 16 chars (policy/name mismatch). On macOS 27.2.1 it does not: `ps -axco pid=,comm=` returned names up to 56 chars. Not re-checked on older macOS; the assumption is documented in `find_pid`.
### M2b: sessions, leases, audit log (daemon on Finder, read-only)
- Real daemon (`--allow Finder`, audit log in a temp dir): `tree Finder` ok, `tree Mail` `policy_blocked`; `deskhand audit` showed 6 records with the sequence intact (session.open, tree/ok, session.close, session.open, tree/policy_blocked, session.close). Log file mode `-rw-------`.
- Restarted the daemon on the same log: `deskhand audit` still reported 6 records, intact.
- Lease conflicts, expiry, takeover and "connection dropped frees leases" are covered by tests with the fake backend and a manual clock, not yet exercised against a real app with two live agents.
- Not tested: writes through the daemon on a real app; a daemon crash leaving a stale socket on a real run (covered by a unit test only).

### M2c: AXObserver event stream on TextEdit (real app)
- Setup: TextEdit launched in the background on `w1.txt`; `deskhand watch TextEdit --for 12` running; frontmost app was Google Chrome before and after (unchanged).
- Actions, from separate `deskhand append` processes, then `open -g` of a second file. Events received, in order:
  - `value_changed [0.0.0] AXTextArea = "one"`
  - `value_changed [0.0.0] AXTextArea = "one two"`
  - `focus_changed [1.0.0] AXTextArea`, `value_changed AXStaticText = "w2.txt"`, `focus_changed [0] AXWindow "w2.txt"`, `focus_changed [0.0.0] AXTextArea`, `window_created [0] AXWindow "w2.txt"`
- Registering the six notifications on the application element was enough; no per-element registration was needed for value changes in TextEdit.
- Not observed: `title_changed` (nothing I did renamed a window or element), `element_destroyed` (nothing was closed). Untested on other apps (Electron/web views may behave differently).
- Observation: ids are positional. The new window's text area was `[1.0.0]` in one event and `[0.0.0]` once the new window became first. Consumers should treat ids as valid for the tree read that produced them, not as stable handles (self-heal, M6, is where stable references belong).

### M5: browser bridge in a real browser (Chrome for Testing, throwaway profile)
- Setup: Chrome for Testing from Playwright's cache, `--load-extension` of `extension/dist/chrome` with a temporary `--user-data-dir`; native-messaging manifest written to that profile's `NativeMessagingHosts` (never to your real Chrome's); daemon with `--browser-bridge`; fixture page served from `127.0.0.1`. Your own Chrome and Zen were not touched, and no `dev.deskhand.engine.json` was installed there.
- The extension loaded under its pinned id, the browser launched `deskhand-browser-host`, and the daemon reported `attached: Chrome` within 1 s.
- `deskhand tree Chrome` returned the page (headings, links, form controls with names from `label[for]`/`aria-label`/placeholder, select value, checkbox state, contenteditable); the password field was listed with no value.
- `append --role AXTextField "Ada Lovelace"` -> verified, then cumulative (`... the First`). The page's own `input` handlers recorded both (`name:Ada Lovelace`, `name:Ada Lovelace the First`), i.e. real input events, not just a changed value. `press` on "Create account" ran the page's click handler. A stale id gave `not_found`. Appending to the password field gave `unsupported` and the page's value stayed `hunter2-secret`.
- `deskhand watch Chrome` printed both value changes with absolute ids (`[1.1.0.1] AXTextField "Full name" = "Ada Lovelace"`).
- Site policy, daemon started with `--allow-sites 127.0.0.1`: the initial `file://` tab showed as `[blocked by site policy]`; appends on the allowed page worked; after navigating the same tab to `localhost` (not on the list) an action on the old ids returned `policy_blocked`, and a fresh read showed placeholders only.
- **Bug found by this run:** the first attempt never attached. The host binary lived under `~/Desktop`, and macOS blocks a process the browser launches from reading there; it sat in `open()` inside dyld for over 45 s waiting on a privacy prompt nobody could see (confirmed by `sample`). Your everyday Chrome would hit the same. Fix: `browser install` now copies the host to `~/Library/Application Support/deskhand/bin/` and points the manifest at the copy.
- `file://` pages cannot be scripted unless the extension is given "Allow access to file URLs"; the live run used HTTP.
- Not tested: Firefox/Zen, a signed-in everyday Chrome, multiple windows, tab switching, iframes, long-lived service-worker restarts, the Chrome Web Store/AMO paths.

### M5b: extension health check and reconnect (R6.6), Chrome for Testing, throwaway profile
- Setup as M5, scripted: `node extension/test/reconnect.mjs` (Chrome for Testing 160 from Playwright's cache, `--headless=new`, a temporary `--user-data-dir` with the host manifest in its own `NativeMessagingHosts`, a private daemon and bridge socket, a fixture page on `127.0.0.1`, the tools through `deskhand mcp`). No other browser or profile was touched and nothing came to the front.
- **Quiet link** (the native host Chrome started is suspended with SIGSTOP, so the port stays open and nothing gets through): `doctor` said `[FAIL] browser bridge: ... attached but not answering pings, last heard from 7.5 s ago: the extension is reconnecting` 7.3 to 7.4 s after the stop (6 s limit plus up to one 2 s ping interval). A `browser_tabs` call then failed in 7 to 9 ms with `unavailable` and the detail "has not answered for 7.5 s; it reconnects by itself". The extension's watchdog dropped the port and connected through a new host; the next call worked 20.2 to 20.4 s after the stop. Before this change each call waited the 10 s timeout and nothing reconnected.
- **Stopped worker** (`ServiceWorker.stopAllWorkers` over DevTools, as the browser does to an idle worker): the daemon saw the port close within 34 to 53 ms; `doctor` said `Chrome detached, last heard from 1.2 s ago`. The keepalive alarm started the worker again and it answered pings 5.9 to 6.0 s after the stop (the alarm's phase; at most 30 s); the next `browser_tabs`, `browser_open_tab` and `read_tree` worked (9 to 20 ms, 53 to 69 ms, 10 to 20 ms). Without the `alarms` permission (first attempt) it had not come back after 90 s.
- Found while building it: closing a tab wakes a stopped worker (`tabs.onRemoved`), so the first version of the check reconnected in 138 ms for that reason, not because of the alarm; the check now keeps tab events away while it waits. A 20 s busy loop run in the worker over `Runtime.evaluate`, and `Debugger.pause`, did not stop it answering pings, so the quiet link is made at the host instead.
- Not tested: Firefox or Zen (event pages, no `alarms` permission; the code checks for the API), a worker stopped by the browser's own idle timer rather than over DevTools, a signed-in everyday Chrome.

### M7: Linux AT-SPI (in CI, not on a person's desktop)
- Environment: GitHub `ubuntu-latest`, `at-spi2-core`, Xvfb, `dbus-run-session`, a Python GTK3 fixture (`ci/linux/fixture.py`: name field, password field, multi-line notes, a label, a Save button, an unshown button). Driven with the real `deskhand` CLI and daemon by `ci/linux-atspi-test.sh`.
- Passing: the app appears on the accessibility bus; the tree has the right roles; **verified** append into a `GtkEntry` and a `GtkTextView`; the daemon path with its audit log (text never recorded); pressing Save changes the label; the password is neither read nor writable; a never-shown widget is absent; an unknown app is `not_found`; policy blocks a denied app.
- Found by running it: GTK3 on current Ubuntu reports buttons with the role name `button`, not the `push button` I had assumed, so Save first showed up as a plain group. Fixed, and the CI job prints the toolkit's own role names so this stays checkable.
- Also found in CI: a Linux-only race ("text file busy") when a plugin binary is executed right after being written. The plugin host now retries briefly.
- Not tested: Qt, GTK4, Electron, Wayland sessions, a real GNOME/KDE desktop, large trees (the walk makes several D-Bus calls per element; speed is unmeasured), `doctor` against a real desktop.

### M8: Windows UI Automation (local WinForms, and the hosted `windows-latest` runner)
- Machine: Windows 11 Pro 10.0.26300, rustc 1.100.1. `cargo test --workspace` passed on that machine before the live run.
- `ci/windows-uia-test.ps1` compiled `ci/windows/fixture.cs` with the .NET Framework `csc` into `deskhand-fixture.exe` and drove `target\debug\deskhand.exe`. Result: **ALL WINDOWS CHECKS PASSED**.
- Tree roles matched the fixture: `AXTextField "Name"`, `AXTextField "Password"` with no value, `AXTextArea "Notes"`, `AXStaticText "idle"`, `AXButton "Save"`. The hidden Ghost button was absent. `hunter2` never appeared in our tree.
- `append --role AXTextField "Ada"` and `append --role AXTextArea "line one"` were both **verified**. The first append reported **FOCUS STOLEN**; `doctor` afterwards said the active window belonged to `deskhand-fixture` (it had been Cursor). Pressing Save was not read back and the label became `clicked`.
- Appending to the password field returned `unsupported`. `tree NoSuchApp` was `not_found`. `tree deskhand-fixture --deny deskhand-fixture` was `policy_blocked`.
- `watch --json` printed `value_changed` for id `0.0` (the Name field) with value `AdaZed`. The same event was printed twice. A `focus_changed` for that id arrived first as `AXGroup`, then as `AXTextField`.
- WinForms on .NET Framework does not raise UI Automation property-changed events (confirmed with the managed `UIAutomationClient` as well). The watch thread is an STA that pumps messages and also listens for WinEvents (`EVENT_OBJECT_VALUECHANGE` and the nearby object events). That is what produced the value event.
- Through the daemon: the notes append was verified, six extra watches left the daemon at 12 threads, and the audit log had `act.request` and not the typed text.
- The .NET UI Automation view of the same window called those controls `Pane` and exposed `hunter2` as a name. Our backend did not. Roles come from `IUIAutomationElement::CurrentControlType`, not from that managed view.
- Hosted runner: the `windows-uia` job passed, including active-window detection, events and the thread count. The first `windows-latest` test run failed on a case-sensitive environment-name assertion (test bug, fixed). The duplicate event and the `AXGroup` first-event role were reproduced there and fixed; after the fixes all CI jobs passed. Not tried: WPF, WinUI, Electron, a desktop where no window can take focus, or the browser native-messaging registry against a real Chrome/Firefox.

## Findings that feed the plan
- Wire format: the text form is ~24% smaller than JSON on the Finder tree (one sample). Plan: text is the model-facing default, JSON stays for SDKs. Re-check on a web view and a dense app before locking it in.

### M7b: Linux events and focus (in CI)
- Same environment plus `openbox` (started first; the fixture opens only once it is managing windows, otherwise the window is never focused). Checks, all in `ci/linux-atspi-test.sh`: `doctor` reports the fixture as the active window; `deskhand watch --json` prints a `value_changed` event with the Name field's tree id and new text while `append` edits it; six extra `watch` runs against a daemon leave its thread count unchanged.
- Found along the way: the focus check failed once when the window opened before the window manager was ready (test setup race, fixed). The leak check was proven to bite: with the wake-up on cancel removed, the daemon went from 6 to 18 threads and CI failed.
- Caveats: one Ubuntu image, one GTK3 app, X11 under Xvfb. Wayland compositors and other toolkits are untested. Whether an app emits events depends on it registering with AT-SPI.

### Compatibility mode for `deskhand-mcp` (`mcp --legacy-names`; history: removed in the one-list change)
- Real run on macOS (read-only): the built binary served `list_apps` (Claude, Discord, Finder, Mail, Messages, Notes, ... only foreground apps) and `get_app_state` for Finder (menu bar and sidebar outline; the cap said how many elements it cut). With `--allow Finder` the list was just `Finder`.
- Automated: 8 unit tests of the shim (advertised list, ids, click, type_text, stale ids refused, `return_state`, all refusals, policy, caps), 2 CLI end-to-end tests (stdio, and through the daemon with the audit log). Putting the stale-id check back to position-only makes the stale-id test fail.
- Not run: any actual `deskhand-mcp` client agent; Linux or Windows desktops (the `apps` listing is covered by in-memory tests only there).

### M9: Window management (R3.6, macOS): NOT RUN YET, checklist for the person who runs it
Written by the worker that built it, who was told not to touch any real window. Everything below is covered only by the fake backend and mock `WindowSystem` tests. Do it on a throwaway TextEdit (never an app you are using), with the user-stop key within reach.
- `deskhand mcp --allow TextEdit`, open two TextEdit windows ("Untitled", "Untitled 2"). `list_windows` shows both: ids, titles, positions in points (compare with `read_tree include_bounds` on the window), `main`/`focused` on the front one.
- `move` to (200, 150): verified; the window is where asked. `move` to (-30000, 0) and `resize` to 20x20 are refused as `invalid_input` before anything happens. `resize` to 100x100: TextEdit has a minimum width, so expect `verify_failed` with the real size in the detail (this is the clamp case).
- `move` to y=0: macOS keeps a window below the menu bar, expect `verify_failed` with the y it ended at. Check the 2-point tolerance is not too tight or too loose on a Retina display (positions and sizes are whole points).
- `minimize` then `restore`: verified each time (the animation takes about a second; the read-back polls up to 1.5 s). `restore` of a window that is not minimized says "not minimized". `move` of a minimized window is `conflict`.
- `fullscreen` then `exit_fullscreen`: verified (up to 2.5 s); `move` while in full screen is `conflict`. Try a window that cannot (a TextEdit "Open" panel): `unsupported`.
- `raise` the back window while another app is in front: the app must NOT come to the front (watch the menu bar). Check the result says verified or "not confirmed" honestly (is `AXMain` true after the raise?). This is the least certain operation.
- `close` an untouched "Untitled 2": verified (the other window's id changed; call `manage_window` on the old id of the surviving window and see it healed by title). Type text into "Untitled", then `close` it: TextEdit asks to save, the window stays, expect `verify_failed` "still open". Cancel the sheet by hand.
- With `--risky deny`: `close` on a window titled "Delete everything?" (rename a document that way) is `risky_blocked`; `move` of the same window works.
- While typing in another app: any operation waits and then says `user_active` if you keep typing (the 5 s limit), with nothing changed.
- Open a second Space, put a TextEdit window there: confirm it is not listed (a known limit). Hide the app (cmd+h): windows report `off-screen`; do operations still work?
- `run_steps` with a move, a resize and a minimize in one call; `dry_run` on each.

### M10: Text from pixels (R2.6, macOS, Vision): partly run, checklist for the rest
Run on 17 Dec 2026 on an Apple-silicon Mac (Screen Recording and Accessibility granted), by the worker that built it, with a throwaway TextEdit that it started and quit and nothing else touched (no pointer, the front never taken).
- **Ran:** Vision links and runs (`cargo test -p deskhand-platform-macos vision -- --ignored`: a drawn "HELLO WORLD" is read, placed in the picture's top left). `TextEdit` started with `launch_app`, a scratch document set to "OCR test alpha 12345" / "Second line beta 678", its window picture taken with the exact `screencapture -x -o -l <id>` call `screenshot` uses, and read by the same Vision code (`DESKHAND_OCR_PNG`, `DESKHAND_OCR_WIN`, `cargo test -p deskhand-platform-macos live -- --ignored --nocapture`). Numbers are in the pull request.
- **Could not run:** the window was on another Space (the front Space was not one a background app's window can open on), so accessibility listed no window, `element_at` and `set_value` had nothing to work on, and the engine's own capture (on-screen windows only) answered `not_found`. So the comparison with accessibility bounds, the fallback and the pointer path were NOT run against a real app. The text boxes were compared with the pixels' own ink instead (within a point).
- **To do, with a TextEdit window on the current Space** (`--allow TextEdit`, nothing else open): `set_value` "OCR test alpha 12345" on the text area; `ocr` lists it as `[oN] AXPixelText ... @x,y wxh` with a box that overlaps the text area's bounds from `read_tree include_bounds`; `element_at` at the box's centre names the text area; `click_at` with `id` `oN` while TextEdit is in front puts the caret at that text and says `[ocr oN -> (x, y)]`; with TextEdit in the background it says `foreground_required`; `press` on `oN` says `unsupported`. Then an app with an empty tree (a Metal or canvas app you own): `read_tree` shows an `AXPixelRegion` with the note, `click_at` on one of its texts works, and with `--risky deny` a text reading "Delete" is refused. Time `ocr` on a 600x500 window: expect 0.1 to 0.3 s after the first call (the very first call on a machine took about 27 s here: Vision loads its model).

### Zoom, quit_app and the richer list_apps (R2.5, R3.5, macOS): NOT RUN YET, checklist for the person who runs it
Written by the worker that built it, who was told not to touch any real app. Covered by the fake backend, the wire tests, and on the real machine only the pure parts: the `sips` crop on a synthetic picture, the parent-process walk, the `lsappinfo` parser on a fixture. Use a throwaway TextEdit and nothing you are using.
- **list_apps:** `list_apps` shows `Name  (com.apple.bundle, pid N, N windows)` for each app. Compare the pid with `ps`, the bundle id with `lsappinfo`, and the window count with what is on screen (minimized windows and other Spaces are not counted: check that). With no Screen Recording permission the window count must still appear (it needs none).
- **zoom:** open a TextEdit document with small text. `screenshot` it, note `pixels per point` and where some text sits; `zoom` that rectangle (window points from the top-left corner: pixel / scale). The picture must be that rectangle and nothing else, and sharper than the screenshot's. Check: the origin in the text is the rectangle's place on screen (compare with `read_tree include_bounds`); a rectangle past the right or bottom edge is `invalid_input`; negative `x`, `w` of 3 and `w` of 5000 are `invalid_input`; `max_side` 200 shrinks it with the proportions kept; the app behind another window still zooms correctly (only the window is in the picture); a window of the app on a retina and on a non-retina display, if you have both. `--deny TextEdit` refuses it and nothing is captured.
- **quit_app on a scratch TextEdit (nothing typed):** `quit_app` returns verified in well under a second and `list_apps` no longer shows it. `dry_run` first says it would ask and does not. With `--risky deny`, an ordinary name passes.
- **quit_app on a document with unsaved text:** TextEdit shows a save sheet and does not exit: expect `error: still_running` after 5 seconds, and the sheet must be answered by hand. Check whether TextEdit came to the front by itself (it usually does) and whether the focus note says so.
- **Never itself:** start `deskhand mcp` from a terminal and ask it to `quit_app` that terminal (Terminal, iTerm, Ghostty, VS Code's terminal): `policy_blocked` with "never quits itself", nothing closes. Do the same from an agent app (Claude Desktop, Claude Code in a terminal, Cursor): the app running the agent must be refused. Then run the daemon separately (`deskhand daemon`) and try again from an agent: the host is **not** protected in that mode (a documented limit), so try it on a scratch terminal, not the one you work in.
- **quit_app on the app in front while you type in it:** it waits and then says `user_active`; stop typing and it quits. A quit of the front app is not counted as a focus steal in `metrics`.
- **System components:** `quit_app` on `Finder`, `Dock`, `System Settings` is `policy_blocked` with `protected_app:`, whatever `--allow` says. **Host through a daemon:** from a client of a running daemon (not `deskhand mcp` alone), quit the terminal it runs in: refused by the peer pid, also with a client that sends a different `pid`; the `session.open` line in the audit log names `peer_pid`. **Zoom while resizing:** drag the window's corner during a `zoom`: `conflict`, never a picture with a wrong scale.
- **Refused kinds:** `quit_app` on `Dock` or a menu-bar agent is `unsupported`; on a name that is not running, `not_found`; on a name that starts with `-` or holds `/`, `invalid_input`. `run_steps` with a quit that fails stops the batch; one that ends in a quit with `return_state` says it has no state to return.
- **Audit:** the log has `act.request` then `act` for the quit, and `capability` with `zoom (x,y wxh)` for a zoom, with no picture and no text.

## Live pass of 18 Dec 2026 (scratch TextEdit documents, background, person's front app unchanged)
Verified: `list_windows`, `manage_window` move / resize / minimize / restore (followed the window by title after the order changed) / raise (did not activate the app), out-of-range refusal, dry-run close; `press_key` Return and Tab as events (the result reports the value change); `type_text` after them; `menu_action File > New` in the background (opened a window); `menu_list` (Edit items honestly disabled in an inactive app); `ocr` and `screenshot` of a real window (positions match `element_at`); `element_at`; pointer tools refuse with `foreground_required` when the app is behind; the taint guard (`--taint-guard enforce --taint-untrusted Finder`): after reading Finder, `set_value`, `type_text` and `launch_app` in TextEdit were refused as `tainted` while reads stayed allowed.
Found and fixed: `screenshot` and `ocr` picked the backmost of equal-sized windows; the first Vision call can take 26 s (now time-boxed at 10 s, the work carries on in the background).
Not yet run live: clicks, drags and scroll (need the app in front), `fullscreen`, `close` on a window with unsaved text, the Return-in-the-event-tier typing path (accessibility insert succeeds in TextEdit), `type_secret`, `--risky deny` against a real Send button.
Needs a regular (not full-screen) desktop: a full-screen front app puts background windows on another Space, where accessibility cannot see them.

### R6.9 batch fill (`browser_fill` with `entries`), headless Chrome for Testing, 22 Dec 2026
- Run with `cargo build && node extension/test/batch-fill.mjs`: Chrome for Testing 160.0.8195.19 from Playwright's cache, `--headless=new`, a throwaway `--user-data-dir` with the native-messaging manifest written into that profile only, the unpacked extension, a private daemon (`--allow Chrome --allow-sites 127.0.0.1`), the fixture `extension/test/batch-fill.html` served from `127.0.0.1`. The person's own Chrome and Zen were not touched; the front app (read with `lsappinfo front`) was the same before and after.
- Sixteen fields (text, email, tel, textarea, contenteditable, a select, a multiple select, two checkboxes, a radio chosen by its option label, and two the page's script resets). One `browser_fill` with 16 entries answered `14 of 16 committed` and exactly two lines, `Promo code` (wanted "SPRING", found "") and `Shipping` (wanted "Express", found "Standard"); the page itself (read over DevTools) held every other value, the two were reset, and the form was not submitted. The same form a field per call: the same two refused, the same page.
- Calls and bytes, snapshot included in both: batch 2 calls, 684 bytes sent, 1,165 answered (1,849 in all); a call per field 17 calls, 1,437 sent, 2,328 answered (3,765 in all). Wall time was the same (about 1.1 s) because nothing waits for a model here; in an agent each call is also a model turn.
- Three runs, the same result each time. It is opt-in (it starts a browser), not part of `cargo test`. Not run: Firefox or Zen, a signed-in everyday browser, a page that navigates or opens a dialog mid-batch (covered by the fake-backend tests only).
- The limit of "a batch is never half-run": it holds up to the dry run that judges every fill before the first is written (an `ask` rule on any fill refuses the whole batch with nothing changed). An approval needed only at write time (one that lapsed after the dry run, or a mid-run redirect to a site that asks) stops the run at that field; the fields before it are already written, and the answer lists them under `kept` and the rest under `not tried`. Covered by the fake-backend tests only.

## Foreground rule and pointer overlay (macOS): NOT RUN YET, checklist for the person who runs it
Written by the worker that built them, who was told never to take the front. Both are covered by the fake platform and the wire tests only; nothing below has been run against a real app. Use a throwaway TextEdit and a second app (Finder) in front, with the stop key within reach.
- **`--foreground block` (default):** with Finder in front, `click_at` on a TextEdit point answers `foreground_required`; nothing is activated.
- **`--foreground allow`:** the same call brings TextEdit forward, clicks, and hands the front back to Finder; the answer says it brought the app forward and handed it back; `metrics` counts one hand-back. Check that your real pointer did not move (the events go to the app's process) and that the front really is Finder afterwards. Repeat for `hover`, `drag`, point `scroll` and a `cmd+a` chord.
- **`--foreground ask`:** the first call answers `approval_required` naming the app, the action and the app now in front; after `deskhand approvals` approves it, the call runs once. With an `ask` rule on `activate_app` as well, one approval covers both.
- **Never overridden:** start typing during the call (`user_active`, nothing activated); press Escape twice (stopped); a `--risky deny` label under the point (refused); an app on `--deny` (refused before anything is activated); a window covering the point after activation (refused, front handed back).
- **`dry_run`** says "would bring X forward (--foreground allow)" and activates nothing.
- **Overlay:** on `click_at`, `hover`, `drag` and point `scroll` a small pointer glides to the target, rings on a click and fades about a second after the last event. Not drawn for `press` or `set_value`, nor for a call a gate refused. It must not take focus, steal a click, or count as a window covering the target (click through it); `--no-indicator` and `DESKHAND_NO_INDICATOR=1` turn it off.
