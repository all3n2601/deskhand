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

## Findings that feed the plan
- Wire format: the text form is ~24% smaller than JSON on the Finder tree (one sample). Plan: text is the model-facing default, JSON stays for SDKs. Re-check on a web view and a dense app before locking it in.
