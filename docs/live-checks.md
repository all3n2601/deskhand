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

- macOS, a regular (not full-screen) desktop, your terminal in front. **Not full-screen** matters: behind a full-screen app,
  TextEdit's windows open on another Space, where accessibility lists at most the window TextEdit brought forward last (none
  once that one closes). The checks that need a second window or the Open panel then skip and say why (see *When something is
  off*), and the rest re-find the scratch document by opening it again in the background.
- **Quit TextEdit.** The kit will not share TextEdit with your own documents; it refuses to start while TextEdit runs.
- Accessibility and Screen Recording for the app that runs the kit (your terminal: a child process is judged by the app that
  started it). `target/debug/deskhand doctor` says what is missing.
- For the browser checks: `npx playwright install chromium` once (Chrome for Testing goes into `~/Library/Caches/ms-playwright`).
- Keep the stop key in reach: pressing Escape twice stops every action of the private daemon.
- **Your own daemon.** If one runs on the default socket, the kit says so at the start and never connects to it (except to read
  one `top` frame with `--include-real-daemon`). But every deskhand daemon watches the Escape key itself: the Escape-twice check
  (`r4.3-user-stop`) stops yours too, until `deskhand resume --daemon`. The kit warns before that check and prints the reminder at
  the end. Stop your daemon first, or `--skip R4.3`, if you would rather it stayed untouched.

## What keeps it safe

- **Scratch only.** The kit makes one new temp directory (`/tmp/dh-selftest-<token>` or under `$TMPDIR`; the token is random,
  the directory is owner-only (0700) and must not exist yet; its removal is queued before anything is put in it), with a scratch document
  `deskhand-selftest-<token>.txt`, a scratch folder `deskhand-selftest-<token>-folder` (two small files), a throwaway secret
  (`secrets.json`, mode 0600) and a trace directory (0700). Every window it works in carries the token in its title.
- **Its own daemon.** A private `deskhand daemon` on a socket and audit log inside that directory, with `--allow
  TextEdit,Finder,osascript` (TextEdit for the document, Finder for the folder's window, `osascript` for the kit's own secure
  field), `--foreground block` (the default), `--record` into the scratch traces, `--upload-dirs` the scratch folder only (behind
  a private browser bridge that no browser attaches to), and the throwaway secret bound to `osascript` only. Your own daemon,
  your MCP registrations and your audit log are never touched. A second private daemon with `--foreground allow` is started only
  for the pointer steps, and only after you say yes to the first one (not before, and not at all if you say no to all four).
- **Nothing in front unless you say so.** Every native check runs in the background. The kit reads the front app (with
  `lsappinfo`, no permission needed) before and after setup and every check; a check that changed it fails, and the sitting stops
  there (the remaining checks are recorded as not run, and the cleanup still runs).
- **It refuses to start** when the front app is not one it expects (common terminals and editors; `--expect-front <App>` names
  yours, `--proceed` starts anyway), when it cannot read the front app (unless `--proceed`), when TextEdit already runs (no
  override), or when the results directory is not empty and not its own.
