# One tool list: gaps between the compat and native shared tools

Audit for Task 6 of the one-tool-list change (spec: `2026-12-21-one-tool-list-design.md`, "Disposition of the 56 compat tools").
I read each compat arm in `crates/mcp/src/compat.rs` (`run`, `browser_call`, `run_steps`), `compat/forms.rs` and `compat/credentials.rs`
against the native handler in `tools.rs`, `browser_tools.rs`, `window_tools.rs` and `app_tools.rs`.

Almost every compat arm is a thin translation layer: it renames arguments and calls the native tool through `tools::call`. So the
only possible gaps are the places where compat adds its own logic. Those are listed below. Verdicts:

- **present**: native already does it. This includes spelling-only differences: argument names, an implicit "last app" or
  "current tab" in compat where native takes `app` or `tab` explicitly, `eN` ids instead of `[n]` numbers, and anything compat did
  by calling the same native tool.
- **folded**: added to the native tool in this task.
- **added**: a new native tool. None in this task. The five added tools come from Tasks 4 and 5.
- **dropped**: goes with compat. Each one is listed under "Dropped", which feeds the CHANGELOG.

## Table: the 35 shared names

| tool | compat behaviour native lacks | verdict |
|---|---|---|
| activate_app | none (compat also made it the "last app") | present |
| browser_close_tab | `tab_id` optional (defaults to the compat current tab); refuses a tab the session only took over. In compat, a tab taken over with `browser_use_tab` or `browser_select_tab` could never be closed (`compat.rs` description at :110, guard at :1072-1086) | present (spelling: native `tab` is required). Refusing an adopted tab: **dropped**, see Needs a decision 1. Natively, `browser_select_tab` on any of the person's tabs takes it over, and `browser_close_tab` then closes it (`tabs.rs:572-577`). So an agent can now close a tab the person already had open, once it has selected that tab |
| browser_fill | several fields in one call from a `snapshot_id`; the whole plan is checked before anything changes; stops if the page's fields change between fields; a radio picked by option name; a select by label | per-field filling is present (native `browser_fill` for text, checkbox and radio `true`; `browser_select_option` for selects). Batch, plan-first and stop-on-change: **dropped**, see Needs a decision 2 |
| browser_form_snapshot | `snapshot_id`; `frame_id` to list one frame's fields only; `[n]` numbering | present (native lists the page's fields and those of entered frames together, with `eN` ids). `snapshot_id` goes with batch fill (Needs a decision 2) |
| browser_frames | `frame_id` names for `browser_form_snapshot` | present (native: entered frames have a node in read_tree, and their fields are in `browser_form_snapshot`) |
| browser_handle_dialog | `action` accept/dismiss, `dialog_id` | present (spelling: `accept` bool, `dialog`) |
| browser_hover | `expect_label` precondition | hover present. `expect_label`: **dropped**, see Needs a decision 1. Native `expect` is not a replacement: it is a post-condition, checked after the action (`tools.rs:1042-1046`) |
| browser_navigate | refuses unless the compat current tab is still the session's own | present (native acts on the session's current tab and refuses a tab that is gone: `NotFound`) |
| browser_open_tab | none | present |
| browser_page_errors | friendlier `permission_denied` text | present |
| browser_press_key | only Enter, Tab, Escape and Backspace, and only as a real (debugger) key: refuses a synthetic one; checks for an open dialog first | present. Native is a superset: synthetic keys and chords, real keys for those four when the debugger switch is on (since R6.8 also Delete, the arrows, Home, End, PageUp, PageDown and shift+arrow/Home/End), and the result says which. Compat's "real key or nothing" refusal is **dropped**: the native result states it |
| browser_read | refuses unless there is a compat current tab | present |
| browser_release_tab | only for a tab taken over (a tab you opened was refused there and went to `browser_preserve_tab`) | present (native releases either kind) |
| browser_request_credentials | fields by `[n]` index | present (spelling: `id`) |
| browser_screenshot | none | present |
| browser_select_option | `values` list; `expect_label` precondition | present (spelling: `option` / `options`). `expect_label`: **dropped** (Needs a decision 1) |
| browser_select_tab | `tab_id`; `index` refused | present (spelling: `tab`) |
| browser_upload_file | hints per error; dialog check first | present (native has its own policy and verify texts) |
| clipboard_read | `max_chars` cuts the text shorter | **dropped**: native returns at most 20 000 characters and gives the total |
| clipboard_write | none | present |
| drag | `from_element_id` / `from_x` ... names | present (spelling: `id`, `x`, `to_id`, `to_x` ...) |
| hover | `element_id`; `return_state` with `state_query` | present (spelling). `state_query`: **dropped** (all action tools, below) |
| list_apps | none | present |
| list_windows | none | present |
| manage_window | `window` index (default 0), `action`, `width` / `height` | present (spelling: window `id` from list_windows, `op`, `w` / `h`) |
| menu_action | `path` as a `"File > Save As…"` string; no path lists the menus; a submenu path lists its items | present (spelling: `path` array; listing is `menu_list`) |
| open_resource | none (both take `resource`, `app`, `activate`) | present |
| press_key | `key` plus `modifiers` list; key names `minus`, `comma` ...; `delete` meant Backspace and `forwarddelete` meant Delete | present (spelling: one chord string, `cmd+shift+-`). The `delete` meaning differs: noted for migration |
| read_text | `element_id`, `max_chars` | present (spelling: `id`, `length`; same 4000 default and 20 000 maximum) |
| run_steps | (a) at most 60 s of window waiting in all; (b) steps could be any compat tool: reads, `wait`, `wait_for_state`, `browser_*`; (c) `{tool, args}` shape; (d) `state_query` | (a) **folded**: native refuses a batch whose `launch_app` `wait_for_window_ms` add up to more than 60 s (each counted as at most 30 s), before anything runs, in `run_steps` and in `check_steps` (recipes). (b) **dropped**, see below. (c) present (spelling: flat step). (d) **dropped**. The 20-step limit is present (`MAX_STEPS`) |
| screenshot | `max_width`; defaults to the last app | present (spelling: `max_side`, `app`) |
| scroll | `direction` plus `amount` (default 5 lines) | present (spelling: `dx` / `dy` with `unit: lines`; the scroll-bar-first route is fold 2) |
| set_value | `element_id`, `value` | present (spelling: `id`, `text`) |
| type_text | `element_id`: focus that element first, then type | present as two steps: `perform` verb `focus`, then `type_text` (one `run_steps` call). The argument is **dropped** |
| zoom | corners `x0, y0, x1, y1` in screen points | present (spelling: `x, y, w, h` in window points; `screenshot` gives the window origin to convert) |

