# Plugins

A plugin is a program the daemon starts. It adds tools (callable as `deskhand plugin call <plugin> <tool> '<json>'`) without any change to the kernel: the kernel stays small and everything optional lives here.

## Writing one

`plugin.json`, in a directory with the same name as the plugin:

```json
{
  "name": "word-count",
  "version": "0.1.0",
  "protocol": 1,
  "command": ["python3", "main.py"],
  "permissions": ["read_tree"],
  "apps": ["TextEdit"],
  "tools": [{"name": "count_words", "description": "..."}]
}
```

The program talks JSON-RPC 2.0, one message per line on stdin/stdout (**stdout is the protocol; log to stderr**):

- daemon -> plugin: `hello` (answer with your `name`), then `tool.call` with `{tool, args}`.
- plugin -> daemon, while handling a `tool.call` (or `on_start`/`on_event` in the Rust SDK): `kernel.tree {app}`, `kernel.act {app, action}`, `kernel.subscribe {app, kinds?}` (returns `{subscription}`) and `kernel.unsubscribe {subscription}` (`action` is `{"type":"click","id":".."}` or `{"type":"append_text","id":"..","text":".."}`).
- daemon -> plugin, any time after `hello`: an `event` notification `{subscription, ts_ms, event}` for each event on a subscription (a bounded queue per plugin; if the plugin falls behind it gets an `overflow` event saying how many were dropped). Messages that arrive while the plugin is waiting for a kernel answer are queued by the Rust SDK and handled afterwards, never dropped.
- Errors: a JSON-RPC error whose `data.code` is a short snake_case code.

`examples/plugins/word-count/main.py` is a complete plugin in about 40 lines of plain Python. In Rust, `deskhand-plugin-sdk` removes the plumbing (`crates/plugin-workflows` is a real example).

## Permissions: what they are and are not

`permissions` is a closed set: `read_tree` (may call `kernel.tree`), `act` (may call `kernel.act`; the kernel takes the lease) and `subscribe_events` (may call `kernel.subscribe`, then receives `event` notifications for that app). An unknown permission makes the manifest invalid.

- A plugin gets **requested AND granted**. The manifest only *asks*; you grant at daemon start: `deskhand daemon --plugins DIR --grant word-count=read_tree`. No grant means no kernel access: every call is refused and the refusal is written to the audit log (`plugin.denied`). Granting more than a manifest requests changes nothing.
- `apps` lists the apps a plugin may touch. **A manifest without `apps` gets none**; write `"apps": ["*"]` to say "whatever the daemon's own policy allows" (the bundled `workflows` and `watchers` plugins do, since they act on apps the user names). A plugin's session can never exceed the daemon's own policy, and it can never leave the apps its manifest names.
- Everything a plugin does through the kernel is audited under its own session (`plugin:<name>`) and respects leases, like any client. `plugin.call` is recorded under the caller's session by plugin and tool name only, never the arguments.
- A plugin runs with a near-empty environment (`PATH` and `DESKHAND_PLUGIN` only; no tokens or other variables from the daemon) in its own directory, one tool call at a time, with a 30 s limit per call.

**These permissions gate the deskhand API. They are not a sandbox.** A plugin is a program you chose to run, with your user's rights: it can read your files and use the network. Only install plugins you would run directly.

## First-party plugin: `workflows`

Record once, replay with new inputs. `from_trace` turns a recorded trace (see `deskhand eval --traces`, or any `Recorder` output) into a workflow whose steps name *what* to act on (role, title, and which one of several identical ones), not a position, so it still works when the UI around it moves. `params` replaces literal text in the recording with `{{name}}` placeholders.

```sh
# install: build, then put the binary next to its manifest
cargo build -p deskhand-plugin-workflows
mkdir -p ~/.config/deskhand/plugins/workflows
cp plugins/workflows/plugin.json target/debug/deskhand-plugin-workflows ~/.config/deskhand/plugins/workflows/
deskhand daemon --plugins ~/.config/deskhand/plugins --grant workflows=read_tree,act
deskhand plugin call workflows from_trace '{"name":"signup","trace":"<jsonl text>","params":{"Ada":"name"}}' --daemon
deskhand plugin call workflows run '{"name":"signup","params":{"name":"Grace"}}' --daemon
```

A run checks every parameter before touching anything, re-reads the screen before each step, and stops at the first step whose target is gone, rather than guessing. Values are inserted as typed text and never re-expanded (`{{x}}` inside a value stays `{{x}}`). Workflows are stored in `./workflows` (the plugin's directory) or `$DESKHAND_WORKFLOWS_DIR`.

In the eval suite's terms: every one of the 10 mutating tasks, recorded on the normal UI and run as a workflow on the shifted UI, reaches its goal, where a blind id replay fails 10 of 10 (`crates/plugin-workflows/tests`).

## First-party plugin: `watchers`

"Tell me when X changes", and optionally "then do Y". A rule names an app, the kinds of change, and optionally text the change must contain; when it matches, the rule writes a line to `triggers.jsonl` (for other systems to read) and/or runs a workflow (the workflow's definition is stored inside the rule, so a rule is self-contained).

```sh
deskhand plugin call watchers add '{"rule":{"name":"urgent","app":"Notes","kinds":["value_changed"],"contains":"urgent","then":{"do":"log"}}}' --daemon
deskhand plugin call watchers list --daemon
deskhand plugin call watchers log '{"limit":10}' --daemon
```

Needs `subscribe_events` (and `read_tree` + `act` for rules that run a workflow). Rules are files under the plugin's `watchers/rules/` and are re-subscribed when the daemon restarts.

A rule cannot run away with the machine: events that happen *during* a run, or within `cooldown_ms` after it (default 5 s), are ignored, so a workflow cannot trigger itself by changing what it watches; and a rule that fires 20 times in a minute is suppressed and says so in the log. Without those guards a "type text when text changes" rule loops forever; the test suite checks that removing the guard makes that happen.

## Not built yet

- **Scheduling** (the plan lists it under workflows): run workflows from `launchd`/`cron` with `deskhand plugin call` for now.
- Watchers can log and run workflows; there is no "call a webhook" action on purpose (a plugin that needs the network is a different plugin, with that on its own manifest).
- Plugin tools are not yet listed in the MCP server's `tools/list`.
- No plugin restart policy: a plugin that exits stays down until the daemon restarts.
