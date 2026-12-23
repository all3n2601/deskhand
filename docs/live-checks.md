# The live check kit (`deskhand selftest`)

Most of deskhand is tested in CI on fake platforms. What is left can only be proven on a real Mac with a person at it: pointer
actions in front, the yield-to-human rule against real typing, Escape twice, the Open panel, real screenshots, and so on. The
live check kit runs all of those in one guided sitting, safely, and leaves evidence you can paste back into the roadmap.

```sh
scripts/live-check.sh                  # everything; asks before each step that takes the front
scripts/live-check.sh --list           # what it runs, with the roadmap row of each
scripts/live-check.sh --no-foreground  # everything but the pointer steps
scripts/live-check.sh --only R1.2,R4.3 # just these (roadmap rows or check ids)
```

The script builds `deskhand` (`cargo build -p deskhand-cli`), finds Chrome for Testing in Playwright's cache (or `DESKHAND_CHROME`),
and runs `target/debug/deskhand selftest --results deskhand-selftest-results --repo <checkout>` with your arguments. You can run
`deskhand selftest` yourself the same way.

## Before you start

- macOS, a regular (not full-screen) desktop, your terminal in front.
- **Quit TextEdit.** The kit will not share TextEdit with your own documents; it refuses to start while TextEdit runs.
- Accessibility and Screen Recording for the app that runs the kit (your terminal: a child process is judged by the app that
  started it). `target/debug/deskhand doctor` says what is missing.
- For the browser checks: `npx playwright install chromium` once (Chrome for Testing goes into `~/Library/Caches/ms-playwright`).
- Keep the stop key in reach: pressing Escape twice stops every action of the private daemon.

## What keeps it safe

- **Scratch only.** The kit makes one temp directory (`/tmp/dh-selftest-<token>` or under `$TMPDIR`), with a scratch document
  `deskhand-selftest-<token>.txt`, a scratch folder `deskhand-selftest-<token>-folder` (two small files), a throwaway secret
  (`secrets.json`, mode 0600) and a trace directory (0700). Every window it works in carries the token in its title.
- **Its own daemon.** A private `deskhand daemon` on a socket and audit log inside that directory, with `--allow
  TextEdit,Finder,osascript` (TextEdit for the document, Finder for the folder's window, `osascript` for the kit's own secure
  field), `--foreground block` (the default), `--record` into the scratch traces, `--upload-dirs` the scratch folder only (behind
  a private browser bridge that no browser attaches to), and the throwaway secret bound to `osascript` only. Your own daemon,
  your MCP registrations and your audit log are never touched. A second private daemon with `--foreground allow` is started only
  for the pointer steps, and only after you say yes to the first one.
- **Nothing in front unless you say so.** Every native check runs in the background. The kit reads the front app (with
  `lsappinfo`, no permission needed) before and after setup and every check; a check that changed it fails, and the sitting stops
  there (the remaining checks are recorded as not run, and the cleanup still runs).
- **It refuses to start** when the front app is not one it expects (common terminals and editors; `--expect-front <App>` names
  yours, `--proceed` starts anyway), when it cannot read the front app (unless `--proceed`), when TextEdit already runs (no
  override), or when the results directory is not empty and not its own.
- **Foreground steps are asked one at a time.** Before each pointer action it says what it will do, that it brings TextEdit
  forward and moves the pointer, and what it hands the front back to; anything but `y` skips that step. With no terminal on
  stdin, every check that needs you is skipped.
- **Browser checks** run only the named scripts under `extension/test` (never `firefox.mjs`, which starts the installed Zen, and
  never a glob): each starts its own private daemon and a headless Chrome for Testing with a throwaway `--user-data-dir`, serves
  its fixture on 127.0.0.1, writes the native-messaging manifest into that throwaway profile only, and removes everything after.
  `--repo` (or the checkout the binary was built from) says where the scripts are; the kit never guesses from the current directory.
- **Cleanup, printed.** At the end (and after Ctrl-C, which stops between checks) it closes the windows it opened (by token),
  quits TextEdit (it launched it; never forced: with unsaved changes TextEdit stays open and the kit says so), stops its daemons
  (their logs and audit logs are copied to `<results>/logs/` first), and removes the scratch directory (only a directory named
  `dh-selftest-*`). Each step is printed with what it did, and listed in `summary.md`.

## The checks

