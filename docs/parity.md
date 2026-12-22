# Parity: Munim Computer Use vs deskhand

The first column is Munim's tool list at release 0.18.0 (`docs/parity/munim-0.18.0-tools.txt`, read from his `windows-linux/src/tools.rs`; 42 tools, 21 desktop and 21 browser). The second is the status of this engine (`deskhand mcp` serves one tool list; among them `list_apps`, `read_tree`, `press`, `append_text`, `set_value`, `element_at`, `screenshot`, `ocr`, `clipboard_read`, `clipboard_write`, `find`, `read_text`, `run_steps`, `launch_app`, `activate_app`, `type_text`, `press_key`, `perform`, `menu_list`, `menu_action`, `undo`, `watch_events`, `wait_for`, `doctor`, `metrics`; [tools.md](tools.md) has every tool).

Two tests keep this page honest: every Munim tool and every native deskhand tool must appear in it (`crates/mcp/tests/parity.rs`), and our tool list is snapshotted so its text cannot change unnoticed. The ids in the last column are work packages in [roadmap.md](roadmap.md).

Status: **have** = equivalent, **partial** = part of it, **missing** = nothing yet, **not planned** = a decision, with the reason.

## Desktop tools
| Munim tool | deskhand status | What we have, what is missing | Roadmap |
|---|---|---|---|
| `list_apps` | partial | the exact name first, then (macOS) the bundle id, the pid the name resolves to and the ordinary windows on screen (this Space only), e.g. `TextEdit  (com.apple.TextEdit, pid 412, 2 windows)`; other platforms give the bare name. Same apps, same policy as before; the daemon adds method `app_infos` and an older daemon is read as names only. Not yet: frontmost, several instances of one app | R3.5 |
| `get_app_state` | have | `read_tree`: compact view, `query`, closed menus, off-screen skipped, row folding. An app with an empty tree is read from its window's pixels (Vision OCR, macOS; `ocr` is the same read on request, and its texts can be aimed at by `click_at`, `hover`, `scroll` and `drag`; text only, positions approximate; Linux and Windows `unsupported`). Missing: dialog-first scoping, Electron opt-in, deltas | R2.1, R2.2, R2.7, R2.6 |
| `click` | partial | `press` by id (accessibility), and `click_at` at a screen point or an element's centre, single, double, triple or right (macOS; mouse events addressed to the app's process; only with the app in front, the point inside its own window, the person idle). Not yet checked against a live app | R1.3 |
| `type_text` | have | `type_text` at the caret (accessibility insert read back exactly; key events as fallback; held while you type; macOS). `type_secret` types a bound secret from the keychain or a mode-0600 vault file; the value is never returned (macOS; not checked live).  Windows: through the focused control's `ValuePattern` when the caret is known, else Unicode `SendInput` to the foreground app only (`foreground_required` otherwise); Linux: `EditableText.InsertText` at the caret, read back, a selection is refused (no safe replace). Windows and Linux are mock-tested, not yet checked on a real app. Also `append_text`, `set_value` | R1.5 |
| `press_key` | have | `press_key` chords (`cmd+a`, `Return`, `F5`) as events to the app without bringing it forward; held while you type; refuses plain characters in password fields (macOS). Windows (`SendInput`) and Linux on X11 (`xdotool`, XTEST) send only to the app that is in front and refuse the Windows or Super key and window switchers; Linux on Wayland says `unsupported` (no safe synthetic input). Mock-tested, not yet checked on a real app. Effect not read back | R1.5 |
| `scroll` | partial | `scroll` by lines or pixels, vertical and horizontal, at a point or an element's centre, read back through the scroll bars when there are any (macOS; same rules as `click_at`; not yet checked live). `perform scroll_to_visible` brings an element into view without a pointer, and `perform scroll:DY:DX` moves the scroll area's own bars (macOS, background-safe; checked live on TextEdit) | R1.3 |
| `activate_app` | have | `activate_app`: brings the app forward and checks it (macOS). The only tool that takes the front on purpose. Windows: `SetForegroundWindow`, which the foreground lock may refuse (then `verify_failed`); Linux: `_NET_ACTIVE_WINDOW` through `xdotool` on X11, `unsupported` on Wayland. Mock-tested, not yet checked on a real desktop | R1.5 |
| `launch_app` | have | `launch_app`: quiet start by default, front handed back if it comes forward on its own, exact process name reported (macOS). Windows starts a program by bare name (system folders and `PATH`, never the current directory, no shell; names that look like options, paths, URLs or documents are refused) and Linux a desktop entry (`gtk-launch`); both say plainly when no window of that name appears. Mock-tested, not yet checked on a real desktop | R1.5 |
| `screenshot` | partial | `screenshot`: one app's main window on its own (not a whole display, so a policy-blocked app can never be in the picture), shrunk to a size, with origin and pixels per point (macOS). No display capture, no password masking. `ocr` reads the same picture as text with boxes (macOS) | R2.5, R2.6 |
| `list_displays` | have | macOS: each display's index, size and position in points and the main one (CoreGraphics); a read with no app in it, nothing captured. `screenshot(display)` stays refused | R3.6 |
| `right_click` | partial | `click_at` with `button: right` (macOS; same rules; not yet checked live); `perform show_menu` opens an element's context menu through accessibility without a pointer | R1.3 |
| `drag` | partial | `drag` between two points or elements, in steps with the button held (macOS; same rules, both ends checked; not yet checked live; effect not read back) | R1.3 |
| `set_value` | have | `set_value`: replace and read back (macOS, Windows, and on a browser through the extension; Linux desktop says unsupported) | R1.5 |
| `zoom` | have | `zoom`: one rectangle (`x`, `y`, `w`, `h` in window points from the top-left corner, as a screenshot's pixel / scale gives them) of one app's main window, cut from a picture taken at the window's own resolution and shrunk only past `max_side`; the rectangle must lie inside the window (refused, never clamped), 4 to 4096 points a side. Same gates as `screenshot` (policy, read budget, taint guard); no display zoom (macOS; checked live on a scratch TextEdit window on 18 Dec 2026: a rectangle at the bottom shows the corner, one over the text shows it sharper than the screenshot, and negative, zero, oversize and past-the-edge rectangles are refused; Linux and Windows `unsupported`) | R2.5 |
| `hover` | partial | `hover` moves the app's pointer to a point or element (macOS; same rules; not yet checked live; effect not read back) | R1.3 |
| `point_at` | not planned | a visual pointer overlay that shows where a click lands; low value for task success. What we have instead is a pill saying which app is being used ([docs/trust.md](trust.md)) | R7 (P3) |
| `wait` | have | `wait_for` (element appears or disappears, value matches, window count, idle; event-driven with a polling fallback) and `settle` after actions; wait by plain duration is not offered on purpose | R3.1, R3.2 |
| `run_steps` | have | `run_steps`: at most 20 steps, all validated before any runs, stops at the first failure (platform-independent). Not yet: rollback, one trace segment | R3.4 |
| `select_text` | have | `perform select` with a character range, read back (macOS; Windows through `TextPattern` in UTF-16 units and Linux through AT-SPI `Text` in characters, both mock-tested and not yet checked on a real app) | R1.5 |
| `clipboard_read` | have | `clipboard_read`: off unless started with `--clipboard read` or `both` (macOS) | R3.7 |
| `clipboard_write` | have | `clipboard_write`: off unless `--clipboard write` or `both`; read back and checked (macOS) | R3.7 |
| `get_media_state` | have | reads a player's playing/paused, muted, time, duration and volume from its controls (the engine's tree read; only a fixed set of fields comes back, nothing the app wrote) | — |
| `media_control` | have | play, pause, mute, unmute or toggle a player's own button through the accessibility press, read again to confirm (`verify_failed` when nothing changed) | — |
| `file_picker_state` | have | macOS: lists the native Open panels in an app's own accessibility tree (ids last 120 s; no app-written text in the answer) | — |
| `file_picker_choose` | partial | macOS: chooses a file in a panel (only from `--upload-dirs`, exact selection checked, panel must close) or cancels it. The Go to Folder fallback cannot be completed on a panel run by another process (field not in the accessibility tree) | — |
| `open_resource` | have | `open_resource`: an http(s) or mailto address, a `file://` URL or an absolute or `~` path to an existing file or folder, handed to the system's opener (macOS `open -g`) in the background unless `activate`, in an app you name or the default one. Better: the host is read the way a browser reads it (no backslash or escaped host), the app that will open it is judged by the app policy (the default app is looked up through Launch Services, and a policy that lists apps refuses when it cannot be named), `--allow-sites`/`--deny-sites` apply to an address, a program or a page that runs (`.app`, scripts, anything with an execute bit, `.html`, `.inetloc`) is refused for the default app, any file for a terminal or script runner, a link file for any app, a page for any app but an editor, and a mail link may carry only to, cc, bcc, subject and body, and it is a change: stop, taint, budget and `--ask-actions open_resource` hold it. macOS only for now. | — |

