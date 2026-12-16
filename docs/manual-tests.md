# Manual tests

Things CI cannot check: real apps, real permissions. Each entry says what was run, on what, and what happened. Nothing is claimed beyond what is written here.

## M1.5 exit check (not yet run)

> `deskhand append` writes text into TextEdit while another app stays frontmost; read-back confirms; focus-steal counter is 0.

Steps:
1. `cargo build`; `./target/debug/deskhand doctor` must show Accessibility `ok`.
2. Open TextEdit, create a new plain document, click in another app (e.g. Terminal) so it is frontmost.
3. `./target/debug/deskhand append TextEdit --role AXTextArea "hello from deskhand" --metrics`
4. Expect: `verified`, a before/after diff, no `FOCUS STOLEN`, and `focus_steals":0` in the metrics line. The text must be visible in the TextEdit window.
5. Record the result below (date, macOS version, pass/fail, anything odd).

Result: _pending_

## Log

### Finder tree read (read-only)
- Machine: Apple silicon Mac, macOS (Darwin 27.2.0), terminal granted Accessibility and Screen Recording.
- `deskhand doctor`: all three checks ok.
- `deskhand tree Finder --metrics`: 361 nodes, text 16,635 bytes vs json 21,831 bytes, read in ~100 ms. Policy deny and unknown-app errors behaved as expected (`policy_blocked`, `not_found`, exit 1).
- Not tested: any write action, `press`, focus-steal detection against a real app.

## Findings that feed the plan
- Wire format: the text form is ~24% smaller than JSON on the Finder tree (one sample). Plan: text is the model-facing default, JSON stays for SDKs. Re-check on a web view and a dense app before locking it in.
