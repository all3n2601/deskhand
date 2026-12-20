# Parity: Munim Computer Use vs deskhand-mcp vs deskhand

The first column is Munim's tool list at release 0.18.0 (`docs/parity/munim-0.18.0-tools.txt`, read from his `windows-linux/src/tools.rs`; 42 tools, 21 desktop and 21 browser). The second says whether `deskhand-mcp` (our Swift fork, 56 tools) has an equivalent, judged by name. The third is this engine (the native MCP tools are `list_apps`, `read_tree`, `press`, `append_text`, `set_value`, `element_at`, `screenshot`, `ocr`, `clipboard_read`, `clipboard_write`, `find`, `read_text`, `run_steps`, `launch_app`, `activate_app`, `type_text`, `press_key`, `perform`, `menu_list`, `menu_action`, `undo`, `watch_events`, `wait_for`, `doctor`, `metrics`; `--legacy-names` serves four `deskhand-mcp` names).

Two tests keep this page honest: every Munim tool and every native deskhand tool must appear in it (`crates/mcp/tests/parity.rs`), and our tool list is snapshotted so its text cannot change unnoticed. The ids in the last column are work packages in [roadmap.md](roadmap.md).

Status: **have** = equivalent, **partial** = part of it, **missing** = nothing yet, **not planned** = a decision, with the reason.

