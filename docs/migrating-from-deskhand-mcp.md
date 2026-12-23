# Migrating from the Swift `deskhand-mcp`

`deskhand mcp` offers one tool list, with native names and shapes. It used to have two migration modes (`--compat` for all 56 of the old server's tools, `--legacy-names` for four of them); both were removed in the one-list change, and the flags no longer exist (`deskhand mcp --compat` is now a usage error). If you registered `deskhand mcp --compat ...` or `--legacy-names` with a client, change the registration to plain `deskhand mcp ...` and let the agent use the tool names below. The list is in [tools.md](tools.md).

## Old name to native tool

The 35 tools whose name is the same on both sides keep the **native** arguments (see [tools.md](tools.md)). Two spelling differences matter: native `press_key` takes a chord string (`cmd+s`), not `modifiers` plus a key; and native `delete` is forward delete while `backspace` is Backspace (the old server's `delete` was Backspace). Native tools take an explicit `app` (or browser `tab`), where the old server remembered the last one.

| Old tool | Native tool |
| --- | --- |
| `get_app_state`, `observe_app` | `read_tree` (`max_lines`, `max_depth`, `query`); add `screenshot` or `ocr` for pixels (two calls instead of one) |
| `click` on an element | `press`. An element with no press action (a text field or text area) is given keyboard focus instead, and the answer says so |
| `click` with `x`, `y` or a click count | `click_at` (`x`, `y`, `count`) |
| `right_click` | `click_at` with `button: right` |
| `edit_text` | `set_value` (replace; `""` clears) and `append_text` |
| `select_text` | `perform` with verb `select` (`start` is required; the old server defaulted it to 0) |
| `open_app` | `launch_app`, which takes `wait_for_window_ms` (at most 30 s) and says whether a window appeared |
| `wait_for_state` | `wait_for` (`element_appears`, `element_disappears`, `text`, up to 30 s) |
| `wait` | `wait_for` on the change itself; a plain timed sleep is gone (see below) |
| `scroll` with an element id | `scroll`, which tries the area's own scroll bars first (works with the app in the background) and uses the pointer only when the area has no bar |
| `run_steps` | `run_steps` (20 steps, all checked first; a batch may wait at most 60 s in all for windows) |
| `browser_list_tabs` | `browser_tabs` |
| `browser_snapshot` | `read_tree` on the browser, plus `browser_dialog` for a dialog notice |
| `browser_click` | `press` on an id from `read_tree`; for a point, `browser_element_at` then `press` |
| `browser_type` | `type_text` |
| `browser_use_tab` | `browser_select_tab` with `show: false` |
| `browser_close_all_tabs` | `browser_tabs` then `browser_close_tab` for each; tabs a session opened also close when it disconnects |
| `browser_preserve_tab` | `browser_release_tab` |
| `list_displays` | `list_displays` (macOS), now in the one list |
| `file_picker_state`, `file_picker_choose` | the same names (macOS), now in the one list; `file_picker_choose` is held by `--ask-actions`, limited to `--upload-dirs`, and never chooses keys or credentials |
| `get_media_state`, `media_control` | the same names, now in the one list; both take an explicit `app` |

## What was dropped

Nothing below is available any more. The full audit is in [`superpowers/specs/2026-12-21-one-tool-list-gaps.md`](superpowers/specs/2026-12-21-one-tool-list-gaps.md); the CHANGELOG lists it too.

- **The old browser guards.** This is the biggest loosening. The old server refused page calls unless the session held the tab and it was still its current one; native tools with no tab chosen **read** the person's live active tab as long as no other session owns it, but a write to a tab the person had open (a click, a fill, a key press, a focus, a scroll, a hover) is refused until the session has taken that tab over with `browser_select_tab`: the call `--ask-actions browser_select_tab` gates (audit B3). A tab the session opened is its own. An agent can also close a tab the person already had open, once it has selected that tab. And `expect_label` (nothing is done unless the element's title or value matches) no longer exists: native `expect` is checked after the action. What still guards the browser: the risky-label gate, the site policy, a URL pin on element ids (an id read from one page is refused once the tab navigated), and ids going stale when the page changes.
- **Batch form fill with `snapshot_id`.** The old shape is gone, and a version of it came back in a different form: native `browser_fill` takes `entries` (1 to 40 `{id, value}`, no `snapshot_id`; PR #119). It checks the entries against a fresh read of the tab first and refuses the whole call, changing nothing, if an id is not a field of the tab or a value has the wrong shape. It then fills field by field through the usual single-field fill, carries on past a field the page does not keep, stops when the page moves, and answers `N of M committed` with only the failures. A radio is chosen by its option label. Not the same as before: there is no snapshot to pass, and an `ask` rule on a fill refuses the whole batch (fill those fields one at a time).
- **Reads, waits and browser navigation or select as `run_steps` steps.** Native batches take actions only; a wait splits a batch in two around `wait_for`.
- A plain timed `wait` (sleep up to 30 s in the server); `state_query` on `return_state` (use `state_mode: delta`, or `read_tree` with `query`); `type_text` with `element_id` (use `perform` `focus`, then `type_text`); `clipboard_read` `max_chars` (native returns at most 20,000 characters and the total); the "real key or nothing" mode of `browser_press_key` (native sends a synthetic key when the debugger switch is off and says which kind it sent); and the address redaction in `browser_preserve_tab`'s answer.
