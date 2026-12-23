# Replay: `deskhand replay <trace>` and `deskhand daemon --record` (R7.2)

Run a recorded trace again, through the engine, with every gate the engine has. The point is a run that needs no model: the steps were chosen once, and replay only repeats them if the app is still what the recording saw.

```sh
deskhand replay run.jsonl --live --allow Notes # replay on the real desktop: only Notes may be touched
deskhand replay run.jsonl --dry-run --allow Notes  # plan every step, execute none
deskhand replay run.jsonl --fake               # the in-memory app, no flags needed
deskhand replay run.jsonl --verify --json      # compare read-backs; machine-readable report
deskhand replay run.jsonl --deny Mail --html r.html
```

Exit codes: **0** ok, **1** diverged, **2** refused, **3** error (an unreadable trace, a bad command line, a backend or daemon failure).

## The rules

1. **Replay never goes around a gate.** It is written against the engine's `Api` (`tree`, `act`, `plan`), not against a platform, so the policy, the risky-action gate, the budgets, the taint guard, the user stop (Escape twice) and the secret bindings all decide, under the flags of the replaying command. A trace recorded with everything allowed and replayed with `--deny Notes` is refused at the first read. A refusal (`policy_blocked`, `risky_blocked`, `tainted`, `rate_limited`, `stopped`, `user_active`, `foreground_required`) ends the run; it is never read as "the app changed", and `--no-stop-on-diverge` does not carry past it.
2. **The command line, not the trace, picks the backend** (see "Where it runs"): the real desktop needs `--live` and `--allow`.
3. **An unattended replay defaults to `--risky deny`.** A press, perform, pointer click or menu choice on a control labelled Send, Delete, Buy, Pay, Submit ... is refused (`risky_blocked`) unless you pass `--risky allow`. Against a daemon (`--daemon`) the daemon's own settings apply instead.
4. **A recorded id is never trusted by itself.** The ids in a trace are positions in an old read. Before an action that names an element (`click`, `append_text`, `set_value`, `perform`, and the elements of a pointer action), replay reads the app again and finds the element by what it was in the last recorded read: its role, its title and the roles and titles above it. **Exactly one** match then and now is the target (`found again: 0.1 -> 0.2` in the summary, `resolved` in the report). Otherwise the run stops with a `diverged` step and says what changed.
5. **A trace holds no secret.** A `type_secret` step records the secret's name only; it replays only if the replaying engine has the same named binding for that app (`--secrets-file`, `--secret-bind name=App`), otherwise it is refused and the report names the secret. The value is never in a report.
6. **A report holds no typed text and no element values**, only labels, counts and codes, so it can be kept and shown next to the trace.

## Keys, coordinates and what runs after a divergence

