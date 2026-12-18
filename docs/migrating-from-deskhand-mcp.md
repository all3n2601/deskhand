# Migrating from `deskhand-mcp`

`deskhand mcp --legacy-names` lets an agent that was written against `deskhand-mcp` talk to this engine **for the part of that surface the engine can honour exactly**. It is not a drop-in replacement: `deskhand-mcp` has 56 tools and the engine has no equivalent for 52 of them. Those are refused with an error that says so; they are not approximated.

```
deskhand mcp --legacy-names [--daemon | --socket <path>] [--allow a,b] [--deny a,b]
```

The server advertises only the four supported tools, so a client's tool list stays honest. Calling any of the other 52 `deskhand-mcp` names returns `error: unsupported: ... Use deskhand-mcp for it`. A name that is not a `deskhand-mcp` tool at all is a normal "unknown tool" protocol error. The 4 + 52 names were compared by script, once, against the 56 tools in `deskhand-mcp`'s `tools.rs` when this was written: none missing, none invented. There is no automated test for that, so re-check it if `deskhand-mcp` gains tools.

## The four tools that work

| `deskhand-mcp` tool | Here | What is different |
|---|---|---|
| `list_apps` | works | Names only. No bundle id, pid, window count or frontmost marker. Only apps the policy allows are listed (a denied app is not offered). Listing is audited on the daemon. On macOS only foreground apps whose exact process name `tree` can resolve are listed. |
| `get_app_state` | works | `app` must be the exact name from `list_apps`; `"frontmost"` is refused. The outline is `[eN] AXRole "title" = "value"`; only interactive roles (buttons, text fields and areas, checkboxes, radio buttons, pop-ups, sliders, links, menu items, menu bar items, combo boxes) get an `eN` id. `max_depth` (default 18, but the engine reads at most 12 levels, and says so with `(+N hidden)` where it stopped), `max_elements` (default 800) and `query` behave as described; the output says when it cut. Lines for elements that say nothing (unlabelled groups, scroll areas) are left out, as in `deskhand-mcp`. Closed menus are collapsed to `AXMenu (+N hidden)` and take no ids, as in `deskhand-mcp`; to use a menu item, press its menu bar item and read again. On macOS an app with an empty tree is read from its window's pixels (OCR; text only, shown without `eN` ids because nothing in it can be pressed). There is no `offscreen` option and no dialog-only mode. |
| `click` | works for `element_id` | The accessibility press action only. `x`/`y` and `click_count` other than 1 are refused. A press on a checkbox, radio button or switch (macOS) is verified by reading its value back; any other press is reported as "NOT verified", so check it with `get_app_state`. |
| `type_text` | works with `element_id` | **Appends at the end** of the field and verifies by read-back (`deskhand-mcp` inserts at the caret). `element_id` is required: typing into whatever has keyboard focus is refused. Line breaks arrive as text, never as Return or Tab. Password fields are refused. |

`click` and `type_text` accept `return_state` and `state_query` as before: a fresh `get_app_state` of the app you last read is appended, and its ids replace the old ones.

### Ids are stricter than in `deskhand-mcp`

`eN` ids belong to one snapshot. Before every action the shim reads the app again and checks that the element at that position still has the same role and title, and that each of its ancestors (the window it is in, and so on) does too. If not, the call fails with `stale_element` and nothing is touched; it does not act on whatever moved into that spot. The price is one extra read per action. Two windows with the same title and identical contents would still be confused for each other. (The first version compared only the element itself and wrote into the wrong TextEdit window in `docs/benchmark.md`; that is fixed.) The engine's own `--self-heal` is separate and still opt-in.

## The 52 that are not supported

| Group | Tools | Why / what to do |
|---|---|---|
| Replace a field's value | `set_value`, `edit_text` | The engine only appends. A safe replace needs a new verified action; not built. |
| Keyboard and pointer input | `press_key`, `scroll`, `hover`, `right_click`, `drag`, `select_text` | The engine acts through accessibility actions, not synthetic input. |
| Reading what accessibility does not show | `screenshot`, `zoom`, `read_text`, `list_displays` | Not offered in this mode (the native tools have `screenshot`, `element_at` and `ocr`; on macOS an empty tree falls back to OCR here too). |
| App and window control | `open_app`, `activate_app`, `open_resource`, `list_windows`, `manage_window`, `menu_action` | Not offered in this compatibility mode. The engine's own tools (run `deskhand mcp` without `--legacy-names`) include `launch_app`, `activate_app`, `menu_action` and, on macOS, `list_windows` and `manage_window`. |
| Waiting and batching | `wait`, `wait_for_state`, `observe_app`, `run_steps` | Use the engine's own `watch_events` tool (run `deskhand mcp` without `--legacy-names`) for change events; there is no step batching. |
| Clipboard and media | `clipboard_read`, `clipboard_write`, `get_media_state`, `media_control` | Not built. |
| Native file pickers | `file_picker_state`, `file_picker_choose` | Not built. |
| Browser (24 tools) | `browser_open_tab`, `browser_list_tabs`, `browser_use_tab`, `browser_release_tab`, `browser_select_tab`, `browser_close_tab`, `browser_close_all_tabs`, `browser_preserve_tab`, `browser_navigate`, `browser_snapshot`, `browser_frames`, `browser_form_snapshot`, `browser_read`, `browser_screenshot`, `browser_click`, `browser_select_option`, `browser_hover`, `browser_handle_dialog`, `browser_page_errors`, `browser_type`, `browser_fill`, `browser_upload_file`, `browser_request_credentials`, `browser_press_key` | The engine's browser bridge (`deskhand daemon --browser-bridge`) exposes the current Chrome page as a tree you read, press and append to with the engine's own tools. It has no tabs, iframes, screenshots, uploads or batch fill. Keep `deskhand-mcp` for browser work. |

## What you gain by switching the four tools

- Policy applies to the list as well as to actions (`--allow`, `--deny`; on the daemon, per-session policy that can only narrow).
- On the daemon: per-app leases, so two agents cannot write to the same app at once, and an append-only audit log that never records typed text.
- Appends and the stale-id check are verified by reading the app, and the result says whether the read-back confirmed it.
- Linux and Windows backends exist behind the same four tools. Only macOS was run for real; on Linux and Windows the code compiles and the app listing is tested against in-memory trees only.

## What was and was not tested

- Unit and end-to-end tests: the advertised list, ids and outline, click and type_text, stale ids refused (the test fails if the check is reduced to position only), `return_state`, every refusal above, policy, over stdio, and through the daemon with the audit log.
- A real run on macOS against Finder (read-only): `list_apps` and `get_app_state` worked, and `--allow Finder` limited the list to Finder.
- Not done: running on a real Linux or Windows desktop; an agent that was actually written for `deskhand-mcp` has not been run through this mode, so how it copes with the refusals is unknown. No benchmark yet compares the two (see `PLAN.md`, M3.5).
