# Recipes: named, reusable step sequences (R7.7)

A recipe is a TOML file that holds up to 20 steps for one app, with a few typed parameters filled in when it runs. It is the same step vocabulary as `run_steps`, so anything a recipe does, an agent could do with one `run_steps` call; a recipe is what you keep when the steps are worth keeping.

```toml
name = "textedit-append-text"
description = "Add text at the end of the document that is open in TextEdit."
app = "TextEdit"

[params.text]
type = "string"
description = "The text to add at the end"
max_len = 2000

[[steps]]
tool = "append_text"
role = "AXTextArea"
text = "{{text}}"
```

```
deskhand recipe run textedit-append-text --param text="Meeting at 3"
deskhand recipe run textedit-append-text --param text="Meeting at 3" --dry-run
```

A recipe is not a language. It has no loops, no branches on what the app shows and no way to call anything, including another recipe. Its one condition is a step's `when`, which leaves a step in or out by a `bool` parameter the person gives before the run (see Steps); an `expect` can only stop the run, never choose another path. If you need that, drive deskhand from an SDK or a [workflow](plugins.md).

## Commands

| Command | What it does |
| --- | --- |
| `deskhand recipe list` | every recipe on the search path, with where it came from. A file that does not load is listed as `BROKEN` with its first error; a recipe hidden by an earlier one of the same name is marked. `--json` for scripts. |
| `deskhand recipe show <name>` | what the recipe is for, its parameters and rules, and its steps with the placeholders as written. |
| `deskhand recipe validate <file>` | check a file by path (the only command that takes a path). Exit 1 and the reason if it is wrong. |
| `deskhand recipe from-trace <trace> --name <name> [--app A] [--param name=text]... [--keep-ids] [--out file]` | turn a recording (see [replay.md](replay.md), `daemon --record`) into a recipe file, printed or written with `--out` (owner only, never over an existing file). See "From a recording" below. |
| `deskhand record --app <name> --out <file> [--duration SECS]` | watch accessibility change events for one allowed app and write an unreviewed draft recipe (owner only, never over an existing file, never runs it). See "Record by watching" below. |
| `deskhand recipe run <name> [--param k=v]... [--dry-run] [--return-state] [--trust-project-recipes] [--allow-quit] [--allow-risky]` | fill in the parameters and run the steps. `--dry-run` asks `run_steps` for its own plan and executes nothing. `--return-state` prints the app's state after the last step (to read a value back: Calculator's result, a System Settings pane). A recipe with a `quit_app` step (quitting can lose unsaved work; `replay` refuses it unless `--risky allow`) is not run without `--allow-quit`, and one that would run a step marked `risky` (see Steps) is not run without `--allow-risky`; a dry run needs neither flag. |

`--recipe-dir <dir>` (repeatable) adds directories at the front of the search path. `--json` works on `list`, `show` and `run`; `run --json` includes the `source` and `path` of the recipe it ran.

**Search path**, first match wins: `--recipe-dir` directories, `~/.config/deskhand/recipes` (the user), the recipes built into the binary, and last `./recipes` (the project). A name is a plain word (`a-z`, `0-9`, `-`, `_`), never a path, and the file `<name>.toml` must hold a recipe called `<name>`. If the first file found is broken, that is an error: a later recipe of the same name is not used instead, so you never run something other than what you can see.

**Project recipes are the least trusted.** `./recipes` is whatever directory you happen to be in, for example a repository you just cloned, so:

- it comes last: it can never take the place of a built-in or a user recipe. If `./recipes/<name>.toml` has the name of one, `recipe run <name>` is refused with an error that names both paths (the file in `./recipes` and what it would have replaced), even with `--trust-project-recipes`;
- the one exception is a copy: a `./recipes` file that is **exactly** the same text as the built-in (or user) recipe it is named after, line endings aside, is not a shadow. That is what you get running from deskhand's own checkout, whose `recipes/` holds the files the built-ins come from. It is left out of `list` (the built-in is listed once) and `run` uses the built-in, so it needs no flag. One changed byte (a comment, a space, one letter) and it is refused again;
- a recipe found only in `./recipes` is listed and can be shown, but `recipe run` refuses it unless you pass `--trust-project-recipes`. Read it with `recipe show` first;
- naming the directory yourself, `--recipe-dir ./recipes`, is the explicit way to use it: it is then a given directory, searched first, and needs no flag.

`recipe run` prints where the recipe came from (its source and file path) on stderr, and with `--json` in the `source` and `path` fields.

**What gates apply depends on where it runs.** `recipe run` hands the steps to the same engine `mcp` and `daemon` use, so the gates that engine was started with apply, and only those.

- *In process* (the default, and `--fake`): there is no daemon, so **no audit log, no sessions and no per-app leases**. **With no flags there is no policy at all**: every app is allowed, the risky gate is off, there are no limits and the taint guard is off. Ask for what you want: `--allow`, `--deny`, `--risky deny`, the `--max-*` limits, `--taint-guard`, `--clipboard`, `--secrets-file`. The limits count within this one process, so each `recipe run` starts with full budgets. A stop (two Escapes) works as it does for any engine.
- *Against a daemon* (`--daemon` or `--socket`): the daemon's policy, risky gate, budgets, taint guard and audit log apply, and its gate flags are refused on the client as for `mcp`. Each `recipe run` is a new session, so per-session budgets start fresh each time.