## Desktop tools
| Munim tool | deskhand-mcp | deskhand status | What we have, what is missing | Roadmap |
|---|---|---|---|---|
| `list_apps` | yes | partial | the exact name first, then (macOS) the bundle id, the pid the name resolves to and the ordinary windows on screen (this Space only), e.g. `TextEdit  (com.apple.TextEdit, pid 412, 2 windows)`; other platforms give the bare name. Same apps, same policy as before; the daemon adds method `app_infos` and an older daemon is read as names only. Not yet: frontmost, several instances of one app | R3.5 |
| `get_app_state` | yes | have | `read_tree`: compact view, `query`, closed menus, off-screen skipped, row folding. An app with an empty tree is read from its window's pixels (Vision OCR, macOS; `ocr` is the same read on request, and its texts can be aimed at by `click_at`, `hover`, `scroll` and `drag`; text only, positions approximate; Linux and Windows `unsupported`). Missing: dialog-first scoping, Electron opt-in, deltas | R2.1, R2.2, R2.7, R2.6 |
| `click` | yes | partial | `press` by id (accessibility), and `click_at` at a screen point or an element's centre, single, double, triple or right (macOS; mouse events addressed to the app's process; only with the app in front, the point inside its own window, the person idle). Not yet checked against a live app | R1.3 |
| `type_text` | yes | have | `type_text` at the caret (accessibility insert read back exactly; key events as fallback; held while you type; macOS). `type_secret` types a bound secret from the keychain or a mode-0600 vault file; the value is never returned (macOS; not checked live).  Windows: through the focused control's `ValuePattern` when the caret is known, else Unicode `SendInput` to the foreground app only (`foreground_required` otherwise); Linux: `EditableText.InsertText` at the caret, read back, a selection is refused (no safe replace). Windows and Linux are mock-tested, not yet checked on a real app. Also `append_text`, `set_value` | R1.5 |
| `press_key` | yes | have | `press_key` chords (`cmd+a`, `Return`, `F5`) as events to the app without bringing it forward; held while you type; refuses plain characters in password fields (macOS). Windows (`SendInput`) and Linux on X11 (`xdotool`, XTEST) send only to the app that is in front and refuse the Windows or Super key and window switchers; Linux on Wayland says `unsupported` (no safe synthetic input). Mock-tested, not yet checked on a real app. Effect not read back | R1.5 |
| `scroll` | yes | partial | `scroll` by lines or pixels, vertical and horizontal, at a point or an element's centre, read back through the scroll bars when there are any (macOS; same rules as `click_at`; not yet checked live). `perform scroll_to_visible` brings an element into view without a pointer | R1.3 |
| `activate_app` | yes | have | `activate_app`: brings the app forward and checks it (macOS). The only tool that takes the front on purpose. Windows: `SetForegroundWindow`, which the foreground lock may refuse (then `verify_failed`); Linux: `_NET_ACTIVE_WINDOW` through `xdotool` on X11, `unsupported` on Wayland. Mock-tested, not yet checked on a real desktop | R1.5 |
| `launch_app` | yes (as `open_app`) | have | `launch_app`: quiet start by default, front handed back if it comes forward on its own, exact process name reported (macOS). Windows starts a program by bare name (system folders and `PATH`, never the current directory, no shell; names that look like options, paths, URLs or documents are refused) and Linux a desktop entry (`gtk-launch`); both say plainly when no window of that name appears. Mock-tested, not yet checked on a real desktop | R1.5 |
| `screenshot` | yes | partial | `screenshot`: one app's main window on its own (not a whole display, so a policy-blocked app can never be in the picture), shrunk to a size, with origin and pixels per point (macOS). No display capture, no password masking. `ocr` reads the same picture as text with boxes (macOS) | R2.5, R2.6 |
| `list_displays` | yes | missing |  | R3.6 |
| `right_click` | yes | partial | `click_at` with `button: right` (macOS; same rules; not yet checked live); `perform show_menu` opens an element's context menu through accessibility without a pointer | R1.3 |
| `drag` | yes | partial | `drag` between two points or elements, in steps with the button held (macOS; same rules, both ends checked; not yet checked live; effect not read back) | R1.3 |
| `set_value` | yes | have | `set_value`: replace and read back (macOS, Windows, and on a browser through the extension; Linux desktop says unsupported) | R1.5 |
| `zoom` | yes | have | `zoom`: one rectangle (`x`, `y`, `w`, `h` in window points from the top-left corner, as a screenshot's pixel / scale gives them) of one app's main window, cut from a picture taken at the window's own resolution and shrunk only past `max_side`; the rectangle must lie inside the window (refused, never clamped), 4 to 4096 points a side. Same gates as `screenshot` (policy, read budget, taint guard); no display zoom (macOS; checked live on a scratch TextEdit window on 18 Dec 2026: a rectangle at the bottom shows the corner, one over the text shows it sharper than the screenshot, and negative, zero, oversize and past-the-edge rectangles are refused; Linux and Windows `unsupported`) | R2.5 |
| `hover` | yes | partial | `hover` moves the app's pointer to a point or element (macOS; same rules; not yet checked live; effect not read back) | R1.3 |
| `point_at` | no | not planned | a visual pointer overlay; low value for task success | R7 (P3) |
| `wait` | yes | have | `wait_for` (element appears or disappears, value matches, window count, idle; event-driven with a polling fallback) and `settle` after actions; wait by plain duration is not offered on purpose | R3.1, R3.2 |
| `run_steps` | yes | have | `run_steps`: at most 20 steps, all validated before any runs, stops at the first failure (platform-independent). Not yet: rollback, one trace segment | R3.4 |
| `select_text` | yes | have | `perform select` with a character range, read back (macOS; Windows through `TextPattern` in UTF-16 units and Linux through AT-SPI `Text` in characters, both mock-tested and not yet checked on a real app) | R1.5 |
| `clipboard_read` | yes | have | `clipboard_read`: off unless started with `--clipboard read` or `both` (macOS) | R3.7 |
| `clipboard_write` | yes | have | `clipboard_write`: off unless `--clipboard write` or `both`; read back and checked (macOS) | R3.7 |

## Browser tools
Until these are built, `deskhand-mcp` stays the browser path (said in every doc). Our browser support today is, through the extension (no `debugger` permission, decision D2): the page tree, press, append, fill (replace, read back), select option, hover, press key and a picture of the visible tab, on the tab the agent opened or took over (or the one the person is on); tabs: list (`browser_tabs`), open, select, close, navigate, with every address checked against the site policy before and after redirects. Firefox and Zen are written but not verified in a real browser, and nothing here has been run in a signed-in everyday Chrome. The page agent (fill, select, hover, keys) is tested in a real headless Chromium; the tab commands and the picture are tested against a fake `chrome` object and a fake extension, not yet in a browser with the extension loaded.

| Munim tool | deskhand-mcp | deskhand status | What we have | Roadmap |
|---|---|---|---|---|
| `browser_open_tab` | yes | have | `browser_open_tab`: a tab in a window of its own (not focused), address checked before and after redirects, closed when the agent disconnects (extension) | R6.1 |
| `browser_list_tabs` | yes | have | ours is `browser_tabs`: id, title, address, active, yours; forbidden tabs by id only | R6.1 |
| `browser_use_tab` | yes | have | `browser_select_tab` with `show` false: takes the tab over and leaves it where it is (not shown, not moved, not reloaded); forbidden sites refused | R6.1 |
| `browser_release_tab` | yes | have | `browser_release_tab`: a tab the agent opened or took over stays open and is no longer the agent's | R6.1 |
| `browser_preserve_tab` | yes | have | `browser_release_tab` on any tab of the agent's: it stays open (in the window it was opened in) and the agent loses it; under `--compat` the address is given back without query, fragment or credentials | R6.1 |
| `browser_select_tab` | yes | have | `browser_select_tab`: shows the tab and takes it over (released, not closed, at disconnect); forbidden sites refused | R6.1 |
| `browser_close_tab` | yes | have | `browser_close_tab`: only tabs the agent opened or took over | R6.1 |
| `browser_snapshot` | yes | partial | `read_tree` on the current Chrome page (under `--compat`, only the controls with title and address, paged, as the old tool) | R6.2 |
| `browser_read` | yes | have | `browser_read`: the page's words in reading order, paged, with `query` and `include_links`; hidden elements and field values left out; no frames or shadow DOM | R6.2 |
| `browser_screenshot` | yes | partial | `browser_screenshot`: a tab the agent opened (it lives in a window of its own, shown there for the picture) or a taken-over tab that is already showing (`captureVisibleTab`, no new permission; the old server photographed any background tab through the debugger); no element or full-page capture | R6.2 |
| `browser_page_errors` | yes | missing |  | R6.3 |
| `browser_click` | yes | partial | `press` on the current Chrome page; a click also moves focus (a text field gets the caret at its end); at a point, `browser_element_at` finds the control painted there and `press` presses it (a canvas or plain div is refused) | R6.3 |
| `browser_hover` | yes | partial | `browser_hover`: synthetic pointer and mouse events (CSS `:hover` does not change) | R6.3 |
| `browser_type` | yes | have | `type_text` on the current page (`browser_type` under `--compat`): inserted at the caret of the focused field (a click on a text field puts it there), replacing a selection, read back; only in a tab the agent opened or took over; synthetic input, so the page sees an edit and not key presses; never a password, code or card field, nor a read-only one; a line break only in a multi-line field | R6.3 |
| `browser_fill` | yes | partial | `browser_fill`: replace and read back (text, textarea, rich text, checkbox); one field per call (the batch fill with a snapshot is the `--compat` tool of the same name, over `browser_form_snapshot`); no frames | R6.3 |
| `browser_select_option` | yes | have | `browser_select_option`: by label or value, read back; a multiple select takes a list (`options`) and ends up with exactly those chosen | R6.3 |
| `browser_upload_file` | yes | missing |  | R6.3 |
| `browser_request_credentials` | yes | missing |  | R6.4 |
| `browser_press_key` | yes | partial | `browser_press_key`: synthetic keydown, keypress, keyup (isTrusted false): handlers run, typing, Tab focus and Enter submit do not happen | R6.3 |
| `browser_handle_dialog` | yes | missing |  | R6.3 |
| `browser_close_all_tabs` | yes | missing |  | R6.1 |
| `browser_navigate` | yes | have | `browser_navigate`: an agent tab, address checked before and after redirects (a forbidden landing blanks the tab) | R6.1 |

**Tally against Munim's 42:** 10 have, 14 partial, 17 missing, 1 not planned.

## What deskhand has that Munim's tool list does not
| deskhand | What it is |
|---|---|
| `watch_events` | wait for accessibility change events instead of polling |
| `browser_element_at` | the control painted at a point of the current tab's page (CSS pixels from the top-left of the viewport): its id for `press` and `browser_hover`, role and label; only a control the last `read_tree` named (a container, a frame, a shadow root and a point outside the page are refused; page pixels, not screenshot pixels); nothing is clicked |
| `browser_form_snapshot` | the page's form fields (text, textarea, rich text, select with its options, checkbox, radio) with each field's label kept apart from its value, whether it is required or invalid and what the browser says is wrong, and whether a fill can write it; a secret's value (password, one-time code, card number) is never listed; same-origin frames are counted, not entered. Read-only (R6.3) |
| `menu_list` | the items of one menu, read on its own without opening it: disabled state, submenu and mark, the shortcut spelled as `press_key` takes it (macOS, R1.6) |
| `menu_action` | choose a menu item by its title path through `AXPress`, without opening the menu; refuses an ambiguous title, a disabled item and a submenu; matches ignoring case and `...` for `…` (macOS, R1.6) |
| `list_windows` | an app's windows through accessibility: id (its position under the app root, the id `read_tree` gives the window), title, place and size in points, main, focused, minimized, full screen, on screen; this Space only; a read, so titles count as text read from the app (macOS, R3.6) |
| `manage_window` | raise (the app is not activated), move, resize (50 to 20000 points), minimize, restore, close (presses the close button, never a key), full screen and back, each read back and compared within 2 points; held while the person uses the keyboard or mouse; a window is checked by its listed title before it is touched (macOS, R3.6) |
| `quit_app` | ask an app to quit the way cmd+q would (`NSRunningApplication terminate`, never a force) and wait up to 5 s to see whether it exited; an app that stays (an unsaved-document sheet) is reported `still_running`, not success. An action like any other: policy by the names launch and activate use, user stop, budgets, taint guard, risky gate on the app's name, lease and audit; never deskhand itself or the app running the agent (macOS, R3.5) |
| `undo` | put back this session's last value change if the element still holds exactly what it left; refuses if it changed since; never records a password (R3.8) |
| `dry_run` (on `press`, `append_text`, `set_value`, `type_text`, `type_secret`, `press_key`, `perform`, `menu_action`, `undo`, `run_steps`) | resolve the target against the app as it is and say what would happen or why it would be refused, changing nothing; a per-step plan for `run_steps` (R3.9) |
| `wait_for` | wait until an element appears or disappears, a value equals or contains text, a window count holds, or the app is idle (no change but what was already firing); woken by change events, with a bounded polling fallback; times out with the size of what the app shows (R3.2). Covers the condition waits of Munim's `wait`, not a fixed sleep |
| `expect`, `settle_ms` on actions | after an action (and a settle that ignores clocks and spinners) the engine checks `value_contains`, `element_exists`, `element_absent` and reports pass or fail with the found value; a failed check fails the step in `run_steps`. `return_state` now reads after the app settles (R3.1, R3.3) |
| `metrics` | counters: reads, bytes, actions, verify failures, focus steals, heals, restores |
| `doctor` | permissions and environment checks |
| user stop and `deskhand resume` | Escape twice halts every action (`stopped`) until the person runs `deskhand resume`; reads still work. There is deliberately no MCP `resume` tool: an agent must not lift the person's stop. See [trust.md](trust.md) |
| risky-action gate (`--risky deny`), per-session budgets (`--max-actions-per-minute` and others) | `risky_blocked` and `rate_limited` errors that say why; off by default. See [trust.md](trust.md) |
| taint guard (`--taint-guard warn\|enforce`) and shadow rules (`--shadow-risky`, `--shadow-taint`, `--shadow-allow`, `--shadow-deny`, `deskhand shadow-report`) | `tainted` errors that say why; a preview of what a stricter rule would block, never enforced; off by default. See [trust.md](trust.md) |
| daemon: sessions, leases, audit log, per-session policy | several agents on one desktop without colliding, and a record of what each did |
| self-heal | a stale id is re-found by role, title and ancestors, or refused |
| focus protection | late steals detected, told to the session, handed back when safe ([focus.md](focus.md)) |
| trace, replay, eval, workflows, watchers, plugins | deterministic replay and an extension point (see [plugins.md](plugins.md), [eval.md](eval.md)) |
| `read_tree since`, `state_mode: delta` | every read says its `version N`; `since=N` (or `state_mode: delta` on an action's `return_state`) returns only the elements changed, added, removed or moved, by current id, per session ([R2.7](roadmap.md)) |
| typed results (`Node`, `Outcome`) | the text a model reads is rendered at the edge; SDKs and replay use the types |