- **Keys that commit or destroy are refused unless `--risky allow`.** The risky gate reads the labels of what is pressed, so it cannot see a keyboard-driven Send. Under `--risky deny` (the in-process default) replay itself refuses, with status `refused` and exit 2, a `key` step whose key is Return, Enter (keypad too), Delete, Forward Delete or Backspace with any modifiers (`cmd+Return` included), typed text with a line break in it, and a `quit` step (quitting an app can lose unsaved work, and the risky gate can judge only the app's name). A dry run says the same. Through a daemon replay cannot know the daemon's setting, so it **always** refuses them there; no flag lifts that (run in-process with `--risky allow` if you mean it).
- **Pointer steps at a raw screen point are not replayed** (`unreplayable`, which stops the run): a point is never found again, so what is there now may be anything. `--allow-coordinates` passes them to the engine, whose own gates (policy, risky gate at that point, window checks) still apply.
- **After the run loses track, only element steps run.** Once a step diverged, failed, was skipped or was unreplayable, replay no longer runs typed text, keys, undo, window, menu, launch or activate steps: they are reported `skipped_after_divergence` and the verdict stays `diverged`. Only a press or edit on an element whose target is found again uniquely goes on (which matters with `--no-stop-on-diverge`; with the default the run has stopped already, except after a skipped step).
- **A recorded failure is not always "changed nothing".** A recorded error that is a refusal made before anything happened (`policy_blocked`, `risky_blocked`, `not_found`, `tainted`, `rate_limited`, `stopped`, `user_active`, `foreground_required`, `invalid_input`, `unsupported`, `permission_denied`, `locked`, `no_lease`, `no_session`) is `skipped`. Any other (`verify_failed`, `timeout`, `conflict`, `unavailable`, an unknown code) may have changed the app before it failed: it is a `diverged` step of kind `recorded_failure_may_have_changed_state` and **stops the run even with `--no-stop-on-diverge`**.
- **Nothing replayed is not a pass.** An empty trace, or one whose every step was skipped, ends `error: nothing_replayed` (exit 3).
- **Limits on a trace**: at most 16 MiB and 10,000 steps; beyond that it is refused (exit 3) before anything is read from an app.

## Recording a live session

```sh
deskhand daemon --record ~/deskhand-traces       # one trace file per session, written as it goes
deskhand replay ~/deskhand-traces/deskhand-<time>-<session>.jsonl --live --allow TextEdit
```

`--record <dir>` is a `daemon` option. Every read and every action of every session is copied to a file `deskhand-<time>-<session id>.jsonl` in `<dir>`, line by line, so a daemon that dies leaves a trace that replays up to the last complete step. The header says `backend: live` and carries the session's own name as `scenario` (a client-chosen name: shown escaped, never trusted). A session that did nothing leaves no file.

- **What a file holds:** the same format as every trace, so `replay`, `view` and `eval --traces` read it unchanged. A read is written as the **whole** tree even when the agent was given only a delta, because replay finds an id in the whole tree it was recorded in. A refused or failed step is written with its error code, as it happened. Typed text is in the file, and so is everything a read showed (a password field's value is not in a tree). **A secret is written by name only.** So the file is as private as the screen was: the directory is made `0700` and each file `0600`, a file that already exists is never written into, and `deskhand view` redacts typed text and values by default before you share one.
- **What is not recorded:** browser tool calls, clipboard reads and writes and screenshots (the `capability` calls) are left out, so a session that used them replays only in part: a browser session records almost nothing, and a paste replays whatever is on the clipboard then. Text a refused or failed action would have typed is blanked (a password field refuses it; it never reached the app).
- **Browser steps elsewhere:** the in-process recorder `deskhand eval` uses does record browser requests (tabs, navigation, the form list, a JS dialog, a credentials request; never a picture of the page) as steps of their own, `{"op":"browser","app":"Chrome","request":{"op":"navigate",...}}`. A credentials request holds field ids and a ticket only: the person types the secret into the browser. `deskhand replay` does not repeat a browser step: it stops there with exit 3 and divergence `unreplayable`, nothing sent, because what opening, navigating or answering a dialog would do in a real browser is not something a recording should decide. The one exception is a browser run of `deskhand eval` (header `backend: fake-browser`): `deskhand replay` runs it on the eval's in-memory fake browser and compares every result (exit 0 identical, 1 not), and refuses `--live`, `--daemon`, `--dry-run`, `--html` and a redacted copy for it. `deskhand view` shows a browser step by its audit-log wording, and the redacted copy keeps only the scheme and host of an address (a frame's path and the page's own address included) and blanks a dialog's answer, the local file paths of an upload and the reason given with a credentials request. The recorder also blanks the text of a refused step (a card number the model was stopped from typing is not in the trace).
- **A `run_steps` batch is one segment (R3.4).** The daemon writes the calls of a batch as a single line, `{"op":"batch","planned":3,"rollback":true,"failed_at":3,"rolled_back":[1,2],"steps":[...]}`, with each call and its own result nested in `steps` (numbered from 0 inside the segment, the undos a rollback made included), instead of one line per call. `failed_at`, `rolled_back` and `not_rolled_back` are step numbers of the batch as the model counts them (from 1). A batch that never said it ended (the session closed, or another batch began) is kept with `"incomplete":true`. The segment's own result is `ok`, or `step_failed` / `incomplete`. **Replay opens the segment up** and replays its calls one at a time under every rule a lone call is under (the numbering in a report is that of the opened-up run, and the 10,000-step limit counts calls, not segments); `recipe from-trace` and workflows read it the same way; `view` shows the calls in place, each marked with its batch and, on the first, how the batch ended; a redacted copy blanks the typed text inside it too. The in-process `Recorder` (the one `deskhand eval` uses) groups the calls between a `batch_begin` and a `batch_end` the same way; nothing in `deskhand eval` makes one today. Not nested: a read the agent makes between two batches, or the one after a batch for `return_state`.
- **A daemon that dies mid-line** leaves half a step at the end of the file; replay drops that last piece and runs what was complete. A bad line anywhere else is still an error.
- **Limits and cost:** a file stops at 10,000 steps or 16 MiB, and one daemon run writes at most 512 MiB in all, then starts no more files (each says so once on stderr). The write is made while the daemon's one lock is held, so a slow or network disk slows every session: record to a local disk.
- **Owner-only is Unix:** modes `0700` and `0600` are set on Unix. On Windows the folder's own permissions are all there is, and an existing directory is used as it is on every platform: make it yourself.
- **`view` is not a full scrub:** it blanks typed text and element values, not titles, window names or notes, which can hold page or document text. Read a redacted trace before sharing it.
- **It is a copy, not a gate.** Recording cannot refuse an action or change one. If a write fails, or a session passes what replay accepts (10,000 steps, 16 MiB), it says so once on stderr and that file stops; the session goes on.
- **Only the daemon records.** In-process `mcp` has no sessions to name files after: run `deskhand daemon --record` and point `mcp` at it with `--daemon`.
- **Replaying it is the same as any trace:** the command line, not the file, decides the backend, so the real desktop needs `--live` and `--allow`, risky actions and commit keys are refused by default, and a window or a document name that changed between recording and replay is a divergence, not a guess (see "Limits").

## Divergences

A step is `diverged` (exit 1) when the app is not what the recording saw. `divergence.kind` is one of:

| kind | meaning |
| --- | --- |
| `label_changed` | the element at that place and in that neighbourhood has the same role but another title |
| `role_changed` | same title and place, another role |
| `target_moved` | an element with that role and title exists, but under other windows or groups |
| `target_missing` | nothing like it is in the app now |
| `target_ambiguous` | two or more look-alikes now, **or** two or more when it was recorded. Replay does not pick by position; self-heal does (the same one in order), replay is stricter because nobody is watching |
| `no_recorded_read` | the step names an element, but the trace has no earlier read of that app, so what the id meant is not known (a blind recording, for example the eval suite's `scripted` agent) |
| `id_not_in_recorded_read` | the id is not in the last recorded read |
| `unreplayable` | a window step (the trace keeps a position id and no title), or a pointer step at a raw point without `--allow-coordinates` |
| `recorded_failure_may_have_changed_state` | the recording failed here with a code that may have followed a change (see above); always stops the run |
| `act_failed`, `read_failed` | the engine answered `not_found`, `verify_failed` or `conflict` |
| `readback_differs`, `tree_changed` | `--verify` only, see below |

By default the run **stops at the first divergence** (`--stop-on-diverge`). `--no-stop-on-diverge` records it and goes on to the next step, and the final verdict still says `diverged`. Steps the recording says were refused before anything happened are `skipped`; other recorded failures stop the run (see above).

## Modes

- **`--dry-run`** plans each step with the engine's dry run (`plan`) and executes none. Reads are still made, because finding a target needs one (and a read can taint a session or cost read budget, as it would live). A plan the engine refuses is a `refused` or `diverged` step with its code. A dry run does not carry state forward: step 3 is planned against the app as it is now, not as step 2 would have left it, so it can report a divergence a real run would not.
- **`--verify`** also compares, per step, the recorded read-back with the one replay got: whether the change was verified and the value read back (compared and reported as lengths, never as text), and, for each recorded `tree` step, the shape of the app (roles and titles in order, not values; **not for a live recording**, whose reads are the compact ones an agent is given while replay reads the whole app with its menu bar, so the shapes would always differ). Without it a different starting value is not looked at.
- **`--speed N`** shortens the settle wait after each action (the wait for the app to go quiet, 250 ms by default) to 1/N. From about 500 up it rounds to nothing and is off; 1000 is the most allowed. Recorded timing (`t_ms`) is never replayed.
- **`--json`** prints the report on stdout instead of the summary; `--html file` also writes the viewer page with the replay laid over each step (see [trace-viewer.md](trace-viewer.md)).

## Where it runs

A trace is data from somewhere else: it picks its own app names and steps, and its header `backend` is only a claim. So the **command line decides where it runs, never the trace**:

- A trace whose header says `fake` runs on the in-memory app of its scenario (so `deskhand eval --traces` output replays anywhere), and `--fake` runs any trace on the plain in-memory app. Neither touches the machine and neither needs a flag.
- **The real desktop needs `--live` and an allow-list** (`--allow <app>[,<app>]`). Without both, replay refuses before it reads anything (exit 2, `refused:` and the command to use). `--deny` alone does not count: a deny list says what is forbidden, not what the trace may touch. `--dry-run` only reads, so it may skip `--live`, but it still needs `--allow` and reads no app the list leaves out.
- `--daemon` / `--socket <path>` replays through a running daemon, under **the daemon's own policy** and gates (it needs neither `--live` nor `--allow`; the daemon already decided what may be touched). Policy flags are then refused on the command line, as for any client, and so is `--risky` in either direction: it would not reach the daemon, and an `allow` there would look like a choice. **The daemon's risky mode applies, and its default is `allow`: a replay of an untrusted trace through a daemon has no risky gate unless the daemon was started with `deskhand daemon --risky deny`.** (Replay's own refusal of commit keys, above, is on regardless.)
- A daemon session that is lost during a replay is never replaced: the replay client does not reconnect (`Client::without_reconnect`), and before every read, action or plan it asks `Api::session_was_reset`. If the connection dropped (or a client had replaced the session), nothing more is sent and the run ends with `error` and code `session_reset` (exit 3), because a new session has none of the taint, budgets, undo history or leases the run had built up.
- A **redacted** trace (see `view`) is refused: its typed text was replaced by placeholders.

## Output

The summary and every error message neutralise control characters (ESC, CR, C0/C1, bidi overrides and the like) in anything the trace controls (backend, app names, recorded error codes, titles), so a hostile trace cannot rewrite a line of what you read. `--html` is checked before anything runs: it must not be the trace file itself and must be somewhere a file can go (exit 3 otherwise). If the page cannot be written after the run, the summary and the exit code still come out and the write error goes to stderr. A `--secrets-file` is checked up front, as for `daemon` and `mcp`.

## Report

`deskhand replay t.jsonl --json`:

```json
{"format":"deskhand-replay-report","version":1,
 "trace":{"backend":"fake","scenario":"form-submit@normal","steps":6},
 "mode":{"dry_run":false,"verify":true,"stop_on_diverge":true,"speed":1.0},
 "verdict":"diverged","exit_code":1,"stopped_at":3,
 "steps":[{"i":0,"op":"tree","app":"Pages","action":"read","status":"ok"},
          {"i":1,"op":"act","app":"Pages","action":"append_text","status":"ok","verified":true,
           "resolved":[{"from":"0.0","to":"0.1","role":"AXTextField","title":"Name","how":"unique"}]},
          {"i":3,"op":"act","app":"Pages","action":"click","status":"diverged",
           "reason":"AXButton \"Submit\" is not in the app now",
           "divergence":{"kind":"target_missing","detail":"AXButton \"Submit\" is not in the app now"}}]}
```

`status` is `ok`, `planned`, `skipped`, `skipped_after_divergence`, `diverged`, `refused` or `error`. For a refusal or an error `code` is the engine's error code, and `reason` carries the engine's own detail (which word the risky gate matched, which secret has no binding). The library API is `deskhand_trace::replay_trace(&trace, &mut api, &ReplayOptions)` for anything that implements `Api` (the engine, a client of a daemon); `ReplayReport::to_json`, `render` and `render_html_with_replay` produce the outputs above.

## Limits

- **A blind recording cannot be replayed.** A trace of an agent that used ids without reading the app has nothing to find them by, so every such step is `no_recorded_read`.
- **The starting state is yours to restore.** Replay does not open the right document, log in or put the app in its recorded state. If the app is not there, the first read says so (`not_found`, diverged).
- **Matching is by role, title and ancestors.** A window title that changes between runs (a document name) changes the ancestors and the element will not be found; that is a divergence, not a guess. Elements with no title are matched by role and ancestors alone, so two of them under one parent are ambiguous.
- Window steps are not replayed (above). Typed text and keys go where the caret is, so a replay is only as right as the focus the earlier steps left.
- The gates are the engine's, with the limits `docs/trust.md` lists for each of them. The risky gate is a heuristic on labels, not a boundary.
- Run against a real app once, by hand: a scratch TextEdit session recorded with `daemon --record` and replayed with `--live --allow TextEdit` (launch, File > New, read, append, read: ok, the text area found again at a moved id). Everything else here is tested on the in-memory app and a counting platform wrapped around it.
- A recording is only as replayable as the session was: an agent that used an id without ever reading the app leaves a step with `no_recorded_read`, and an action at a raw screen point is `unreplayable`.
- A recording can be turned into a recipe with `deskhand recipe from-trace` (see [recipes.md](recipes.md)).
- Not done from R7.2: turning a trace into a workflow with presses (a recipe cannot name a button by title). Recipes run on an interval or at a time of day, and on an app's changes, with failure policies through `deskhand scheduler` (see [recipes.md](recipes.md)).