`--fake` uses the in-memory TextEdit, for trying a recipe without touching an app.

## File format

Top level, all required except `params`: `name`, `description` (up to 500 characters), `app`, and `[[steps]]`. An unknown key anywhere is an error.

### Parameters

`[params.<name>]`, names are lowercase letters, digits and `_`, starting with a letter. Up to 16.

| Key | Applies to | Meaning |
| --- | --- | --- |
| `type` | all | `string` (default), `int` or `bool` |
| `description` | all | shown by `show` and in a missing-value error |
| `default` | all | makes the parameter optional; it must satisfy the parameter's own rules |
| `required` | all | true unless there is a default. `required = true` with a default is an error; `required = false` with no default means an empty string and is only for strings |
| `max_len` | string | at most this many characters (1 to 2000) |
| `choices` | string | the only values allowed |
| `allowed_chars` | string | every character must be one of these |
| `multiline` | string | allow newlines and tabs in a value (default: not allowed, see below) |
| `min`, `max` | int | inclusive bounds |

Every value, whatever its rules, is at most **2000 characters**, and may not contain a control character. **A string value is one line by default**: a newline in text a step types would press Return, and a tab moves to the next field, so a value cannot do that unless the recipe author opts in with `multiline = true` on that parameter (the built-in TextEdit recipes do; the Finder and Calculator ones do not). Even then a newline is only accepted where it will be typed (`text`), never in a title or a menu path. Ints are written back as plain decimals; bools are `true` or `false`. Values come from `--param name=value` (split at the first `=`); naming a parameter the recipe does not declare is an error.

### Steps

Each `[[steps]]` table has `tool` and that tool's arguments, exactly as `run_steps` takes them (see [tools.md](tools.md)): `press`, `append_text`, `set_value`, `type_text`, `type_secret`, `press_key`, `perform`, `menu_action`, `undo`, `launch_app`, `activate_app`, `click_at`, `hover`, `drag`, `scroll`, `manage_window`. A step does not repeat the app: the recipe's `app` is used. A step may name `app` only if it is the same app. A recipe works on one app.

Two optional step fields, neither of which adds a condition or a loop:

- `when = "<name>"` names a declared `bool` parameter: the step runs only when that parameter is `true` (any other value leaves it out). `calendar-create-event` fills in a form and stops before Save unless `--param confirm=true`. The recipe is checked with every `when` parameter both `false` and `true`, and must keep at least one step either way. `when` takes a parameter name, never a `{{placeholder}}`.
- `risky = true` marks a step that saves, sends, renames or removes something whose label the risky-action gate would not catch (Calendar's `Save`, Finder's `File > Rename` and the Return that ends it), or one it would and that the recipe wants to say out loud (Finder's `Move to Trash`). A marked step needs two say-sos, and each is checked with the parameters filled in, so a marked step that a `when` leaves out needs neither:
  1. **The person's, for this run:** `recipe run` refuses a recipe that would run a marked step unless `--allow-risky` is given (as `--allow-quit` is for a quit; a dry run needs no flag and says which steps are marked). A schedule or a trigger never runs one (see "On a schedule").
  2. **The engine's gate, at the step:** `run_steps` asks the engine for the risky-action mode that applies to this session at that moment (`--risky`, raised to `deny` while `--taint-guard enforce` holds a tainted session; over a daemon, method `risky_mode`) and runs the step only under `allow`. Under `deny` it is refused with `risky_blocked`; under `ask` with `approval_denied`, because a marker has no approval to hold (the person can do it themselves, or run it under `--risky allow`); and a backend that cannot say its mode (an older daemon) refuses it too. A refused step is never sent, and the batch stops there. The dry run forecasts the same refusal.

  Where a refusal shows: in the tool result (and `recipe run`'s output), as the stopping step with its code and reason. Against a daemon, the audit log holds the batch's `batch.end` line with `failed_at=<step>`, but no line for the refused step itself, because it never reached the engine; for the same reason it is not counted in the engine's `risky_blocks` metric, which counts only actions the gate itself refused.

Two `expect` keys exist for checks like Finder's, beyond what the tool descriptions list: on `element_exists` / `element_absent`, `selected = true` (the element is selected, or inside a selected element; macOS reports selection on rows only) and `exact = true` (`text` must be the whole title or value, case included; without it `text` matches a part in any case; `exact` without `text` is refused). The same parser serves `run_steps` and every action's `expect`, so an agent may send them too, but they are not in the MCP schema text (the tool list stays as it was): they are written for recipes.

`return_state`, `state_mode` and `dry_run` are not allowed in a step: the person asks for a dry run or state read (`--dry-run`, `--return-state`), a recipe cannot.

### Placeholders

`{{name}}` (spaces inside are fine) puts a parameter's value in. It is allowed in exactly these places:

- a step's `text`
- a step's `title`
- an item of a `menu_action` `path`
- the `text` or `title` an `expect` looks for

A parameter used in a menu `path` item, a `title` or an `expect`'s `title` picks *what is acted on*, so it must declare `choices`, a fixed list: otherwise the recipe is refused at load. (`text`, which is typed or looked for, takes any value that meets the parameter's rules.)

It is refused everywhere else, at load time: `tool`, `app`, `key`, `verb`, `id`, `role`, `op`, `name` (the secret to type), coordinates and so on are written out in the recipe, so a value can never decide which tool, key, verb, element, window operation or secret a step uses. There is no escape for a literal `{{`; if you need one typed, pass it as a value.

## What is checked, and when

Everything is checked before any app is touched, when the file loads (`validate`, `show`, `list` and `run` all do this):

- the file is a regular file (not a directory, pipe or device), opened once and read through a hard 64 KiB cap whatever size the file system reports, valid UTF-8 and TOML, with only known keys;
- the name is a plain word, the app is a plain name and not a placeholder; the description, parameter descriptions, choices, allowed characters and the app contain no control or invisible characters (ESC, bidirectional and zero-width marks and the like), because they are printed later;
- 1 to 20 steps (the `run_steps` cap), each with a known tool. `run_steps`, and anything that would call a recipe, is refused as recursion;
- each step has only the fields its tool takes;
- every placeholder is in a data field, is well formed, and names a declared parameter, and every declared parameter is used;
- the recipe is filled in with sample values and each step passes `run_steps`' own checker (the same code, so "valid in a recipe" and "valid in `run_steps`" cannot drift apart: a bad key, an unknown verb, an `expect` that selects nothing).

At run time the values are checked against their rules, the steps are filled in again, the result must pass `run_steps`' checker again, and only then is anything sent.

## How a value is put in

The steps are filled in as a structure, not by building text and parsing it: only the data fields above are touched, the value is inserted once and never read for placeholders again, and the result is compared with the template (same keys, same tool, same shape) before it is used. So a value that is `{{other}}`, a JSON fragment such as `x","tool":"press","id":"0.0`, a tool name, an app name, or several lines of text is just that text, typed or looked for as a string. There is no value that adds a step, changes a tool or reaches another app. A filled-in field is also capped at 8000 characters, so a template with many placeholders cannot add up to more than one field should hold.

## How a recipe runs, and what it cannot do

`recipe run` sends one `run_steps` call, nothing else. Whatever gates the engine has apply to every step as they do to a single call: the policy (a recipe for an app that is denied, or not allowed, is refused at its first step), the risky-action gate, budgets, the taint guard and the user's stop, and, against a daemon, the audit log. See "What gates apply" above for what an in-process run has and does not. A recipe has no way to grant itself a permission, switch a gate off, or run anything outside the step list. It cannot name a second app: the loader checks that no step names an app other than the recipe's own, and that no value can. That is a check on the file, **not a runtime guarantee** about what the steps do: the engine is simply given the steps, it does not know which app a recipe was "for", and what a step touches is up to the tool (a pointer click, a key sent to whatever has the keyboard, a menu item that opens another app). The behaviour of `run_steps` is unchanged: all steps are checked first, they stop at the first failure, earlier steps are not undone, and a recipe step's own `expect` stops the batch if unmet. A `--dry-run` says what each step would do against the app as it is now, and cannot forecast a step that depends on an earlier one's effect.

What this does not promise:

- A recipe is only as safe as its steps. A recipe cannot do more than `run_steps` can, but `press`, `type_text` and `menu_action` can still do what their steps say. Use `--allow`, `--risky deny` and the budgets as you would for an agent, and remember that an in-process run with no flags has no policy.
- A project recipe is refused unless trusted, but `--trust-project-recipes` and `--recipe-dir ./recipes` are exactly the decision to run what that directory says. Read it first. A file you installed in `~/.config/deskhand/recipes` is trusted as much as you trust that directory.
- What is printed is made safe, not what is typed: a value goes where the recipe puts it, even if that is a terminal. The shipped recipes are for apps with no shell.
- A parameter value is data, but it is still typed where the recipe types it: a recipe that types `{{text}}` into a terminal types whatever the value says. The recipes shipped here are for apps with no shell.
- Menu titles, element roles and keys are written for one version of an app and a language; a recipe can stop working after an update or on another language's system. It fails with a normal `run_steps` error, nothing is retried.

## From a recording

```sh
deskhand daemon --record ~/traces            # an agent (or you, through a client) does the task once
deskhand recipe from-trace ~/traces/deskhand-<time>-<session>.jsonl --name my-note --param who="the text I typed" --out ~/.config/deskhand/recipes/my-note.toml
deskhand recipe run my-note --param who="something else" --dry-run
```

The result is an ordinary recipe, checked by the same loader as every other (it is parsed before anything is printed), so what comes out is something `recipe run` accepts and the same gates apply. Nothing here touches an app.

- **What becomes a step:** the actions that succeeded in the recording: `append_text`, `set_value`, `type_text`, `type_secret` (the secret's name only), `press_key`, `menu_action`, `undo`, `launch_app`, `activate_app`. A step that failed or was refused is left out and listed on stderr.
- **How an element is named:** `append_text` and `set_value` find their target by its role in the last read the recording holds (and its title, when the role alone is not enough), only when that names exactly **one** element there. When it names several the command stops and says so: a recipe's `press` and `perform` can only take an `id`, which is a position in one old read and can aim at something else after the app changes. A `press` or `perform` is therefore refused too, and the message points at `deskhand replay`, which finds the element again by role, title and ancestors. `--keep-ids` writes the recorded ids anyway, and says so in the recipe's description and on stderr; check those steps with `--dry-run`.
- **Parameters:** `--param name=text` makes the text `text` a parameter wherever the recording typed it (`append_text`, `set_value`, `type_text`), longest first, in one pass; its recorded value becomes the default, so `recipe run` with no `--param` repeats the recording. A text that appears nowhere is an error, not a parameter that changes nothing. Only typed text can be a parameter, as for any recipe.
- **Refused:** a quit (also `cmd+q` and its spellings and a menu item that begins with Quit: neither `--allow-quit` nor the risky gate would see a keystroke or a menu path), a pointer action, a window step, a redacted trace, steps for more than one app, more than 20 steps, a trace of over 10,000 steps, an empty result, an app name with characters outside ASCII unless `--app` confirms it (a lookalike letter can name another app), and text that would not come back out of the recipe as it was typed (typed text that looks like a placeholder).
- **A read that was only part of the app** (a dialog scoped it, or nodes were cut) never makes a role "unique": the run-time match takes the first one in whatever the app shows then. Closed menus, which every read folds, do not count as partial. The recording's last read of the app is what is used; an action that changed the window since (a menu, a new document) leaves it stale, which is another reason to run the result with `--dry-run` first.
- **Privacy:** the recipe holds what was typed in the recording, a parameter's default included. Treat the file as private as the recording was.
- **Checked live:** a scratch TextEdit session was recorded, converted and run again with another value (dry run, then for real). A real recording that touches several identical elements (a document window next to a few other text areas) is refused until you narrow it.

## Record by watching

```sh
deskhand record --daemon --app TextEdit --out ~/.config/deskhand/recipes/draft.toml --duration 20
deskhand recipe validate ~/.config/deskhand/recipes/draft.toml
deskhand recipe run draft --daemon --param textarea="something" --dry-run
```

`deskhand record` subscribes to accessibility change events for the named app through the same daemon and policy gates as `deskhand watch` (and `watch_events`), maps what it observes conservatively into an **unreviewed draft** TOML recipe file, and writes it with owner-only permissions (`0600` on Unix) without ever overwriting an existing file or running the recipe.

- **Opt-in and policy:** the person runs `deskhand record` explicitly each time, naming `--app <name>` and `--out <file>` (and optionally `--duration SECS` or `--name <name>`). With `--daemon` or `--socket`, the daemon's `--allow`, `--deny`, and audit log gate the subscription and tree reads.
- **Conservative event mapping:**
  - `focus_changed` on a focusable control -> `perform` with `role`, `title` (when present), and `verb = "focus"`, unless the next step edits or presses that same element (the edit or press does the focusing, so the focus is not a step of its own).
  - `value_changed` in a text control (`AXTextField`, `AXTextArea`, `AXComboBox`, `AXSearchField`) -> `set_value` with `role`, `title` (when present), and `text = "{{param}}"`, declaring `[params.<param>]` with **no `default`**. Consecutive edits in the same field collapse into one step; going back to a field later adds a step that **reuses its parameter** (one parameter per field, not `email_2`).
  - `value_changed` on a pressable/toggle control (`AXButton`, `AXCheckBox`, `AXRadioButton`, `AXSwitch`, `AXMenuItem`, `AXTab`, `AXDisclosureTriangle`) -> `press` with `role` and `title` (when present). On macOS a plain button sends no `value_changed` when it is clicked (a check box, radio button or disclosure triangle does), so a click on a push button is usually **not** in the draft: add it by hand while reviewing.
- **Never by recorded id, and never ambiguous:** recorded element `id`s are never written to the draft. Every step must uniquely resolve by `role`, `title`, and ancestors in the app's UI tree; anything ambiguous, missing, or informational (`window_created`, `title_changed`, `element_destroyed`, `overflow`) is dropped.
- **Uniqueness is judged on the whole app:** every read `record` makes asks for the app with its menus, which on each backend means no off-screen pruning, no visible-rows cut of long lists and no dialog scope. A compact read (what `read_tree` gives by default) leaves those out, so a title seen once in it can be one of several (a second "Done" check box further down a list). If even the whole read was cut (the depth limit, or the 2,000-node budget on macOS), no step is trusted from it and each is dropped with that reason, the same rule as `recipe from-trace`. An app whose menus are large enough to use the budget up can therefore record nothing; the header says so.
- **No secrets or typed values on disk:** password and secure fields are dropped entirely, clipboard text is never read, and recorded field values are replaced by `{{param}}` placeholders without defaults so secret-looking strings never reach the file. A field is a password field when its role says so (`AXSecureTextField`), when a text control is titled `password`/`passcode`, or when **the backend marks the event `secure`**: on every real backend a password field is an `AXTextField` and is often labelled "PIN" or not at all, so each backend says it at the source (macOS: the `AXSecureTextField` subrole; Linux: AT-SPI `password text`, or an entry whose text is only bullets; Windows: UI Automation `IsPassword`). The flag travels with the event over the daemon socket and shows in `deskhand watch --json` (`"secure": true`, absent otherwise).
- **Reviewable header:** the file begins with a comment noting that it is an unreviewed draft and listing the dropped events and why, then passes `Recipe::parse` so the output is guaranteed to pass `deskhand recipe validate`. A real event stream is noisy (each scroll tick is a `value_changed` on a scroll bar), so drops of the same kind on the same element share one line (`... (and 499 more like it)`), overflow notices are summed on one line, and at most 50 distinct lines are listed, followed by a count of the rest.
- **Reviewing a draft:** read the header first (what was left out and why), then each step: add the presses the stream could not show, remove focus steps you do not need, give each parameter a better description, and run it with `--dry-run` before running it for real.
- **Checked:** unit tests in `crates/recipes` (exact TOML, secure-flagged `AXTextField`s dropped, partial reads, noise counting and the bound, parameter reuse) and `crates/cli` (a scripted fake bus, the policy gate, a list whose compact read hides a duplicate), the backends' event translation on mocks (`crates/platform-linux`, `crates/platform-windows`: password events say `secure`, ordinary ones do not), the flag across the RPC layer (`crates/rpc`), and an end-to-end test against a `--fake` daemon (`crates/cli/tests/record_e2e.rs`). The live check kit's `r7.9-record` (`docs/live-checks.md`) ran once on a Mac in #190 against TextEdit and passed (draft written, no typed text, validates); the macOS `secure` flag on a real secure field, and every Linux and Windows path, have not been run on a real desktop.

## On a schedule

A schedule runs a recipe every so often, through a daemon, with a rule for what a failure means. It is a small file, `~/.config/deskhand/schedules/<name>.toml` (or any directory, with `--schedule-dir`):

```toml
recipe = "textedit-append-text"
every = "30m"             # 1m to 30d: a number and s, m, h or d. Or, instead of every, a time of day:
# at = "09:00"            # 24 hour HH:MM in this machine's local time (macOS and Linux)
# days = ["mon", "fri"]   # with at only; mon..sun; omitted means every day
on_failure = "retry"      # pause (the default) | skip | retry
retries = 2               # retry only: 1 to 3, default 2
retry_delay = "1m"        # retry only: 5s to 10m, default 30s
max_failures = 3          # skip and retry only: failed runs in a row before it is paused (1 to 10, default 3)

[params]
text = "still here"
```

```sh
deskhand daemon --allow TextEdit --risky deny --audit ~/deskhand-audit.jsonl   # the policy for every unattended run
deskhand schedule validate ~/.config/deskhand/schedules/nightly.toml
deskhand schedule run nightly --daemon --dry-run    # what it would do, once, now
deskhand scheduler --daemon                         # run every schedule when it is due (Ctrl-C stops it)
deskhand schedule list                              # which are running or paused, and why
deskhand schedule resume nightly                    # after fixing what made it fail
```

| Command | What it does |
| --- | --- |
| `deskhand scheduler (--daemon \| --socket p) [--for SECONDS]` | the loop. Reads every `*.toml` in the schedule directory once, at start, and runs each when it is due. A file that does not load is reported and skipped; no usable schedule is an error. One scheduler per directory (a second says so and exits). |
| `deskhand schedule list [--json]` | each schedule, `running` or `PAUSED: <why>`, and its policy. |
| `deskhand schedule validate <file>` | the file, the recipe it names and the parameters, checked. Nothing runs. |
| `deskhand schedule run <name> [--dry-run]` | one run now, through the daemon, printed. It is logged as `manual` and does not count as one of the schedule's runs: it neither pauses a schedule nor clears a failure. |
| `deskhand schedule resume <name>` | clear a pause and the failure count. A running scheduler notices within a few seconds (a paused schedule waits a full `every` before its next run; a running one just starts counting failures again from zero). A `resume` that lands while a run is in flight may be overwritten by that run's result: run it again. |

**Everything runs through a daemon**, so its `--allow`, `--deny`, `--risky`, budgets, taint guard, approvals and audit log apply to each unattended run exactly as to an agent's. `schedule run` and `scheduler` refuse to start without `--daemon` or `--socket`: there is no in-process way to schedule. Each attempt is its own session.

**Rules that make unattended runs safe enough to allow:**

- **A time of day (`at`) is read on the wall clock, in the machine's local time.** `at = "09:00"` runs at 09:00 on the clock, on the days in `days` (every day if omitted), and the clock changes of daylight saving are followed (an `at` that falls in the hour a change skips runs an hour later). It needs the local time zone, so it is not available on Windows yet (such a schedule is `BROKEN` there and says so); use `every`. A schedule is `every` or `at`, never both. **A time that went by is not made up**: if the machine was asleep at 09:00 and wakes at 09:40, the run is skipped (more than 5 minutes late), logged as `missed`, and the next time is waited for. A start never runs at once. A retry (`on_failure = "retry"`) waits its `retry_delay` and then the schedule goes back to its time of day.
- **A start never runs at once, and a missed run is not made up.** The first run is `every` after the scheduler starts, and each later run is `every` after the one before. If the scheduler was off, nothing is made up. The interval is counted on the system's monotonic clock, which on macOS and Linux does not advance while the machine sleeps: a run due during sleep comes later than its wall-clock time, never twice.
- **A failure never repeats an action.** A recipe that stops at step 3 has already done steps 1 and 2, so running it again would type the text twice. `retry` therefore tries again only a run that **stopped at step 1** with a code that says nothing was done and that waiting can fix: `user_active` (the person was using the machine), `locked`, `rate_limited`, `not_found`. Any other failure, or the same code at a later step, counts as a failed run at once.
- **A refusal is a failure, never a puzzle to wait out.** `policy_blocked`, `risky_blocked`, `tainted`, `permission_denied`, `approval_required`, `verify_failed`, `timeout` and the rest are not retried. A schedule never waits for an approval: a parked action is a failed run.
- **The person's stop holds a run; it does not fail it.** While Escape-twice is in force the run is skipped, not counted, and tried again at the next time.
- **A schedule that keeps failing stops.** `pause` pauses at the first failed run. `skip` and `retry` log a failed run and carry on, and pause after `max_failures` failed runs in a row (a success resets the count). A paused schedule stays paused, across restarts, until `schedule resume`. A damaged state file also means paused, never "run".
- **A schedule never quits an app, never runs a risky step and never uses a project recipe.** A recipe that can quit an app can lose unsaved work, so a schedule naming one is refused: a `quit_app` step, a `cmd+q` key, a menu item that begins with Quit, judged with the schedule's parameters filled in. So is one that would run a step marked `risky` with those parameters (Finder's Move to Trash and Rename always; Calendar's Save only with `confirm = true`): it needs a person's `--allow-risky` each time. Triggers follow the same rule. Recipes come from `--recipe-dir`, `~/.config/deskhand/recipes` and the built-ins only; `./recipes` is whatever directory the scheduler happened to start in. The recipe and parameters are checked again before every run, so an edited recipe that no longer fits is a failed run.
- **The log has no parameter values.** `<schedule dir>/.state/schedule-log.jsonl` (rotated at 4 MiB) has one line per attempt: time, schedule, recipe, attempt, outcome, error code, and the first line of the failure (cut to 200 characters). What the recipe typed is in the daemon's audit log, which is where it is governed. `.state` is owner-only, a schedule directory that others can write to is refused (anything put there would run unattended), and a state file that cannot be saved stops the scheduler rather than run on a count that is lost.

**Not here yet:** reloading schedule files without a restart, and an `at` schedule on Windows.

**Checked:** the state machine, files and loop on the in-memory app, and the real binary against a `--fake` daemon: a run goes through the daemon's policy (`--deny` makes it `policy_blocked`), nothing runs at start, a paused schedule stays paused, one scheduler per directory. Live, on a scratch TextEdit through a real daemon (`--allow TextEdit --risky deny`): `schedule run` and a scheduled run of `textedit-new-document` (the scheduler's first run came 64 s after it started, `every = "1m"`), both logged, state files `0600`, the front app unchanged. Not run on a real app: a failing or retried run, and a long unattended run.

## When something changes

A trigger runs a recipe when an app changes. It is a small file, `~/.config/deskhand/triggers/<name>.toml` (or any directory, with `--trigger-dir`):

```toml
recipe = "textedit-append-text"
watch = "Notes"              # the app whose changes are watched
on = ["value_changed"]       # optional; value_changed, title_changed, window_created, focus_changed, element_destroyed. Default: any
contains = "urgent"          # optional: text the change's value or title must contain, in any case
cooldown = "30s"             # 5s to 1h, default 30s
max_per_hour = 20            # 1 to 120, default 20
on_failure = "pause"         # pause (default) | skip
max_failures = 3             # skip only: failed runs in a row before it is paused (1 to 10)

[params]
text = "something urgent changed"
```

```sh
deskhand trigger validate ~/.config/deskhand/triggers/urgent.toml
deskhand trigger run urgent --daemon --dry-run      # what it would do, once, now
deskhand scheduler --daemon                          # also serves every trigger (and every schedule)
deskhand trigger list                                # running or paused, and why
deskhand trigger resume urgent
```

`deskhand scheduler` is the one long-running command for both: it runs schedules when they are due and triggers when an app changes, through the daemon, so the daemon's `--allow`/`--deny`, `--risky`, budgets, taint guard, approvals and audit log apply to every automatic run. Which apps may be **watched** is the daemon's policy too (a trigger whose app is denied is not run and says so). `trigger run` is a manual run, logged as `manual`, and counts for nothing.

**Rules that keep an automatic run from running away with the machine:**

- **What changed never reaches the recipe.** A change's text comes from the watched app, so from whoever wrote it. The parameters are fixed in the file. An event can start a run; it cannot put a word into it, choose the recipe, or pick the app it acts in. The log keeps the *kind* of change, never its text, and no parameter.
- **A trigger cannot trigger itself for long.** Events during a run and for `cooldown` after it are ignored, and events that queued up during a run are thrown away when it ends. If it still fires `max_per_hour` times in an hour it is **paused**, not slowed: that is almost surely a recipe feeding itself. Fix what it changes, then `trigger resume`.
- **A recipe that acts in the app it watches needs a filter its own typing does not pass.** Typing is a value change, so `contains` is required (or an `on` that names only window, focus or destroy changes), and a `contains` that one of the recipe's own parameters contains is refused. A filter makes a loop unlikely, not impossible (two triggers that act in each other's apps can feed each other); the cap catches the rest.
- **A failure stops it, as for a schedule.** `pause` pauses at the first failed run; `skip` pauses after `max_failures` in a row. There is **no retry**: the moment that started it has passed. A refusal is a failure. The person's stop (Escape twice) holds a run without counting. A paused trigger stays paused across restarts until `trigger resume`; a damaged state file means paused.
- **Nothing is made up.** Only changes heard while the scheduler runs count. The scheduler stops (and says so) if the daemon connection closes, rather than sit deaf; that ends its schedules too, so run it under something that starts it again. Changes a schedule's run made while it ran are not acted on, and a run's queued changes in other apps are kept for their own triggers.
- **A watched app that is not running yet** is waited for: the trigger is tried again every 30 s. **An app that quits and reopens** may leave the watch dead, and the scheduler cannot tell: restart it after that. `value` is the tail of the text (about 80 characters), so `contains` is at most 80 characters.
- The hourly cap and the cooldown are counted in memory: a restart starts them again.
- **No quitting, no project recipes, no unsafe directory**, exactly as for a schedule. The recipe and parameters are checked again before every run.
- State and the log (`<trigger dir>/.state/trigger-log.jsonl`) are owner-only; a state that cannot be saved stops the scheduler.