## Browser tools
Until these are built, `deskhand-mcp` stays the browser path (said in every doc). Our browser support today is, through the extension (no `debugger` permission, decision D2): the page tree, press, append, fill (replace, read back), select option, hover, press key and a picture of the visible tab, on the tab the agent opened or took over (or the one the person is on); tabs: list (`browser_tabs`), open, select, close, navigate, with every address checked against the site policy before and after redirects. Firefox and Zen are written but not verified in a real browser, and nothing here has been run in a signed-in everyday Chrome. The page agent (fill, select, hover, keys) is tested in a real headless Chromium; the tab commands and the picture are tested against a fake `chrome` object and a fake extension, not yet in a browser with the extension loaded.

| Munim tool | deskhand status | What we have | Roadmap |
|---|---|---|---|
| `browser_open_tab` | have | `browser_open_tab`: a tab in a window of its own (not focused), address checked before and after redirects, closed when the agent disconnects (extension) | R6.1 |
| `browser_list_tabs` | have | ours is `browser_tabs`: id, title, address, active, yours; forbidden tabs by id only | R6.1 |
| `browser_use_tab` | have | `browser_select_tab` with `show` false: takes the tab over and leaves it where it is (not shown, not moved, not reloaded); forbidden sites refused | R6.1 |
| `browser_release_tab` | have | `browser_release_tab`: a tab the agent opened or took over stays open and is no longer the agent's | R6.1 |
| `browser_preserve_tab` | have | `browser_release_tab` on any tab of the agent's: it stays open (in the window it was opened in) and the agent loses it | R6.1 |
| `browser_select_tab` | have | `browser_select_tab`: shows the tab and takes it over (released, not closed, at disconnect); forbidden sites refused | R6.1 |
| `browser_close_tab` | have | `browser_close_tab`: only tabs the agent opened or took over | R6.1 |
| `browser_snapshot` | partial | `read_tree` on the current Chrome page | R6.2 |
| `browser_read` | have | `browser_read`: the page's words in reading order, paged, with `query` and `include_links`; hidden elements and field values left out; reports detected CAPTCHAs/bot-walls, their nodes named `eN` (read-only: ask the person to complete them; markers in open shadow roots are found, closed ones are not); no frames or shadow DOM in the text | R6.2 |
| `browser_screenshot` | partial | `browser_screenshot`: a tab the agent opened (it lives in a window of its own, shown there for the picture) or a taken-over tab that is already showing (`captureVisibleTab`, no new permission; the old server photographed any background tab through the debugger); no element or full-page capture | R6.2 |
| `browser_page_errors` | have | `browser_page_errors`: uncaught exceptions, console errors and failed requests (400 and up), the newest 50, addresses without query, fragment or credentials, never headers, cookies or bodies; needs the extension's debugger switch (off by default; Chrome only) | R6.3 |
| `browser_click` | partial | `press` on the current Chrome page; a click also moves focus (a text field gets the caret at its end); at a point, `browser_element_at` finds the control painted there and `press` presses it (a canvas or plain div is refused) | R6.3 |
| `browser_hover` | partial | `browser_hover`: synthetic pointer and mouse events (CSS `:hover` does not change) | R6.3 |
| `browser_type` | have | `type_text` on the current page: inserted at the caret of the focused field (a click on a text field puts it there), replacing a selection, read back; only in a tab the agent opened or took over; synthetic input, so the page sees an edit and not key presses; never a password, code or card field, nor a read-only one; a line break only in a multi-line field | R6.3 |
| `browser_fill` | partial | `browser_fill`: replace and read back (text, textarea, rich text, checkbox); one field per call; a field of an entered same-origin frame is filled like any other (see `browser_frames`) | R6.3 |
| `browser_select_option` | have | `browser_select_option`: by label or value, read back; a multiple select takes a list (`options`) and ends up with exactly those chosen | R6.3 |
| `browser_upload_file` | have | `browser_upload_file`: chooses local files in a file field (`FileInput` in the tree) through the debugger, reads back names and sizes; the page is told as the files are chosen, so a page that uploads on change does so at once. Only files from folders the person named with `daemon --upload-dirs` (none by default), ordinary readable files up to 100 MB, at most 20, never keys or credentials or a link that leaves the folder; asked about like any change (`--ask-actions browser_upload_file`); needs the debugger switch; no frames, no folder pickers | R6.3 |
| `browser_request_credentials` | have | `browser_request_credentials`: the person types into a small window of the extension that names the tab's real origin, and it goes straight into the page's fields (a password included); no value reaches the engine, the log or the model, the answer says which fields were filled. Text fields of the page itself only (no frame, read-only or hidden field); never submits; waits up to 10 minutes without holding the daemon (it starts the request and asks how it stands); what was typed is hidden from every later read. | R6.4 |
| `browser_press_key` | have | `browser_press_key`: with the extension's debugger switch on (off by default; Chrome only) a bare Enter, Tab, Escape or Backspace is a real key: Enter submits, Tab moves focus and says where (refused if it did not), Enter on a button labelled Send, Delete, Buy... is refused, Backspace is refused in a password field. Without the switch it is the synthetic key press | R6.3 |
| `browser_handle_dialog` | have | `browser_dialog` shows the open dialog and its id, `browser_handle_dialog` accepts or dismisses it by id; accepting a question that asks about deleting, sending or buying is refused; needs the debugger switch | R6.3 |
| `browser_close_all_tabs` | missing |  | R6.1 |
| `browser_navigate` | have | `browser_navigate`: an agent tab, address checked before and after redirects (a forbidden landing blanks the tab) | R6.1 |