Across all compat action tools (`click`, `hover`, `drag`, `scroll`, `type_text`, `press_key`, `set_value`, `edit_text`,
`select_text`, `run_steps`), `return_state` took a `state_query` that narrowed the read after the action. Native `return_state` has
no query. It has `state_mode: delta`, which returns only what changed. **Dropped**: read_tree with `query` gives the same result.

## The 21 compat-only tools: the spec's mappings

I read each compat arm. Every mapping holds, with the notes below.

| compat tool | spec mapping | confirmed? |
|---|---|---|
| get_app_state | read_tree (plus screenshot, ocr) | yes: `max_elements` is `max_lines`, `max_depth` and `query` carry over, `ocr: always` is the `ocr` tool |
| observe_app | read_tree plus screenshot | yes; it takes two calls now |
| click | press, with fold 1 | yes. Element click is `press` (fold 1). `click_count` 2 or 3, and `x, y`, are `click_at` (`count`, `x`, `y`) |
| right_click | click_at `button: right` | yes |
| edit_text | set_value (replace, `""` to clear) and append_text | yes. Compat's `clear` mode was `set_value` with `""` |
| select_text | perform verb `select` | yes. Same `start` and `length`. Native needs `start`, where compat defaulted it to 0 |
| open_app | launch_app, fold 3 | yes. Plus the 60 s batch cap, folded here |
| wait | wait_for | yes for every real use. A plain sleep (at most 30 s) is **dropped**: wait_for waits for the change itself, and a sleep inside the server holds the session |
| wait_for_state | wait_for | yes: `element_appears` and `element_disappears` with `text`, `timeout_seconds` up to 30. Compat added a read_tree `query` after success; native returns what matched |
| browser_list_tabs | browser_tabs | yes |
| browser_snapshot | read_tree on the browser | yes. Compat's controls-only filter, its `offset`/`limit` paging and its dialog notice are now read_tree (`max_lines`, `query`) plus `browser_dialog` |
| browser_click | press; for a point, browser_element_at then press | yes. Compat's point click was exactly that, with a read_tree first. `expect_label` is **dropped** (Needs a decision 1) |
| browser_type | type_text | yes: compat called native `type_text` on the browser |
| browser_use_tab | browser_select_tab `show: false` | yes: compat called exactly that |
| browser_close_all_tabs | loop over browser_tabs and browser_close_tab; tabs close on disconnect | yes |
| browser_preserve_tab | browser_release_tab | yes: compat called it. Compat cut query, fragment and credentials from the address in its answer. Native's answer shows the address as `browser_tabs` already does: **dropped** |
| file_picker_state, file_picker_choose, get_media_state, media_control, list_displays | added | done in Tasks 4 and 5 |

## Dropped (for the CHANGELOG)