**What an event is:** the daemon's change events (`deskhand watch <app>` prints them): a value changed, a title changed, a window created, focus moved, an element destroyed. `value` is a tail snippet of the text and `title` an element's title; `contains` looks at those two only. How much a given app reports depends on the app and the platform; run `deskhand watch <app>` first to see what it says.

**Checked:** the decision logic and files on the in-memory app, and the real binary against a `--fake` daemon (a matching change runs the recipe once through the daemon, a second inside the cooldown does not, a denied app is not watched, the log holds no event text). Live, on a scratch TextEdit through a real daemon (`--allow TextEdit --risky deny`): an unrelated change ran nothing, a change containing the filter ran `textedit-append-text` once (and the recipe's own typing was dropped as an echo), and a second matching change inside the cooldown ran nothing; the front app did not change. Not run live: a failing run, the hourly-cap pause, and an app other than TextEdit.

**Not here yet:** passing anything from the event into the recipe (deliberately: see above), reloading trigger files without a restart, and triggers on a time of day.

## The built-in recipes

Built into the binary from [`recipes/`](../recipes) (a project or user recipe of the same name wins). All are macOS apps that ship with the system, none uses `quit_app`, none runs a shell, and none types a secret or moves a window.

| Name | App | What it does |
| --- | --- | --- |
| `textedit-new-document` | TextEdit | start a new empty document (`File > New`) and type text into it, checked. Nothing is saved. |
| `textedit-append-text` | TextEdit | add text at the end of the open document (`append_text` reads it back itself) |
| `textedit-replace-text` | TextEdit | replace the whole text of the open document, checked (the `undo` tool takes it back) |
| `open-file-in-app` | TextEdit | **file picker (R3.10):** `File > Open…`, `cmd+shift+G` (Go to Folder), set the path, Return, check the panel's `Open` button is there, press it, check the panel is gone |
| `save-file-as` | TextEdit | **file picker (R3.10):** `File > Save…` on a document that has never been saved (on a saved one it saves in place and no panel opens; the next check then fails), `cmd+shift+G` (checked: the panel's `Save` button is shown), set the folder, Return, set `Save As:`, press `Save`, check the panel is gone |
| `finder-open-folder` | Finder | `Go > Go to Folder…`, type a path (checked), Return: opens a window, changes no file |
| `finder-reveal` | Finder | Go to Folder with `folder/name`; checks the Go to Folder field is gone and a selected row shows `name`. Finder is expected to open the folder with the item selected (to confirm live). Changes no file |
| `finder-new-folder` | Finder | open `folder`, `File > New Folder`, type the name, Return, check it is shown |
| `finder-rename` | Finder | **risky:** select `folder/name` (Go to Folder, checked as below), `File > Rename`, type `new_name`, Return, check it is shown. `File > Rename` and the Return that renames are both marked `risky`, so a refusal (`--risky deny` or `ask`) comes before Finder is in rename mode, where a typed name would be committed when focus moves away; needs `--allow-risky` |
| `finder-duplicate` | Finder | select `folder/name` (checked as below), `File > Duplicate`, check a copy is shown |
| `finder-move-to-trash` | Finder | **risky:** select `folder/name` (checked as below), `File > Move to Trash` (marked `risky`, and `move to trash` is also a rule of the risky gate), check it is gone. Needs `--allow-risky`; refused under `--risky deny` or `ask`. Finder's Put Back takes it out of the Trash |
| `calculator-compute` | Calculator | clear (`Escape`), type a sum (only digits, `+ - * / . % ( )` and spaces), Return; `--return-state` reads the result |
| `system-settings-open-pane` | System Settings | **read-only:** `View > <pane>`, the pane one of a fixed list (`choices`); `--return-state` reads its values. No step types, presses or sets anything |
| `calendar-create-event` | Calendar | `File > New Event`, set title, date and time (each checked); stops before Save unless `--param confirm=true`, and the Save step is marked `risky` (so it also needs `--allow-risky`, and the gate applies) |
| `mail-compose-draft` | Mail | `File > New Message`, set To, Subject and body (each checked). **Never sends:** the recipe has no press and no key step at all (Send is a button, and `cmd+shift+D`); a test refuses any step text containing "send" or a label the risky gate matches |

None uses `quit_app` or a pointer action, none runs a shell, types a secret or moves a window, and every step that changes something has an `expect`, or (a menu choice, which takes none) is followed by a step that has one; the one exception is `textedit-append-text`, kept as it was (its `append_text` reads its result back itself). Two steps exist only to carry a check: `press_key Escape` after Finder's Duplicate and Move to Trash changes nothing there.

**Finder: the item must be selected before the menu choice.** `finder-reveal`, `finder-rename`, `finder-duplicate` and `finder-move-to-trash` act on whatever Finder has selected, so the Return that closes Go to Folder carries two checks, and the run stops there unless both hold: the Go to Folder field (an `AXTextField` holding `folder/name`) is gone, and a file-list name field is selected (or inside a selected row) and is exactly `name`: `element_exists = { role = "AXTextField", text = "{{name}}", selected = true, exact = true }`. The role is what keeps a sidebar favourite of the same name out: a sidebar row's name is static text, a list row's name is an editable `AXTextField` (that is how the fake models Finder; if Finder's list name cell has another role, the check fails and the recipe stops, which the owner's checklist would show). If Go to Folder fails (no such path, the field stays open, the wrong item or a look-alike is selected, only a sidebar row of that name is selected), the menu step is never sent. Limits: only rows report selection, so in icon view (no rows) the check fails and the recipe stops without acting (use list or column view); with Finder's "Show all filename extensions" off a row shows `notes`, not `notes.txt`, and the recipe stops too; the check does not require that only one row is selected; and **a selected row of the same name in another Finder window also satisfies it** (the tree says nothing about which window is in front), while the menu acts on the front window. Go to Folder on a folder opens it instead of selecting it, so for a folder the front window usually has nothing selected; with a second window that has that name selected, Move to Trash could then act on whatever the front window has selected. So close other Finder windows before running these recipes. Go to Folder's own closing is checked by its field (the typed path) being gone, not by a sheet: `expect` takes one `element_absent`, and the typed path is the more specific of the two. `finder-new-folder` checks that the field is gone and a window is shown before `File > New Folder`.

**Why `save-file-as`'s Save is not marked risky.** It writes a new file under a name and folder the person gives, which is what they asked for, and it cannot overwrite: when the name is taken the panel asks to Replace, the recipe never presses that, and its last check (the panel is gone) fails. So it needs no `--allow-risky`, and the risky gate's own rules still apply to its steps as to any call.

**Picker flows (R3.10).** Each step works on the panel through the engine's dialog scoping (a sheet in front scopes what a `role` finds), so `set_value` with `role = "AXTextField"` lands in the Go to Folder field. `cmd+shift+G` is a `cmd` chord: on an app that is not in front it is refused with `foreground_required` (the in-process `recipe run` has no `--foreground`), so either bring TextEdit forward yourself before the run, or run through a daemon started with `--foreground allow` (or `ask`) and `recipe run --daemon`. `save-file-as` stops at its last check, without pressing anything more, if the name is taken (the panel asks to Replace) or the folder does not exist. For a web page's file field use `browser_upload_file`; `file_picker_state` / `file_picker_choose` are the agent's tools for one Open panel and are not steps.

**What has and has not been checked.** In the repository: every recipe loads, passes `deskhand recipe validate` (a test runs the real binary on each file and checks the count against the built-in list), plans on a dry run and runs to the end against a fake app with a scripted tree per recipe, and is refused when policy denies its app (`crates/recipes/tests/builtin.rs`, `crates/cli/tests/recipe_e2e.rs`). The safety rules have their own tests: Move to Trash is refused under `deny` and `ask` before anything is trashed (marker and label each on their own), Calendar never presses Save without `confirm=true` even with no gate, Mail never presses Send, and a marked step is refused when the taint guard raises the gate mid-session or the backend cannot say its mode (`crates/mcp/tests/run_steps_risky.rs`). **None of the recipes added for R3.10 and R7.7 has been run against the real app.** Menu titles (`Rename`, `Move to Trash`, `New Event`, `New Message`), Calendar's and Mail's field titles (`Title`, `Date`, `Time`, `To:`, `Subject:`, a body that is an `AXTextArea`), the Save panel's `Save As:` field and whether background typing reaches each app are what the fake was told, not what macOS shows; the owner's live checklist is in [manual-tests.md](manual-tests.md). Earlier, `textedit-new-document` and `textedit-append-text` ran live through a schedule and a trigger (see those sections).

## Limits

| What | Limit |
| --- | --- |
| recipe file | 64 KiB |
| steps | 20 (the `run_steps` cap) |
| parameters | 16 |
| one parameter value | 2000 characters (less if `max_len` says so) |
| one filled-in field | 8000 characters |
| name | 64 characters, `a-z 0-9 - _` |
| description | 500 characters |

## Writing one

1. Do the task once by hand with `read_tree`, then write the steps with `role` and `title` rather than ids where the UI will change.
2. `deskhand recipe validate ./my-recipe.toml`.
3. Put it in `~/.config/deskhand/recipes/<name>.toml` (or in `./recipes/`, which then needs `--trust-project-recipes` or `--recipe-dir ./recipes` to run, and may not reuse a built-in's name), and `deskhand recipe run <name> --param ... --dry-run`.
4. Run it for real against a scratch document with `--allow <the app>` and, if it presses buttons, `--risky deny`.

**Windows: a `focus` step needs the app in front.** `perform` `focus` (UI Automation `SetFocus`) brings the app's window forward, so on Windows it answers `foreground_required` for an app that is not in front, unless the run has a `--foreground` rule that brings it forward for that one step. A recipe that focuses a field and then types therefore stops at the `focus` step when the app is in the background; to write into a plain edit field in the background use `set_value` or `append_text` with the field's id (no focus needed). See `docs/focus.md`.
