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

A recipe is not a language. It has no conditions, no loops and no way to call anything, including another recipe. If you need that, drive deskhand from an SDK or a [workflow](plugins.md).

## Commands

| Command | What it does |
| --- | --- |
| `deskhand recipe list` | every recipe on the search path, with where it came from. A file that does not load is listed as `BROKEN` with its first error; a recipe hidden by an earlier one of the same name is marked. `--json` for scripts. |
| `deskhand recipe show <name>` | what the recipe is for, its parameters and rules, and its steps with the placeholders as written. |
| `deskhand recipe validate <file>` | check a file by path (the only command that takes a path). Exit 1 and the reason if it is wrong. |
| `deskhand recipe run <name> [--param k=v]... [--dry-run]` | fill in the parameters and run the steps. `--dry-run` asks `run_steps` for its own plan and executes nothing. |

`--recipe-dir <dir>` (repeatable) adds directories at the front of the search path. `--json` works on `list`, `show` and `run`.

**Search path**, first match wins: `--recipe-dir` directories, `./recipes` (the project), `~/.config/deskhand/recipes` (the user), then the recipes built into the binary. A name is a plain word (`a-z`, `0-9`, `-`, `_`), never a path, and the file `<name>.toml` must hold a recipe called `<name>`. If the first file found is broken, that is an error: a later recipe of the same name is not used instead, so you never run something other than what you can see. Because `./recipes` is searched from the current directory, `recipe run` on a name you did not write yourself deserves a `recipe show` first (it prints where the recipe came from, and `run` says so on stderr).

`recipe run` works like `mcp` and `daemon` in how it acts: in process it takes the engine's gates as flags (`--allow`, `--deny`, `--risky deny`, `--max-actions-per-minute` and the other limits, `--taint-guard`, `--clipboard`, `--secrets-file`), and with `--daemon` or `--socket` it runs on the daemon, which owns the policy (the gate flags are refused there, as for `mcp`). `--fake` uses the in-memory TextEdit, for trying a recipe without touching an app.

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
| `single_line` | string | no newline or tab |
| `min`, `max` | int | inclusive bounds |

Every value, whatever its rules, is at most **2000 characters**, and may not contain a control character other than newline and tab. A newline is only accepted where it will be typed (`text`), never in a title or a menu path. Ints are written back as plain decimals; bools are `true` or `false`. Values come from `--param name=value` (split at the first `=`); naming a parameter the recipe does not declare is an error.

### Steps

Each `[[steps]]` table has `tool` and that tool's arguments, exactly as `run_steps` takes them (see [tools.md](tools.md)): `press`, `append_text`, `set_value`, `type_text`, `type_secret`, `press_key`, `perform`, `menu_action`, `undo`, `launch_app`, `activate_app`, `click_at`, `hover`, `drag`, `scroll`, `manage_window`. A step does not repeat the app: the recipe's `app` is used. A step may name `app` only if it is the same app. A recipe works on one app.

`return_state`, `state_mode` and `dry_run` are not allowed in a step: the person asks for a dry run, a recipe cannot.

### Placeholders

`{{name}}` (spaces inside are fine) puts a parameter's value in. It is allowed in exactly these places:

- a step's `text`
- a step's `title`
- an item of a `menu_action` `path`
- the `text` or `title` an `expect` looks for

It is refused everywhere else, at load time: `tool`, `app`, `key`, `verb`, `id`, `role`, `op`, `name` (the secret to type), coordinates and so on are written out in the recipe, so a value can never decide which tool, key, verb, element, window operation or secret a step uses. There is no escape for a literal `{{`; if you need one typed, pass it as a value.

## What is checked, and when

Everything is checked before any app is touched, when the file loads (`validate`, `show`, `list` and `run` all do this):