- **Nothing real before a yes.** The pointer check first sends only a *dry run* of a click (it must say it would be refused
  `foreground_required`). The one real click on the blocking daemon, which MUST be refused and moves nothing, is sent only if you
  say yes to it. Then each foreground step is asked one at a time: it says what it will do, that it brings TextEdit forward and
  moves the pointer, and what it hands the front back to. Each step aims at the scratch text area by its element id and a spot
  inside it (`id` + `rx`/`ry`, a drag's end by `to_id`/`to_rx`/`to_ry`), read again just before the step, so a window you moved in
  between is hit where it is now, never at a remembered screen position.
- **Only `y` or `yes` is yes** (any case, spaces around). An empty line, end of input, Ctrl-C or anything else is no. Whatever you
  typed before a question appeared is thrown away, so an early Enter cannot answer it. With no terminal on stdin, every check that
  needs you is skipped.
- **Browser checks** run only the named scripts under `extension/test` (never `firefox.mjs`, which can start an installed Firefox or Zen (see R6.5 in `docs/manual-tests.md` for running it by hand), and
  never a glob): each starts its own private daemon and a headless Chrome for Testing with a throwaway `--user-data-dir`, serves
  its fixture on 127.0.0.1, writes the native-messaging manifest into that throwaway profile only, and removes everything after.
  `--repo` (or the checkout the binary was built from) says where the scripts are; the kit never guesses from the current directory.
- **Ctrl-C, SIGTERM, SIGHUP.** The daemons and scripts the kit starts run in their own process group, so a Ctrl-C reaches only
  the kit. It then answers no to a question that is open, ends a running script (its whole process group), runs no further check,
  and cleans up. A second Ctrl-C does not skip the cleanup. An error inside the kit, or a check that panics, also ends in the
  cleanup (a panicking check fails and the sitting goes on). Only Ctrl-\\ or `kill -9` end the kit without it: see *If the kit
  itself was killed* below.
- **Cleanup, printed.** At the end it closes the windows it opened (by token),
  quits TextEdit (it launched it; never forced: with unsaved changes TextEdit stays open and the kit says so), stops its daemons
  (their logs and audit logs are copied to `<results>/logs/` first), and removes the scratch directory (only a directory named
  `dh-selftest-*`). Each step is printed with what it did, and listed in `summary.md`.

## The checks

| Check | Roadmap row | What happens | Needs you |
|---|---|---|---|
| `r2.5-r2.6-screen` | R2.5, R2.6 | `screenshot`, `zoom` and `ocr` of the scratch window; OCR must read the seeded line `QUICK BROWN FOX`. The daemon's first Vision request loads the models (25 s or more) and outlasts one call (`timeout` after 10 s, the load goes on): an `ocr` that answers `timeout` is asked again, up to 4 times 5 s apart; any other error is the answer | no |
| `r3.8-undo` | R3.8 | append a marker to the document, `undo`, the marker is gone and the rest stays | no |
| `r3.4-rollback` | R3.4 | `run_steps` with `rollback`: an append, then a press of an element that is not there; step 1 must run, the batch must stop at step 2, the answer must say `rolled back: step 1 append_text`, and the append must be gone | no |
| `r4.5-type-secret` | R4.5 | the kit's own secure field (a small `osascript` window, shown without activating; the field is its window's first responder and the window the app's key window, as a real password field has the caret, which does not bring it forward); `type_secret` of the throwaway secret; the field's value is compared with it (the value itself is never written to evidence); no answer, read or audit line may hold it; an unbound name is refused | no |
| `r1.6-menus` | R1.6 | `menu_list` of the menu bar and File, then `menu_action` File > New in the background. `menu_action` cannot read back what a choice did (it says `NOT verified`), so the check does: a window that was not listed before must be listed after (told apart by title). It then closes that empty window and makes sure the scratch document is listed again, so no later check depends on it | no |
| `r7.6-window-leases` | R7.6 | opens its own second window (File > New, closed at the end); skipped when TextEdit's windows are on another Space (only one of them is listed there); two sessions each lease one TextEdit window with `manage_window` op `lease` (the agent's path, by `list_windows` id); the second's lease of the first's window is refused `locked`; `list_windows` names both holders; each session reads before it acts, so its element ids are its own, inside the leased window; the holder's edit lands and the other's is refused `no_lease`; both `release`; `deskhand leases list` kept as evidence | no |
| `r3.10-file-picker` | R3.10 | File > Open… in TextEdit, `file_picker_state`, `file_picker_choose` of the scratch folder's `pick-me-<token>.txt`; TextEdit opens it. Skipped (not failed) if the panel needs TextEdit in front: `file_picker_state` says `foreground_required`, or `file_picker_choose` does (the panel does not show the file and has no path field open, and Go to Folder takes the keyboard), or no panel is seen while TextEdit's windows are on another Space. A missing panel on the Space in front is a failure | no |
| `r7.9-record` | R7.9 | `deskhand record --app TextEdit` through the private daemon while the check edits the document; the draft must exist, name TextEdit, hold none of the typed text, and pass `deskhand recipe validate` | no |
| `r7.2-replay` | R7.2 | a session's edit is recorded by the daemon (`--record`); `deskhand replay --dry-run`, then a live replay through the daemon appends it a second time | no |
| `r7.8-top` | R7.8 | `deskhand top --once --json` against the private daemon (sessions, actions, rate). Your own daemon is not read unless you pass `--include-real-daemon` (then one frame, read-only, kept as evidence; it does not decide the verdict) | no |
| `r1.2-yield` | R1.2 | you type in the terminal for about 6 s; meanwhile `type_text` into the document every 300 ms must come back `user_active`; after you stop, typing goes through | **yes** |
| `r4.3-user-stop` | R4.3 | you press Escape twice; the next action is `stopped`, `metrics` counts it, `resume` lets the next one through | **yes** |
| `r1.3-pointer` | R1.3 | a dry run of `click_at` behind your terminal must say `foreground_required`; after a yes, one real click must be refused the same way; then, each after a yes, `click_at`, `hover`, `drag`, `scroll` (anchored to the text area) with `--foreground allow`, each handing the front back | **yes, foreground** |
| `r6.8-keys` | R6.8 | `node extension/test/run.mjs` and `background.mjs` (in-page agent in headless Chromium: real keys, masks, dates, the secret guard) | no |
| `r6.11-captcha` | R6.11 | `node extension/test/captcha.mjs` (CAPTCHA and bot-wall fixtures, headless Chromium) | no |
| `r6.10-stable-ids` | R6.10 | `node extension/test/stable-ids.mjs` (three-step form that re-renders, through the daemon, Chrome for Testing) | no |
| `r4.4-r4.5-browser-gates` | R4.4, R4.5 | `node extension/test/gates-live.mjs`: a daemon with `--risky deny`; a press on **Send** is `risky_blocked` and the page's handler never runs, **Save draft** goes through; after a focus press that must work, `type_secret` is refused `unsupported` in a page's password field and a plain field, and an unbound name `policy_blocked` (no binding), and nothing is typed; the secret is in no answer, read or audit line | no |
| `s6-focus-steals` | S6 | runs last, in every sitting that selects it (a pass is never skipped as "earlier"): the private daemon's `focus_steals` + `late_focus_steals` must be 0; the foreground daemon's at most the steps you said yes to. Metrics that cannot be read, or have no `focus_steals`, fail: an unread count is not zero | no |

