# Migrating from `deskhand-mcp`

`deskhand mcp --compat` speaks `deskhand-mcp`'s tool names and argument shapes (the schemas were taken from its `tools/list`) and runs every call through the engine's own tools, so the policy, leases, taint guard, risky-action gate, budgets, approvals and audit log apply exactly as they do natively. It offers **26 of the 56** old tools. The rest are not advertised, and calling one says so (`error: unsupported: ...`) instead of failing vaguely.

```
deskhand mcp --compat [--daemon | --socket <path>] [--allow a,b] [--deny a,b] [--clipboard read|write|both] ...
```

`--legacy-names` (4 tools, frozen) still exists for agents that were moved over earlier; use `--compat` for anything new. The two flags cannot be combined.

## What is offered, and how it maps

| Old tool | Engine tool(s) it runs | What is different |
|---|---|---|
| `list_apps` | `list_apps` | Names, plus (macOS) bundle id, pid and window count, as the native tool prints them. |
| `open_app` | `launch_app`, then `wait_for window_count` | By name only (no bundle id or path). `wait_for_window_ms` waits up to 30 s. |
| `get_app_state` | `read_tree` | The engine's outline (`e12 Button "Save"`). `max_elements` is a line cap, `window` and `offscreen` are ignored, `ocr: always` reads the picture (needs Screen Recording). `"frontmost"` is refused: pass the exact name. |
| `click` | `press`; `click_at` for coordinates or `click_count` above 1 | An id is the accessibility press. Coordinates and double clicks are real pointer clicks: the app must be in front (`foreground_required`). |
| `right_click`, `hover`, `drag` | `click_at` (right), `hover`, `drag` | The app must be in front. |
| `type_text` | `type_text` (after `perform focus` when `element_id` is given) | Keystrokes into the focused element, not an insert at a caret with read-back. Use `set_value` or `edit_text` for a verified change. |
| `set_value` | `set_value` | |
| `edit_text` | `set_value` (replace, clear) or `append_text` | No select-all fallback: an element that cannot take a value is refused. |
| `select_text`, `read_text` | `perform select`, `read_text` | |
| `press_key` | `press_key` | `modifiers` are joined (`cmd+shift+s`). `delete` is backspace and `forwarddelete` is the engine's `delete`. `fn` is not supported. `cmd` chords need the app in front. |
| `scroll` | `scroll` (lines) | Needs an `element_id` or `x, y`, and the app in front. |
| `activate_app` | `activate_app` | |
| `screenshot` | `screenshot` | One app's window, PNG. `display` is refused: there is no display capture, so a blocked app can never appear in a picture. Needs Screen Recording. |
| `zoom` | `zoom` | Corners are screen coordinates, turned into the main window's own; the rectangle must lie inside it (refused, never clamped). |
| `observe_app` | `read_tree` (+ `screenshot`) | |
| `wait_for_state` | `wait_for` (+ `read_tree`) | Matches the element's title or value, not its role. `interval_ms` is ignored. |
| `wait` | sleeps in the server | At most 30 s. |
| `run_steps` | each step through this table | Up to 20 steps, every step checked first, stops at the first failure, earlier steps are not undone. Steps are `{tool, args}` as before; `run_steps` cannot nest. |
| `list_windows`, `manage_window` | `list_windows`, `manage_window` | `window` is the index in the list. |
| `menu_action` | `menu_action`, `menu_list` | `"File > Save As…"` is split on `>`. A path to a submenu lists it. |
| `clipboard_read`, `clipboard_write` | the same | Off unless the person started deskhand with `--clipboard`. What is read is untrusted content (taint guard). |

The action tools take no `app`, as before: they act on the app last named (`get_app_state`, `open_app`, `activate_app`, `observe_app`, ...). `return_state` and `state_query` append a fresh read of it. Element ids are the engine's session names (`e12`): stable for the same position during the session, not renumbered per snapshot.

## What is not offered (yet)

| Group | Tools | Why |
|---|---|---|
| Display and system | `list_displays`, `open_resource` | Display capture and opening URLs or files need a policy decision of their own. |
| Media and file pickers | `get_media_state`, `media_control`, `file_picker_state`, `file_picker_choose` | Not built. |
| Browser (24 tools) | every `browser_*` tool | The engine has its own browser tools (run `deskhand mcp` without `--compat`), which the old shapes will map onto in a later change. |

## Differences that are on purpose

- **Nothing is delivered to a background app by private APIs.** The old server posted clicks, scrolls and `cmd` shortcuts to a background process; the engine refuses (`foreground_required`) unless the app is in front. Accessibility actions (`click` by id, `set_value`, menus) work in the background.
- **The engine's gates apply, and have codes the old server did not**: `user_active` (the person is typing), `stopped` (Escape twice), `risky_blocked`, `tainted`, `rate_limited`, `approval_required`. Each tool error explains what to do about it.
- **Password fields are never typed into**, and there is no switch to allow it.
- **The clipboard is off by default**, where the old server had it on.

## What was and was not tested

- Unit tests for the argument translation and refusals, and end-to-end tests against a real daemon with the in-memory app: the old names reach the engine, are audited (typed text is not in the log) and are refused by the daemon's policy.
- Not run: an agent that was written for `deskhand-mcp` against a real app through this mode; any of the translated tools against a real macOS app (the engine tools underneath were each checked on macOS when they were built); Windows and Linux.