1. **Compat's own browser guards. This is the biggest behavioural loosening of the one-list change.**
   - **Own-tab-only page calls.** Compat's `current_tab` (`compat.rs:809-822`) refused every page call unless the session held
     the tab and it was still its current one. Natively, with no tab chosen, much more than reads reaches the person's live
     active tab, as long as no other session owns it:
     - reads (`read_tree`);
     - key presses (`press_key` and `browser_press_key`, through `working_tab`, `platform.rs:284`);
     - every action addressed by an element id: `press`, `set_value` (and so `browser_fill`), `append_text`, `perform` (such as
       `focus`) and `hover`. The reason is that `tab_for` (`platform.rs:55-70`) only refuses a tab owned by another session.
       `tabs.rs:1083-1087` asserts that `SetValue` and Escape succeed on the person's unowned active tab.

     Only `type_text`, navigation and closing still need the agent's own tab. These mitigations remain:
     - the risky-label gate on `press` (Send, Delete, Buy, Pay ...);
     - `tab_for` pins the URL: an id read from one page is refused once the tab has navigated;
     - the site policy;
     - ids go stale when the page changes.
   - **Closing only tabs you opened.** `browser_close_tab` in compat refused a tab the session only took over: a tab adopted
     with `browser_use_tab` or `browser_select_tab` could never be closed. Natively, `browser_select_tab` on any of the person's
     tabs adopts it, and `browser_close_tab` then closes it (`tabs.rs:572-577`).
   - **`expect_label`**, a precondition on `browser_click`, `browser_hover` and `browser_select_option`: nothing was done unless
     the element's title or value matched. Native `expect` is a post-condition, checked after the action
     (`tools.rs:1042-1046`). A press on an `eN` id has no label precondition. So a stale index within the same page URL (the
     page re-rendered, the list re-ordered) is no longer guarded the way compat's check guarded it.

   See Needs a decision 1.
2. **Batch form fill** (`browser_fill` with `snapshot_id` and `entries`): plan checked whole before any change, stop when the
   form's shape changes, radio by option name. Native fills one field per call, verified. See Needs a decision 2.
3. **Steps that are not actions in `run_steps`**: reads, `wait`, `wait_for_state`, `browser_navigate`, `browser_select_option`.
   Native batches take actions only (`STEP_TOOLS`). Browser presses, typing, `set_value` and keys can go in a batch on the browser
   app. A wait splits a batch in two around `wait_for`. A batched browser flow that navigates or chooses select options now
   takes several calls.
4. **A plain timed `wait`** (sleep up to 30 s in the server). Use `wait_for` on the change itself.
5. **`state_query` on `return_state`.** Use `state_mode: delta`, or read_tree with `query` afterwards.
6. **`type_text` with `element_id`.** Use `perform` `focus`, then `type_text`.
7. **`clipboard_read` `max_chars`.** Native returns at most 20 000 characters and gives the total.
8. **`browser_press_key` "real key or nothing".** Native sends a synthetic key when the debugger switch is off, and its answer
   says which kind it sent.
9. **The address redaction in `browser_preserve_tab`'s answer.**
10. **Key spelling** (migration note, not a capability): compat `delete` was Backspace and `forwarddelete` was Delete. Native
    `delete` is forward delete and `backspace` is Backspace.

## Folded in this task

- **`run_steps` batch wait cap.** A batch may wait at most 60 s in all for windows (`launch_app` `wait_for_window_ms`, each
  counted as at most 30 s, as `launch_app` itself caps it). A batch over the cap is refused before anything runs. The same check
  is in `check_steps`, so a recipe over the cap is refused when it is checked. Test:
  `a_batch_may_wait_for_windows_at_most_60_seconds_in_all_and_one_that_would_wait_longer_runs_nothing` in
  `crates/mcp/tests/integration.rs`.

## Needs a decision

1. **Compat's stricter browser guards** (Dropped 1). This is the biggest behavioural loosening of this change. With no tab
   chosen, native sends reads, keys and every id-addressed action (`press`, `set_value` / `browser_fill`, `append_text`,
   `perform`, `hover`) to the person's live active tab. Natively an agent can also close a tab the person had open, once it has
   selected that tab. And a press on an `eN` id has no label precondition: native `expect` is checked after the action. These
   are protections, not capabilities, and the spec drops them only implicitly. Options:
   - drop them, as listed;
   - port some of them: require the session's own current tab for id-addressed actions and keys; close only tabs the session
     opened; a pre-action `expect_label` on `press`, `browser_hover` and `browser_select_option`.

   Porting changes native behaviour and maybe schemas. That means a snapshot and docs regeneration, and a size-guard update.
2. **Batch form fill** (Dropped 2). Every field can still be filled, one call each. What goes is the check of the whole form
   before the first change, and the stop when the form changes partway. The `snapshot_id` and `frame_id` arguments disappear.
   Native `browser_fill` fills one verified field per call. It has no whole-form check first and does not stop when the form
   changes. The deskhand-mcp server instructions push this workflow. Options: drop it; add `entries` to native `browser_fill`; or allow `browser_fill` and `browser_select_option` as
   `run_steps` steps. The last option gives "all checked first" but not the stop on a changed form.
3. **Optional: `wait_for` as a `run_steps` step** (Dropped 3). This is a convenience, not a capability.