**Tally against Munim's 42:** 26 have, 12 partial, 3 missing, 1 not planned.

## Tools Munim added after 0.18.0

This page's tables are pinned to Munim 0.18.0 (42 tools). Munim 0.20.1 (19 December 2026) lists 60: nothing was removed and these 18 were added (read from its `tools/list` on 21 December 2026). They are not rows in the tables above, and the check in `crates/mcp/tests/parity.rs` still reads the 0.18.0 list. The wider comparison is [vs-munim.md](vs-munim.md).

| Munim tool | deskhand status | Notes |
|---|---|---|
| `list_windows` | have | `list_windows` |
| `quit_app` | have | `quit_app` |
| `wait_for` | have | `wait_for` |
| `invoke_menu` | have | `menu_action`, and `menu_list` to read a menu |
| `perform_action` | have | `perform` |
| `set_window` | have | `manage_window` |
| `browser_scroll` | missing | no page-scroll tool (`scroll` is for desktop apps) |
| `browser_drag` | missing | |
| `browser_console` | partial | `browser_page_errors` lists uncaught exceptions, console errors and failed requests, not every console message |
| `browser_network` | missing | no decision yet; Munim never shows headers, cookies or query strings |
| `browser_evaluate` | missing | no decision yet; Munim keeps it off unless the person turns it on in `policy.json` |
| `browser_download`, `browser_list_downloads` | missing | |
| `run_script` | missing | `run_steps` and recipes cover fixed sequences, not loops |
| `start_recording`, `stop_recording` | partial | `deskhand daemon --record <dir>` writes a trace, and `deskhand recipe from-trace` turns it into a recipe; no screenshot after each action |
| `speak`, `listen` | missing | |