| Check | Roadmap row | What happens | Needs you |
|---|---|---|---|
| `r2.5-r2.6-screen` | R2.5, R2.6 | `screenshot`, `zoom` and `ocr` of the scratch window; OCR must read the seeded line `QUICK BROWN FOX` | no |
| `r3.8-undo` | R3.8 | append a marker to the document, `undo`, the marker is gone and the rest stays | no |
| `r3.4-rollback` | R3.4 | `run_steps` with `rollback`: an append, then a press of an element that is not there; the batch stops and the append is put back | no |
| `r4.5-type-secret` | R4.5 | the kit's own secure field (a small `osascript` window, shown without activating); `type_secret` of the throwaway secret; the field's value is compared with it (the value itself is never written to evidence); no answer, read or audit line may hold it; an unbound name is refused | no |
| `r1.6-menus` | R1.6 | `menu_list` of the menu bar and File, then `menu_action` File > New in the background (a second, empty window) | no |
| `r7.6-window-leases` | R7.6 | two sessions take window leases on the two TextEdit windows; the second cannot take the first's; only the holder's edit lands; `deskhand leases list` | no |
| `r3.10-file-picker` | R3.10 | File > Open… in TextEdit, `file_picker_state`, `file_picker_choose` of the scratch folder's `pick-me-<token>.txt`; TextEdit opens it. Skipped (not failed) if the panel needs TextEdit in front | no |
| `r7.9-record` | R7.9 | `deskhand record --app TextEdit` through the private daemon while the check edits the document; the draft must exist, name TextEdit, hold none of the typed text, and pass `deskhand recipe validate` | no |
| `r7.2-replay` | R7.2 | a session's edit is recorded by the daemon (`--record`); `deskhand replay --dry-run`, then a live replay through the daemon appends it a second time | no |
| `r7.8-top` | R7.8 | `deskhand top --once --json` against the private daemon (sessions, actions, rate). If your own daemon runs on the default socket it is read too, read-only, as extra evidence | no |
| `r1.2-yield` | R1.2 | you type in the terminal for about 6 s; meanwhile `type_text` into the document every 300 ms must come back `user_active`; after you stop, typing goes through | **yes** |
| `r4.3-user-stop` | R4.3 | you press Escape twice; the next action is `stopped`, `metrics` counts it, `resume` lets the next one through | **yes** |
| `r1.3-pointer` | R1.3 | `click_at` behind your terminal is refused `foreground_required`; then, each after a yes, `click_at`, `hover`, `drag`, `scroll` with `--foreground allow`, each handing the front back | **yes, foreground** |
| `r6.8-keys` | R6.8 | `node extension/test/run.mjs` and `background.mjs` (in-page agent in headless Chromium: real keys, masks, dates, the secret guard) | no |
| `r6.11-captcha` | R6.11 | `node extension/test/captcha.mjs` (CAPTCHA and bot-wall fixtures, headless Chromium) | no |
| `r6.10-stable-ids` | R6.10 | `node extension/test/stable-ids.mjs` (three-step form that re-renders, through the daemon, Chrome for Testing) | no |
| `r4.4-r4.5-browser-gates` | R4.4, R4.5 | `node extension/test/gates-live.mjs`: a daemon with `--risky deny`; a press on **Send** is `risky_blocked` and the page's handler never runs, **Save draft** goes through; `type_secret` is refused in a page (password field, plain field, unbound name) and types nothing; the secret is in no answer, read or audit line | no |
| `s6-focus-steals` | S6 | runs last, in every sitting that selects it (a pass is never skipped as "earlier"): the private daemon's `focus_steals` + `late_focus_steals` must be 0; the foreground daemon's at most the steps you said yes to | no |

R6.8 note: `run.mjs` and `background.mjs` cover the page agent and the extension's background in a real headless page; the full
path through the daemon for masked and date inputs was run once by hand (see `docs/manual-tests.md`, R6.8) and needs the
extension's debugger switch, which the kit does not turn on.

## Results

`deskhand-selftest-results/` (or `--results`, `DESKHAND_RESULTS`):

- `<check-id>.json`, one per check, schema `deskhand.selftest.result/1`: `id`, `rows` (roadmap rows), `title`, `status`
  (`pass`/`fail`/`skip`), `reason`, `started_unix_ms`, `duration_ms`, `front_before`, `front_after`, `foreground_steps` (yeses),
  `evidence` (what the check kept: answers, exit codes, script output), `calls` (each tool call: session, tool, arguments, error,
  answer cut to 1500 characters), `deskhand_version`. `setup.json` is the opening of the scratch files.
- `summary.md`: front app at the start and end, counts, one table row per check with its roadmap rows, why, and the evidence
  file, and the cleanup. **Paste this back.**
- `runs.jsonl`: one line per sitting (counts, foreground steps, the private daemon's focus steals, the cleanup).
- `logs/`: each private daemon's stderr and audit log.

The evidence holds what the checks read from the scratch windows and what they typed there (all of it the kit's own text), and
never the throwaway secret. Look before you share it anyway.

**Resuming.** Run it again with the same results directory: checks that passed are kept (`PASS (earlier sitting)`) and not run
again, the rest run. `--rerun` runs everything. A check left out this time (`--only`, `--skip`, `--no-foreground` ...) keeps
what an earlier sitting found. `s6-focus-steals` runs every sitting.

Exit status: 0 nothing failed, 1 a check or a cleanup step failed or the front app changed, 2 it refused to start.

## When something is off

- *refused to start: X is in front*: bring your terminal forward, or `--expect-front "X"` if X is where you run it.
- *TextEdit is running*: save your work and quit it; or run only the browser checks with `--no-desktop`.
- *setup failed*: `logs/daemon-main.log` and `setup.json` say why (Accessibility missing is the usual one). Every native check is
  then skipped with that reason.
- *screen check fails with Screen Recording*: grant it to your terminal and run `--only R2.5`.
- *a foreground step fails with "the front was not handed back"*: that is a finding for R1.3; the sitting stopped there on purpose.
- *TextEdit did not quit at the end*: it had unsaved scratch changes; quit it and choose Don't Save (the files are gone anyway).
