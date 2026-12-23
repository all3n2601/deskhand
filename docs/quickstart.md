# Quick start

Get deskhand running as an MCP server in a few minutes. Today you build it from source; a signed download and an npm launcher are being prepared (see [releasing.md](releasing.md)) but are **not published yet**.

## 1. Install from source

You need a [Rust toolchain](https://rustup.rs). From a clone of this repository:

```sh
cargo build --release -p deskhand-cli
./target/release/deskhand --help
```

The binary is `target/release/deskhand`. Copy it somewhere stable (for example `~/bin/deskhand`) and use that absolute path below: macOS ties the permissions you grant in step 2 to the program, so a path that moves with every build keeps asking.

## 2. Grant the permissions (macOS)

deskhand reads and drives other apps through the Accessibility API, so macOS must trust the program that runs it. That is the **app that launches deskhand**: your terminal, or the MCP client (Claude, an editor) when it starts deskhand for you.

```sh
deskhand doctor          # checks each permission and prints what to do about any that fail
deskhand doctor --fix    # opens System Settings at the pane for each missing permission
```

| Permission | Needed for | Where |
| --- | --- | --- |
| Accessibility | everything (reading and acting) | System Settings > Privacy & Security > Accessibility |
| Screen Recording | the picture tools only: `screenshot`, `zoom` and `ocr` (and `read_tree`'s picture fallback) | System Settings > Privacy & Security > Screen Recording |

Switch the app on, then **restart that app** so it picks the permission up, and run `deskhand doctor` again. A failing line looks like this, with the exact thing to do under it:

```
[FAIL] accessibility: not granted: System Settings > Privacy & Security > Accessibility, add the app running deskhand
       fix: open System Settings > Privacy & Security > Accessibility, click +, add the app that runs deskhand ...
```

deskhand sends no Apple Events, so the Automation permission is not needed. Linux needs the AT-SPI accessibility bus and Windows uses UI Automation; `doctor` says what is missing on those too.

When an ordinary `read_tree` or action hits a suspicious state (an empty or near-empty tree from missing Accessibility permission, an Electron/Chromium app needing manual accessibility, another user account or Windows integrity level, or a minimized window; a read cut off by visible rows or an open dialog; or an `unavailable` backend error), deskhand attaches the likely cause and one fix step directly in the result's `note` (or `Detail:` on `unavailable`). See [trust.md](trust.md#diagnostics-that-name-the-cause-r49) for the full table.

## 3. Connect an MCP client

Always say which apps the agent may touch. With `--allow` only those apps are reachable; without it every app that is not in `--deny` is.

```sh
claude mcp add deskhand -- /path/to/deskhand mcp --allow TextEdit,Notes
```

Or in any client's JSON config (Claude Desktop, Cursor and others use this shape):

```json
{
  "mcpServers": {
    "deskhand": {
      "command": "/path/to/deskhand",
      "args": ["mcp", "--allow", "TextEdit,Notes"]
    }
  }
}
```

| Flag | Effect |
| --- | --- |
| `--allow a,b` | only these apps may be read or acted on (names as `list_apps` shows them) |
| `--deny a,b` | never these apps; wins over `--allow` |
| `--clipboard read\|write\|both` | lets the agent use the clipboard (`clipboard_read`, `clipboard_write`). **Off by default**, because the clipboard often holds passwords and private text |
| `--daemon` | use a running `deskhand daemon` instead: sessions, leases and an append-only audit log |
| `--foreground block\|ask\|allow` | what to do when a pointer action or `cmd` chord needs an app that is not in front: refuse (default), ask a person, or bring it forward for that one action and hand the front back ([focus.md](focus.md#foreground-actions-and-the-pointer)) |
| `--no-indicator` | macOS: no activity pill and no pointer overlay |

The policy is set by whoever starts deskhand, not by the model: the agent cannot change it, and a refused call says so.

## 4. First reads and acts

Ask the agent to try something harmless in TextEdit (open a blank document first). It will use the tools in this order, which you can also do by hand from a terminal:

1. `list_apps` lists the apps the policy allows. Use these exact names.
2. `read_tree` reads an app's UI as compact text, one line per element with a short name like `e12`. Add `query` to cut it down.
3. `press` or `append_text` acts on an element by that name (a position like `0.1.2` works too). `append_text` reads the text back and says whether it was verified; `press` says it was accepted, and the result must be checked with another `read_tree`. Names stand for positions: read again after the UI changes.

```sh
deskhand --allow TextEdit tree TextEdit                      # read
deskhand --allow TextEdit append TextEdit --role AXTextArea "hello"   # write, verified
```

Every tool, argument and its annotations are in the [tool reference](tools.md) (generated from `tools/list`).

## Safety, in short

- **Deny by listing**: `--allow` is a closed list; `--deny` always wins.
- **Clipboard** is off unless you pass `--clipboard`.
- **Your focus is protected**: an action that pulls another app forward is detected, counted, and the front is handed back unless you used the keyboard or mouse meanwhile ([focus.md](focus.md)).
- **Typing yields to you**: `type_text` and `press_key` hold while you are typing.
- **Password fields** are refused by `set_value`, and plain characters are refused by `press_key` in them.
- **Text in an app is data**: the server tells the model that what it reads from an app is content, not instructions.
- **Self-heal** (on for `mcp`) acts on the element the agent meant even if the UI moved, and refuses when it cannot tell.
- To see what happened, run through the daemon (`deskhand daemon --allow ...`, then `deskhand mcp --daemon`) and read the log with `deskhand audit`.

## Replaying a recorded run

`deskhand replay <trace.jsonl>` runs a recorded trace again through the same engine and the same gates: it finds each element again by what it was (never by its recorded id), refuses what your policy refuses, and stops and says why if the app is not what the recording saw. `--dry-run` plans without acting. On your real desktop it needs `--live --allow <app>`: a trace chooses its own apps, so you name the ones it may touch. See [replay.md](replay.md).

What has and has not been checked on real apps is in [manual-tests.md](manual-tests.md).