## What deskhand has that Munim's tool list does not
| deskhand | What it is |
|---|---|
| `watch_events` | wait for accessibility change events instead of polling |
| `browser_dialog` | whether the extension's debugger switch is on and the JavaScript dialog the current tab shows (id, kind, the page's words); needs the switch to see a dialog |
| `browser_element_at` | the control painted at a point of the current tab's page (CSS pixels from the top-left of the viewport): its id for `press` and `browser_hover`, role and label; only a control the last `read_tree` named (a container, a frame, a shadow root and a point outside the page are refused; page pixels, not screenshot pixels); nothing is clicked |
| `browser_frames` | the page's frames: an entered one (a same-origin frame of the page itself, not sandboxed, one level deep) has the id of its node, so its controls are in `read_tree` and its fields in `browser_form_snapshot`, and everything that acts on an element works in it; any other frame is listed with where it points (no query or fragment) and why it is not entered, and nothing in it is read; marks frames holding a detected CAPTCHA or bot-wall with its kind, also when the policy hides the frame's address. Read-only (R6.2, R6.11) |
| `browser_form_snapshot` | the page's form fields (text, textarea, rich text, select with its options, checkbox, radio) with each field's label kept apart from its value, whether it is required or invalid and what the browser says is wrong, and whether a fill can write it; a secret's value (password, one-time code, card number) is never listed; same-origin frames are counted, not entered; reports detected CAPTCHAs and bot-walls (including invisible ones likely at submit) with guidance to ask the person. Read-only (R6.3, R6.11) |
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