- the file is at most 64 KiB, valid TOML, with only known keys;
- the name is a plain word, the app is a plain name and not a placeholder;
- 1 to 20 steps (the `run_steps` cap), each with a known tool. `run_steps`, and anything that would call a recipe, is refused as recursion;
- each step has only the fields its tool takes;
- every placeholder is in a data field, is well formed, and names a declared parameter, and every declared parameter is used;
- the recipe is filled in with sample values and each step passes `run_steps`' own checker (the same code, so "valid in a recipe" and "valid in `run_steps`" cannot drift apart: a bad key, an unknown verb, an `expect` that selects nothing).

At run time the values are checked against their rules, the steps are filled in again, the result must pass `run_steps`' checker again, and only then is anything sent.

## How a value is put in

The steps are filled in as a structure, not by building text and parsing it: only the data fields above are touched, the value is inserted once and never read for placeholders again, and the result is compared with the template (same keys, same tool, same shape) before it is used. So a value that is `{{other}}`, a JSON fragment such as `x","tool":"press","id":"0.0`, a tool name, an app name, or several lines of text is just that text, typed or looked for as a string. There is no value that adds a step, changes a tool or reaches another app. A filled-in field is also capped at 8000 characters, so a template with many placeholders cannot add up to more than one field should hold.

## How a recipe runs, and what it cannot do

`recipe run` sends one `run_steps` call, nothing else. Everything that applies to a single call applies to every step: the policy (a recipe for an app that is denied, or not allowed, is refused at its first step), the risky-action gate, budgets, the taint guard, the user's stop and the audit log. A recipe has no way to grant itself a permission, name a second app, switch a gate off, or run anything outside the step list. The behaviour of `run_steps` is unchanged: all steps are checked first, they stop at the first failure, earlier steps are not undone, and a recipe step's own `expect` stops the batch if unmet. A `--dry-run` says what each step would do against the app as it is now, and cannot forecast a step that depends on an earlier one's effect.

What this does not promise:

- A recipe is only as safe as its steps. `./recipes` is read from the current directory: do not run a recipe from a directory you do not trust without `show`ing it. A recipe cannot do more than `run_steps` can, but `press`, `type_text` and `menu_action` can still do what their steps say. Use `--allow`, `--risky deny` and the budgets as you would for an agent.
- A parameter value is data, but it is still typed where the recipe types it: a recipe that types `{{text}}` into a terminal types whatever the value says. The recipes shipped here are for apps with no shell.
- Menu titles, element roles and keys are written for one version of an app and a language; a recipe can stop working after an update or on another language's system. It fails with a normal `run_steps` error, nothing is retried.

## The built-in recipes

Built into the binary from [`recipes/`](../recipes) (a project or user recipe of the same name wins). All are macOS apps that ship with the system and none types a secret or moves a window.

| Name | App | What it does |
| --- | --- | --- |
| `textedit-new-document` | TextEdit | start a new empty document (File > New) and type text into it. Nothing is saved. |
| `textedit-append-text` | TextEdit | add text at the end of the open document |
| `textedit-replace-text` | TextEdit | replace the whole text of the open document (the `undo` tool takes it back) |
| `finder-open-folder` | Finder | Go > Go to Folder, type a path, Return: opens a window, changes no file |
| `calculator-compute` | Calculator | clear, type a sum (only digits, `+ - * / . % ( )` and spaces), Return |

**What has and has not been checked.** Every recipe loads, is checked, plans and runs to the end on the in-memory fake backend, and is refused when policy denies its app (`crates/recipes/tests/builtin.rs`). **None has been run against the real app**: the menu titles (`File > New`, `Go > Go to Folder…` with its ellipsis character), whether a background `type_text` or `Escape` reaches Calculator, and whether TextEdit's new window has the keyboard focus when `type_text` runs were not exercised. Treat them as examples to be confirmed on your machine with `--dry-run` and then a scratch document.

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
3. Put it in `./recipes/<name>.toml` (or `~/.config/deskhand/recipes`), and `deskhand recipe run <name> --param ... --dry-run`.
4. Run it for real against a scratch document with `--allow <the app>` and, if it presses buttons, `--risky deny`.
