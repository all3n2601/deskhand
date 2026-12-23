# Conformance suite

One set of scenarios, written once over `Api`, run against every backend (roadmap R5.1). It answers "does this backend behave like the others, and where it does not, is that written down?". No real app is touched: the backends run over in-memory trees.

```
cargo test -p deskhand-conformance                       # 23 scenarios x 4 backends, one test each
cargo test -p deskhand-conformance results_table -- --nocapture   # the table below, generated
```

## How it works

| Piece | What it is |
|---|---|
| `Scenario` | a function `fn(&dyn Backend) -> Result<(), String>`; the list is `scenarios::ALL` |
| `Backend` | a name, a `Caps`, and `subject(Opts)`: a fresh engine over that backend's version of the fixture app |
| `Subject` | `Api` plus what the *app* or the person does: `shift_ui()` (a banner appears first in the window, so ids move), `open_dialog()`, `put_in_background()` (another app comes to the front) and `show_on_screen(texts)` (what the OCR engine will find in the window), and `detail()` (what the last refusal said beyond its code) |
| `Caps` | what the backend supports. A scenario asserts the feature works when it is claimed and is refused with `unsupported` when it is not; **nothing is skipped** |
| `Opts` | policy, self-heal on or off, `lossy_writes` (the app ignores writes, so a read-back cannot match), `restore_focus` and `ocr_engine_missing` (no `tesseract`, no OCR language) |

Scenarios find elements by role and title, never by id, because ids are positions and fixtures differ. Every scenario is also a test of its own (`tests/conformance.rs` generates one per backend), so a failure names both.

### The fixture

Every rig builds the same app, `Fixture`, in its own terms: a window `Main` holding a button `Save`, a check box `Enable`, a text field `Name` (empty), a text area `Notes` (`héllo`), a password field `Password` (where the backend knows passwords), a label `Status`, a menu bar with a closed `File` menu holding `Open`, and a scroll area `Files` (0,100 400x200) with a row in view and a row at y=900. The window is 800x600.

## Capabilities today