R7.6 note: since #166 `list_windows` ids are the windows' `read_tree` ids, and a window lease judges an element by whether its id
lies under the leased window's. The check passes only `list_windows` ids to `manage_window` and never carries an element id from
one session to another, so it does not depend on how ids are spelled; it asserts the refusal codes (`locked`, `no_lease`) and
which edit lands. The hand-run checklist in `docs/manual-tests.md` (window leases over MCP) covers what the kit does not: the
person's take-back, a lapse after 30 s, a disconnect, and the audit lines.

R6.8 note: `run.mjs` and `background.mjs` cover the page agent and the extension's background in a real headless page; the full
path through the daemon for masked and date inputs was run once by hand (see `docs/manual-tests.md`, R6.8) and needs the
extension's debugger switch, which the kit does not turn on.

## Results

`deskhand-selftest-results/` (or `--results`, `DESKHAND_RESULTS`). A new results directory is owner-only (0700), and so is
each file the kit writes there (0600). The kit refuses a `--results` that is a symbolic link, and never writes through a link
inside it:

- `<check-id>.json`, one per check, schema `deskhand.selftest.result/1`: `id`, `rows` (roadmap rows), `title`, `status`
  (`pass`/`fail`/`skip`), `reason`, `started_unix_ms`, `duration_ms`, `front_before`, `front_after`, `foreground_steps` (yeses),
  `evidence` (what the check kept: answers, exit codes, script output), `calls` (each tool call: session, tool, arguments, error,
  answer cut to 1500 characters), `deskhand_version`, `build` (the version and the binary's size and time: a rebuild changes it). `setup.json` is the opening of the scratch files.
- `summary.md`: the build, front app at the start and end, counts, one table row per check with its roadmap rows, why, and the evidence
  file, and the cleanup. **Paste this back.**
- `runs.jsonl`: one line per sitting (counts, foreground steps, the private daemon's focus steals, the cleanup).
- `logs/`: each private daemon's stderr and audit log.

The evidence holds what the checks read from the scratch windows and what they typed there (all of it the kit's own text), and
never the throwaway secret. Look before you share it anyway.

**Resuming.** Run it again with the same results directory: checks that passed *with this same build* are kept
(`PASS (earlier sitting)`) and not run again, the rest run. After a rebuild every check runs again; a result kept from another
build (a check left out this time) says which build in `summary.md`. `--rerun` runs everything. A check left out this time (`--only`, `--skip`, `--no-foreground` ...) keeps
what an earlier sitting found. `s6-focus-steals` runs every sitting.

Exit status: 0 nothing failed, 1 a check or a cleanup step failed or the front app changed, 2 it refused to start or stopped on
an error of its own (after cleaning up; the message says which). `--only`/`--skip` with a name that is no check id and no roadmap
row a check covers is refused (exit 2), not taken as "nothing to run".

## When something is off

- *refused to start: X is in front*: bring your terminal forward, or `--expect-front "X"` if X is where you run it.
- *TextEdit is running*: save your work and quit it; or run only the browser checks with `--no-desktop`.
- *setup failed*: `logs/daemon-main.log` and `setup.json` say why (Accessibility missing is the usual one). Every native check is
  then skipped with that reason.
- *screen check fails with Screen Recording*: grant it to your terminal and run `--only R2.5`.
- *`r7.6-window-leases` or `r3.10-file-picker` skipped: TextEdit's windows are on another Space*: your terminal is full-screen, so
  TextEdit opened behind it on the desktop Space, where accessibility lists at most one of its windows. The kit asks the window
  server (`CGWindowListCopyWindowInfo`: the scratch window is known but not on screen) and accessibility (TextEdit not hidden, the
  window not listed as minimized) before it says so; when it cannot tell (no Screen Recording, a hidden app, a minimized window), a
  missing window or panel is a failure instead. Take the terminal out of full screen and run `--only R7.6,R3.10`.
- *a foreground step fails with "the front was not handed back"*: that is a finding for R1.3; the sitting stopped there on purpose.
- *TextEdit did not quit at the end*: it had unsaved scratch changes; quit it and choose Don't Save (the files are gone anyway).
- *your own daemon ignores everything after the sitting*: the Escape check stopped it too; `deskhand resume --daemon`.

### If the kit itself was killed

Ctrl-\\, `kill -9`, or a closed laptop lid mid-sitting can leave things behind (nothing outside the scratch directory):

```sh
ps ax -o pid,pgid,command | grep 'dh-selftest-' | grep -v grep   # private daemons and scripts, by their scratch paths
kill <pid> ...                                                    # or kill -- -<pgid> for a script and its Chrome
ls -d /tmp/dh-selftest-* "$TMPDIR"dh-selftest-* 2>/dev/null       # the scratch directories
rm -rf /tmp/dh-selftest-<token>                                   # after checking it is one
```

Then close the scratch TextEdit window (Don't Save) and the Finder window named `deskhand-selftest-<token>-folder`, if open.
