# Conformance suite

One set of scenarios, written once over `Api`, run against every backend (roadmap R5.1). It answers "does this backend behave like the others, and where it does not, is that written down?". No real app is touched: the backends run over in-memory trees.

```
cargo test -p deskhand-conformance                       # 17 scenarios x 3 backends, one test each
cargo test -p deskhand-conformance results_table -- --nocapture   # the table below, generated
```

## How it works

| Piece | What it is |
|---|---|
| `Scenario` | a function `fn(&dyn Backend) -> Result<(), String>`; the list is `scenarios::ALL` |
| `Backend` | a name, a `Caps`, and `subject(Opts)`: a fresh engine over that backend's version of the fixture app |
| `Subject` | `Api` plus two things the *app* does: `shift_ui()` (a banner appears first in the window, so ids move) and `open_dialog()` |
| `Caps` | what the backend supports. A scenario asserts the feature works when it is claimed and is refused with `unsupported` when it is not; **nothing is skipped** |
| `Opts` | policy, self-heal on or off, and `lossy_writes` (the app ignores writes, so a read-back cannot match) |

Scenarios find elements by role and title, never by id, because ids are positions and fixtures differ. Every scenario is also a test of its own (`tests/conformance.rs` generates one per backend), so a failure names both.

### The fixture

Every rig builds the same app, `Fixture`, in its own terms: a window `Main` holding a button `Save`, a check box `Enable`, a text field `Name` (empty), a text area `Notes` (`héllo`), a password field `Password` (where the backend knows passwords), a label `Status`, a menu bar with a closed `File` menu holding `Open`, and a scroll area `Files` (0,100 400x200) with a row in view and a row at y=900. The window is 800x600.

## Capabilities today

| capability | fake | linux | windows | meaning |
|---|---|---|---|---|
| `checkbox_state` | yes | yes | **unsupported** | the tree shows `"true"`/`"false"` as a check box's value (UI Automation's toggle state is not read yet) |
| `press_verified` | yes | **unsupported** | **unsupported** | pressing a toggle reads the new state back (`verified`); macOS does, AT-SPI and UIA say "effect not read back" |
| `refuses_inert_press` | no | yes | yes | pressing something with no action is `unsupported`; the fake accepts any press |
| `append_text` | yes | yes | yes | verified append |
| `set_value` | yes | **unsupported** | yes | verified replace (AT-SPI has no safe replace) |
| `type_text`, `key`, `perform` | yes | **unsupported** | **unsupported** | input beyond the tree (not built on Linux and Windows yet) |
| `secure_fields` | no | yes | yes | a password has no value in the tree and refuses writes (the fake has no such field) |
| `bounds` | yes | yes | yes | nodes carry `bounds` |
| `offscreen_pruning` | no | yes | yes | the compact view leaves out what is outside the window or scrolled out of a scroll area, and says `(+N hidden)` (the fake does not prune) |
| `dialog_scoping` | yes | **unsupported** | **unsupported** | an open sheet or popover narrows the compact view to itself (AT-SPI and UIA have no `AXSheet`/`AXPopover` mapping, so a dialog is just another window) |

The generated table in the test output is the source of truth; this one is kept by hand, so when a backend gains a feature, flip its `Caps` and the matching row here in the same PR.

## Scenarios

`read_tree_has_a_root_app_node`, `ids_resolve_to_what_was_read`, `press_a_button`, `press_toggles_a_checkbox`, `append_text`, `set_value`, `input_beyond_the_tree`, `writes_that_do_not_stick_fail_verification`, `secure_fields_are_never_read_or_written`, `stale_ids_self_heal`, `policy_deny_blocks_reads_and_actions`, `compact_view_hides_closed_menus`, `dialog_scoping`, `bounds_and_offscreen_pruning`, `find_works_over_the_tree`, `errors_use_the_documented_codes`, `apps_diagnostics_and_metrics`. Each one's `claim` string (in `scenarios::ALL`) says what it protects.

## Adding a backend

1. Give the backend's crate a way to run over an in-memory tree. The Linux and Windows crates do it with a trait (`A11y`, `Uia`) and a `mock` module behind the `testing` feature; a backend with no such seam can use `FakePlatform` as its template and stay honest about what is real.
2. Add `crates/conformance/src/rigs/<name>.rs`: build the fixture above in the backend's terms, return a `Caps` that tells the truth, and give `subject()` the two hooks (`shift_ui`: insert a label `Banner` first in the main window; `open_dialog`: add a dialog `Confirm` with a button `OK`). `Rig::boxed(engine, shift, dialog)` does the rest.
3. Add `pub use` in `rigs/mod.rs` and one `per_backend!(<name>, <Type>);` line plus the table entry in `tests/conformance.rs`.
4. Run the suite. A failure is either a bug in the backend or a capability you have not declared; never edit a scenario to make a backend pass. If a scenario cannot hold for a good reason, add a `Caps` field and assert both sides.
5. Update the capability table above.

A real-app rig (macOS, or a Linux and a Windows run against the CI fixtures) is a `Backend` whose `subject()` drives the real engine over the fixture app in `ci/`; those are run by the `linux-atspi` and `windows-uia` jobs, not by `cargo test`, and are tracked under R5.1 and R2.10.

## What the suite found

Writing it exposed differences that are now named in `Caps` or in a scenario, not left implicit:

- A malformed id (`a.b`) is `invalid_input` on Linux and Windows but `not_found` on the fake; the scenario accepts either and nothing else.
- The fake accepts a press on a label; Linux and Windows say `unsupported` (`refuses_inert_press`).
- Windows shows no check box state, and neither Linux nor Windows read a toggle back.
- Linux and Windows have no sheets, so an open dialog is not scoped (a real gap, not just a table entry).

## Not covered

Events (`subscribe`), focus handback, clipboard and screenshots are not scenarios yet; they need a scripted bus on every rig. Real toolkits (GTK3 is exercised by CI; Qt, GTK4, WPF, WinUI, Electron) are R2.10.