| capability | fake | linux (Wayland) | linux-x11 | windows | meaning |
|---|---|---|---|---|---|
| `checkbox_state` | yes | yes | yes | **unsupported** | the tree shows `"true"`/`"false"` as a check box's value (UI Automation's toggle state is not read yet) |
| `press_verified` | yes | **unsupported** | **unsupported** | **unsupported** | pressing a toggle reads the new state back (`verified`); macOS does, AT-SPI and UIA say "effect not read back" |
| `refuses_inert_press` | no | yes | yes | yes | pressing something with no action is `unsupported`; the fake accepts any press |
| `append_text` | yes | yes | yes | yes | verified append |
| `set_value` | yes | **unsupported** | **unsupported** | yes | verified replace (AT-SPI has no safe replace) |
| `type_text` | yes | yes | yes | yes | text at the caret of the focused control, read back. Linux: `EditableText.InsertText` (a non-empty selection is refused: no safe replace). Windows: `ValuePattern` when the caret is known, else Unicode `SendInput` to the foreground app |
| `perform` | yes | yes | yes | yes | `scroll_to_visible`, `focus`, `show_menu`, `increment`, `decrement`, `select`, through UIA patterns (Windows) or AT-SPI `Component`, `Action`, `Value` and `Text` (Linux), read back where the interface allows |
| `key` | yes | **unsupported** | yes | yes | `press_key`. Wayland has no safe synthetic input, so it is `unsupported` there on purpose ([wayland.md](wayland.md)); X11 uses XTEST through `xdotool`; Windows uses `SendInput` |
| `key_needs_front` | no | no | yes | yes | a key chord is refused with `foreground_required` unless the app is in front (input has no target but the foreground window; macOS and the fake only need it for `cmd`) |
| `system_chords_refused` | no | no | yes | yes | the Windows or Super key and window switchers (`alt+Tab`) are never sent: they would send the next keys somewhere else |
| `launch` | yes | yes | yes | yes | `launch_app`: Windows starts a program by bare name (system folders and `PATH`), Linux a desktop entry (`gtk-launch`); the name is validated before anything runs |
| `activate` | yes | **unsupported** | yes | yes | `activate_app`: read back from the front. Windows may refuse (the foreground lock): then `verify_failed`. Wayland clients cannot take the front |
| `secure_fields` | no | yes | yes | yes | a password has no value in the tree and refuses writes (the fake has no such field) |
| `bounds` | yes | yes | yes | yes | nodes carry `bounds` |
| `offscreen_pruning` | no | yes | yes | yes | the compact view leaves out what is outside the window or scrolled out of a scroll area, and says `(+N hidden)` (the fake does not prune) |
| `dialog_scoping` | yes | yes | yes | yes | while a dialog is open the compact view lists only the path to it and its controls, counts the rest as `(+N hidden)`, and says `dialog open: only it is shown…` (R2.2); `include_menus` shows everything and ids are the full tree's. macOS and the fake: an `AXSheet` or `AXPopover`. **Linux**: an AT-SPI `dialog`, `alert`, `file chooser`, `color chooser` or `font chooser` with the `MODAL` state (one that is not modal leaves the window under it usable, so it is just a window). **Windows**: a `Window` control whose `WindowPattern.IsModal` is true, wherever UI Automation lists it (below its owner, or at the top). On both the dialog keeps its `AXWindow` role (the node carries `modal`), so window counts and window management are unchanged. Menus and popup menus are not dialogs: the compact view closes them and `include_menus` opens them. Of several open modal dialogs the last listed (the newest) is shown |
| `window_management` | yes | **unsupported** | yes | yes | `list_windows` and `manage_window`: windows listed, moved, resized, minimized, restored and closed with a read-back, an unknown window `not_found`, a bad size `invalid_input`, a window in a state that cannot do it `conflict`. The fake keeps windows of its own; macOS does it through accessibility (not in this suite, which touches no real app). Windows: UI Automation `WindowPattern` and `TransformPattern` over the mock. Linux X11: EWMH requests to the window manager (`_NET_MOVERESIZE_WINDOW`, `WM_CHANGE_STATE`, `_NET_CLOSE_WINDOW`, `_NET_WM_STATE`, `_NET_RESTACK_WINDOW`) over the mock window manager. Wayland: `unsupported` on purpose, with the reason in the error detail (a client cannot list or move other clients' windows). `window_ids_match_the_tree` (R7.6) checks that every listed window id is the id of the node with that title in `read_tree` and that an element read inside a window is under that id, which a window lease relies on; it failed on the fake (which listed its windows by a count of its own) until the fake took its windows from its tree |
| `window_fullscreen` | yes | n/a (unsupported) | yes | **unsupported** | `fullscreen` and `exit_fullscreen` read back; where unsupported they change nothing. Windows has no operating-system full-screen state (an app draws its own), and a maximize is not one, so it is refused rather than approximated |
| `window_raise_needs_front` | no | n/a (unsupported) | yes | yes | a `raise` puts the window above other apps' windows (`SetWindowPos` without activation on Windows, `_NET_RESTACK_WINDOW` on X11), so it follows the foreground rule like a key chord: `foreground_required` with nothing written, in the plan and in `act`, while the app is in the background; under `--foreground allow\|ask` the engine brings it forward for that one action. macOS and the fake raise inside the app and need no front. No other window operation needs the front |
| `focus_watch` | **unsupported** | **unsupported** | yes | yes | an app that comes to the front after an action returned is counted as a late steal and named in the next result; with restore on and the person idle the front is handed back, and a change of front the person made is neither counted nor undone (R5.2). Windows reads the foreground window and hands back with `SetForegroundWindow`; Linux X11 reads `_NET_ACTIVE_WINDOW`; Wayland has no focus watch, on purpose; macOS has one of its own (not in this suite: it touches no real app) and the fake only replays scripted events. The rigs stage the late steal with a thread that changes the mock's front, so the model and the real monitor thread run; the OS calls under them are exercised by the CI jobs, not here |

| `ocr` | **unsupported** | **unsupported** | **unsupported** | yes | `ocr` lists the texts of the window as `AXPixelText` with boxes in screen points, in reading order, duplicates merged, texts below 0.3 confidence dropped, under ids (`o0`...) that `press` refuses. **Windows**: `yes` over a mock that hands canned boxes (the real call is `Windows.Media.Ocr` over a `PrintWindow` picture, see below). **Linux**: the recogniser (`tesseract`) is in place and reports `unavailable` with the install command when it is missing, but Linux has no picture of a window yet (no screenshots, R2.5), so with it installed `ocr` is `unsupported` and says why; the suite asserts both. **Fake**: no recogniser, `unsupported`. macOS has its own (Vision, not in this suite: it touches no real app) |

These are what the *model* does over its mock. The Linux model has two rigs because what it can do depends on the session; what the real `xdotool`, `gtk-launch`, `SendInput`, UI Automation and AT-SPI calls do is not exercised by the suite (nor by CI: the CLI has no `type`, `key` or `perform` command to drive them), so those wire calls are marked "NOT verified outside CI" in `bus.rs` and the safety rules around them are unit-tested in `crates/platform-windows/src/act.rs` and `crates/platform-linux/src/act.rs`. Window management (R3.6) is the one exception on Linux X11: `crates/platform-linux/tests/window_live.rs` (run by the `linux-atspi` job under Xvfb and openbox) lists, moves, resizes, minimizes and closes a real GTK window through the real EWMH requests, and prints what openbox does with restore, full screen and raise. The Windows wire calls (`WindowPattern`, `TransformPattern`, `SetWindowPos`) have no live check at all: they compile for `x86_64-pc-windows-gnu` and nothing more.

The generated table in the test output is the source of truth; this one is kept by hand, so when a backend gains a feature, flip its `Caps` and the matching row here in the same PR.

## Scenarios

`read_tree_has_a_root_app_node`, `ids_resolve_to_what_was_read`, `press_a_button`, `press_toggles_a_checkbox`, `append_text`, `set_value`, `input_beyond_the_tree`, `keys_are_safe_to_send`, `launch_and_activate`, `writes_that_do_not_stick_fail_verification`, `secure_fields_are_never_read_or_written`, `stale_ids_self_heal`, `policy_deny_blocks_reads_and_actions`, `compact_view_hides_closed_menus`, `dialog_scoping`, `bounds_and_offscreen_pruning`, `find_works_over_the_tree`, `errors_use_the_documented_codes`, `apps_diagnostics_and_metrics`, `a_late_front_steal_is_seen_and_handled_by_the_focus_watch`, `window_management`, `window_raise_follows_the_foreground_rule`, `ocr`, `window_ids_match_the_tree`. Each one's `claim` string (in `scenarios::ALL`) says what it protects.

## Adding a backend

1. Give the backend's crate a way to run over an in-memory tree. The Linux and Windows crates do it with a trait (`A11y`, `Uia`) and a `mock` module behind the `testing` feature; a backend with no such seam can use `FakePlatform` as its template and stay honest about what is real.
2. Add `crates/conformance/src/rigs/<name>.rs`: build the fixture above in the backend's terms, return a `Caps` that tells the truth, and give `subject()` the three hooks (`shift_ui`: insert a label `Banner` first in the main window; `open_dialog`: add a dialog `Confirm` with a button `OK`; `put_in_background`: another app is now in front). `Rig::boxed(engine, shift, dialog, background)` does the rest. A backend with a focus watch uses `Rig::boxed_with_late_front` and a fourth hook (`app_takes_the_front_later`: after N ms the fixture comes to the front by itself, and with `by_person` the keyboard is touched at that moment), and claims `focus_watch`.
3. Add `pub use` in `rigs/mod.rs` and one `per_backend!(<name>, <Type>);` line plus the table entry in `tests/conformance.rs`.
4. Run the suite. A failure is either a bug in the backend or a capability you have not declared; never edit a scenario to make a backend pass. If a scenario cannot hold for a good reason, add a `Caps` field and assert both sides.
5. Update the capability table above.

A real-app rig (macOS, or a Linux and a Windows run against the CI fixtures) is a `Backend` whose `subject()` drives the real engine over the fixture app in `ci/`; those are run by the `linux-atspi` and `windows-uia` jobs, not by `cargo test`, and are tracked under R5.1 and R2.10.

### OCR on Windows and Linux (R2.6): what is verified where

| piece | verified by |
|---|---|
| the shared glue (`deskhand_core::ocr::shot`: pixel boxes to screen points, one read at a time, time limit, the recogniser checked before a picture is taken, the reason a read failed) | unit tests on every machine |
| tesseract's TSV parsed into texts; how the program is found (`PATH`, absolute directories only) and run (argument list, picture on standard input, killed after 15 s, answer capped at 4 MiB) | unit tests with stand-in programs, on Linux and macOS |
| the real `tesseract` reading a generated picture of known text | `cargo test -p deskhand-platform-linux -- --ignored tesseract_reads`: run by the `linux-atspi` job after it installs tesseract, and by hand on a machine that has it |
| the real `Windows.Media.Ocr` reading the same picture | `cargo test -p deskhand-platform-windows -- --ignored windows_ocr_reads`: run by the `windows-uia` job |
| `PrintWindow` of a real window, end to end through `deskhand ocr` | the `windows-uia` job, on its WinForms fixture |
| a picture of a window on Linux | **not built** (no screenshots yet): `ocr` is `unsupported` there |

## What the suite found

Writing it exposed differences that are now named in `Caps` or in a scenario, not left implicit:

- A malformed id (`a.b`) is `invalid_input` on Linux and Windows but `not_found` on the fake; the scenario accepts either and nothing else.
- The fake accepts a press on a label; Linux and Windows say `unsupported` (`refuses_inert_press`).
- Windows shows no check box state, and neither Linux nor Windows read a toggle back.
- Linux and Windows have no sheets, so an open dialog is not scoped (a real gap, not just a table entry).
- Input differs by platform in ways a scenario can state exactly (R1.5): on Windows and X11 every key needs its app in front and the system's chords are refused; on Wayland there is no key at all. These are `key_needs_front`, `system_chords_refused` and `key`.

## Real toolkits (R2.10)

The mock rigs above say what the model does; this says what real toolkits hand it. The `linux-atspi-toolkits` CI job runs one fixture per toolkit under Xvfb and openbox, through the real `deskhand` CLI over AT-SPI, and the same driver ([`ci/linux/toolkit_check.py`](../ci/linux/toolkit_check.py), started by [`ci/linux-atspi-toolkits.sh`](../ci/linux-atspi-toolkits.sh)) checks each one. Every fixture ([`ci/linux/toolkits/`](../ci/linux/toolkits)) has the same names: a name field, a password field, a status label, `Save`, `Scroll to end` and `Open dialog` buttons, a 300-row list, a 200-row table (both much taller than the 150 px they sit in) and a modal dialog `Confirm` with an `OK` button. The older `linux-atspi` job (GTK3, `ci/linux/fixture.py`) stays as it was and also covers events, the daemon and the audit log.

What the driver asserts: the window and its controls are read with the right roles; the rows in view of the list and the table are read and the first row is among them; the last row is not, and the compact read counts what it left out as `(+N hidden)`; every row read has bounds and lies inside the scroll area; nothing lies outside the window; `press` works (a button changes a label), `append` into a field is verified, a password is neither read (not even its bullets) nor writable; after `Scroll to end` the rows read are the last ones and the first are counted as hidden; `Open dialog` shows a window `Confirm` with its `OK` button, and pressing it removes the window.

| Toolkit (as run in CI) | Result | Row folding | Bounds | Dialog | Text fields | What was found and fixed |
|---|---|---|---|---|---|---|
| **GTK3** (Ubuntu 24.04 package) | all checks pass | list: 8 of 300 rows read, `(+292 hidden)`; table: 6 of 200, `(+388 hidden)` | screen positions; rows inside the scroll area | a window `Confirm` with `OK`, gone after `OK` | `append` verified; the password is `password text` and has no value | rows scrolled out of view are *not showing* (no position outside the viewport), so they were dropped with no count: now counted. After a scroll the scrolled **viewport itself** reports not showing and no position, which hid the whole list: now looked through. Table cells scrolled out sit at `-2147483648,-2147483648` and were already pruned |
| **GTK4** (Ubuntu 24.04 package; 4.14 as far as I know, the job does not print it) | all checks pass, 4 skipped | list: 8 of 300 rows read and the rest counted, before and after a scroll; table (`Gtk.ColumnView`): builds only the rows near the view, so nothing to count (skipped) | **none offered**: GTK4 answers *screen* coordinates with `0,0` for every element (only the size is right) | a window `Confirm` with `OK` | `append` verified; the password entry is plain `text` (see below) | positions are read in *window* coordinates when a window at `0,0` has an element at screen `0,0` but window position elsewhere, and rows fold by those; `Node.bounds` stays empty, because `0,0` would send a click by position to the corner of the screen. The password is recognised by its bullets |
| **Qt 6** (PyQt6 from Ubuntu 24.04 apt) | all checks pass, 2 skipped (no scroll area to compare rows with) | list: 11 of 300 read, table: 5 of 200, rest counted | screen positions; no scroll-area node (Qt's list and table are not inside a `scroll pane`), so rows are compared with the window and by their *showing* state | a window `Confirm` (nested under the main window) with `OK` | `append` verified | a top-level `QWidget` is a `filler` under the application, not a `frame`: read as a window. Rows out of view are *not showing* (as GTK3): counted. The password field's own role is `password text`, yet deskhand's read of it came back with a value (the bullets), so it is also recognised by its bullets |
| **Electron** (33, npm `electron`, a minimal main process showing the same page as HTML; the whole step, install included, took 16 s) | all checks pass, 3 skipped (no scroll area; `append`) | list: 7 of 300 read, `(+293 hidden)`; table: the rows in view read, the rest counted, before and after a scroll | screen positions | the page's own `<dialog>`, read as a node `Confirm` with `OK` (not a window of its own) | `append` is **unsupported**: Chromium's inputs have `Text` but no `EditableText` | Chromium puts about ten nameless panels around a page, so a table's cells sat past the depth limit of 12 and were cut (`(+2 hidden)` on every row): the limit is 24. A row group (an unnamed panel) sits between a table and its rows: a row that is not showing is counted by being a row, not by its parent. The application is called `electron` on the bus, whatever `app.setName` says |
| **Qt 5** (5.15, PyQt5 from apt) | **not working in CI** | not verified | not verified | not verified | not verified | the window never maps and the app never registers: Qt's log says `Error in contacting registry: Not connected to D-Bus server` before the accessibility bus is connected, with or without `AT_SPI_BUS_ADDRESS`. Not tried further; a real Qt 5 app on a desktop session is untested |
| WPF, WinUI (Windows) | not done | | | | | the `windows-uia` job drives WinForms only |

Three rules in `crates/platform-linux/src/model.rs` come from this table, each with a mock-model unit test that reproduces what the toolkit sent: rows and cells that are not showing are counted in the compact view (`rows_a_toolkit_marks_not_showing_...`, `rows_under_a_row_group_...`); what hangs under an application is a window (`what_hangs_directly_under_an_application_is_a_window_...`); a viewport that is not showing is looked through (`a_scrolled_gtk3_viewport_...`); window coordinates stand in for screen ones where the toolkit has none (`in_a_toolkit_that_puts_everything_at_0_0_...`, with its counter-test `a_window_in_the_corner_...`); a field that reads as only bullets is a password (`a_field_that_reads_as_nothing_but_bullets_...`); the depth limit holds Chromium's wrappers (`the_cells_of_a_table_under_chromiums_wrapper_panels_...`).

Things to know when reading the table. It is one Ubuntu 24.04 image, X11 under Xvfb, one fixture per toolkit: a real application's layout is more varied. `press` is "accepted by the toolkit", not "effect read back" on every toolkit (the fixture checks the effect with the label). The dialog is opened by the fixture's own button, not by a person. Wayland compositors, GTK4 versions after 4.14 (which may report screen positions), Qt 5, KDE's own apps and real Electron apps with many windows are untested.

## Not covered

Events (`subscribe`), focus handback, clipboard and screenshots are not scenarios yet; they need a scripted bus on every rig. Real toolkits are in the matrix below (R2.10): GTK3, GTK4, Qt 6 and Electron on Linux are run by CI; Qt 5, WPF and WinUI are not.
