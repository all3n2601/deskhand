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
- plugin -> daemon, while handling a `tool.call`: `kernel.tree {app}` and `kernel.act {app, action}` (`action` is `{"type":"click","id":".."}` or `{"type":"append_text","id":"..","text":".."}`).
- Errors: a JSON-RPC error whose `data.code` is a short snake_case code.

`examples/plugins/word-count/main.py` is a complete plugin in about 40 lines of plain Python. In Rust, `deskhand-plugin-sdk` removes the plumbing (`crates/plugin-workflows` is a real example).

## Permissions: what they are and are not

`permissions` is a closed set: `read_tree` (may call `kernel.tree`) and `act` (may call `kernel.act`; the kernel takes the lease). An unknown permission makes the manifest invalid.

- A plugin gets **requested AND granted**. The manifest only *asks*; you grant at daemon start: `deskhand daemon --plugins DIR --grant word-count=read_tree`. No grant means no kernel access: every call is refused and the refusal is written to the audit log (`plugin.denied`). Granting more than a manifest requests changes nothing.
- `apps` narrows a plugin to some apps. A plugin's session can never exceed the daemon's own policy, and it can never leave the apps its manifest names.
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

## Not built yet

- **Scheduling** (the plan lists it under workflows): run workflows from `launchd`/`cron` with `deskhand plugin call` for now.
- **Watchers** (triggers on events) and plugin access to `subscribe`.
- Plugin tools are not yet listed in the MCP server's `tools/list`.
- No plugin restart policy: a plugin that exits stays down until the daemon restarts.
