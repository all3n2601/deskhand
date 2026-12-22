# One Tool List Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `deskhand mcp` offers one tool list (60 tools, native names, no duplicates); `--compat`, `--legacy-names` and everything behind them are gone.

**Architecture:** First add to the native tools what only compat had (three folds into `press`, `scroll`, `launch_app`; five tools moved into two new modules). While compat still exists, each step is green and its tests are ported from `Compat::new(Local(..))` to plain `Local(..)`. Then audit the 35 shared-name tools, delete compat and legacy with the flags, then fix the docs and numbers.

**Tech Stack:** Rust workspace (`crates/mcp`, `crates/cli`), `cargo test`, clippy on macOS, Linux and Windows targets in CI.

**Spec:** `docs/superpowers/specs/2026-12-21-one-tool-list-design.md` (read it first; its "Disposition" table is the source of truth for what is dropped).

## Global Constraints

- One `tools/list`, native names, exactly **60** tools (55 native + `list_displays`, `file_picker_state`, `file_picker_choose`, `get_media_state`, `media_control`).
- No alias table, no second name set, no "compat" wording left in code, CLI help or docs (history notes in `PLAN.md`, `docs/roadmap.md`, `docs/audit-2026-12.md` and old `CHANGELOG.md` entries excepted).
- Every gate is unchanged: policy, leases, taint guard, risky-label gate, budgets, approvals, stop key, audit log. New tools go through `tools::call` like every other tool.
- Fold 1 (`press`): focus fallback only when `press` answers `unsupported`; any other refusal is final.
- Fold 2 (`scroll`): bar route (`perform` verb `scroll:dy:dx`) only for an element `id` with `unit: lines`; only `unsupported` falls through to the pointer; any other refusal is final; `unit: pixels` and `x, y` keep the pointer path.
- Fold 3 (`launch_app`): optional `wait_for_window_ms`, capped at 30 000.
- `file_picker_choose`: files only from `--upload-dirs` (default none, so `policy_blocked`), never keys or credentials, held by `--ask-actions`. Same rules as today.
- Each commit builds and passes `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`. The flags are removed outright (no "removed" error); an unknown flag is already a parse error.
- Foreground: `--foreground block|ask|allow` (default `block` = today's behaviour; policy-file key `foreground`). Under `allow` (or `ask` once approved) a pointer action or `cmd` chord on an app not in front brings that app forward for that one action, acts, then hands the front back; it never overrides `user_active`, the stop key, budgets, the risky gate or a window covering the point. `activate_app` stays the explicit tool and is held by `--ask-actions`.
- Pointer overlay (macOS): drawn by the indicator helper, click-through, never takes focus, never counted as a covering window, shown only for pointer actions that passed every gate (`click_at`, `hover`, `drag`, point scroll), off with `--no-indicator`.
- Never foreground an app in a live check (see the user's feedback note); tests here use the fake platform only.
- Commit messages end with `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`.

## Review Focus

Failure modes the spec implies that no single task's behaviour tests would otherwise catch; each has its test in the task named.

1. `press` on a *risky-labelled* text field with no press action must stay `risky_blocked`, not be focused around the gate (Task 1).
2. `scroll` by id under a stop or a spent budget must refuse and never reach the pointer (Task 2).
3. `file_picker_choose` with no `--upload-dirs`, and `media_control` after the stop key, refuse without touching the platform (Tasks 4, 5).
4. `run_steps` must reject every removed name and must not accept the five new tools (Task 7).
5. `deskhand mcp --compat` and `--legacy-names` fail to parse, and `--daemon` serves the five new tools (Task 7).
6. Under `--foreground block` (the default) every pointer tool and `cmd` chord still refuses an app that is not in front; under `allow` the hand-back still happens when the call fails, and is skipped when the person used the input (Task 8).
7. The overlay never appears for a refused call, never covers its own target (pointer tools must not see it as a window in the way), and a helper that dies does not break a pointer action (Task 9).

## File structure

- Modify `crates/mcp/src/tools.rs` (`press` ~line 1291, `launch_app` ~1303, `scroll` schema ~305 and handler; register new modules near lines 370-376 and 1156).
- Create `crates/mcp/src/desktop_tools.rs` (`list_displays`, `file_picker_state`, `file_picker_choose`; moved from `compat.rs` `displays` and `compat/picker.rs`).
- Create `crates/mcp/src/media_tools.rs` (`get_media_state`, `media_control`; moved from `compat/media.rs`).
- Delete in Task 7: `crates/mcp/src/compat.rs`, `compat/`, `compat_tools.json`, `legacy.rs`, the `Compat` and `Legacy` wrappers in `backend.rs`, their exports in `lib.rs`, `crates/mcp/tests/snapshots/tools.legacy.json`, `crates/cli/tests/compat_e2e.rs`.
- Tests under `crates/mcp/tests/`: port `click_focus`, `scroll_bars`, `displays`, `file_picker`, `media`, `open_resource`, `compat_browser`; touch `parity`, `size_guards`, `tool_docs`, `redteam`, `finder_read`, `browser_tools`.

---

### Task 1: `press` falls back to focus

**Files:** Modify `crates/mcp/src/tools.rs` (`"press"` handler); Test `crates/mcp/tests/click_focus.rs` (port).

**Interfaces:** Produces: native `press` behaviour only; no new names. Consumes: `perform` with `{"verb": "focus"}` (already native).

- [ ] **Step 1: Port the four tests in `click_focus.rs`** to run against `Local(Engine::new(Desk{..}, Policy::deny(vec![])))` calling `press`: `a_field_with_no_press_action_is_given_focus_and_the_answer_says_what_happened`, `a_pressable_element_is_pressed_and_never_focused`, `an_element_that_can_neither_be_pressed_nor_focused_keeps_the_presses_own_refusal`. Drop the fourth (it pins compat's `click_count`/`x,y` split; `click_at` is native and already tested in `pointer.rs`). Add `a_risky_labelled_field_with_no_press_action_stays_risky_blocked` (Review Focus 1): the same `Desk`, a field titled "Delete", policy with the risky gate on; assert the answer starts `error: risky_blocked` and `acts` holds no `focus`.
- [ ] **Step 2: Run** `cargo test -p deskhand-mcp --test click_focus` → the first and fourth new tests FAIL (press answers `unsupported`).
- [ ] **Step 3: Implement** in the `"press"` arm: on a result that is an error starting `error: unsupported:`, run `perform` verb `focus` on the same `id`; if that succeeds return the press text plus the sentence compat's `press_or_focus` used (`crates/mcp/src/compat.rs:255`: "no press action, so it was given keyboard focus ... nothing was clicked with a pointer"); if focus also fails return the press's own refusal. Reuse that function's wording verbatim.
- [ ] **Step 4: Run** the same command → PASS. Run `cargo test -p deskhand-mcp` to catch snapshot changes (`press` description gains one sentence: update `tools.native.json` by the snapshot test's documented regenerate command and note the byte change for Task 7's size guard).
- [ ] **Step 5: Commit** `feat(press): an element with no press action is given focus`.

### Task 2: `scroll` by id tries the scroll bars first

**Files:** Modify `crates/mcp/src/tools.rs` (`scroll` schema and handler); Test `crates/mcp/tests/scroll_bars.rs` (port).

**Interfaces:** Consumes: `perform` verb `scroll:{dy}:{dx}`. Produces: none.

- [ ] **Step 1: Port** `the_bars_move_and_no_pointer_is_used`, `each_direction_is_a_signed_line_count`, `an_area_with_no_bar_falls_back_to_the_pointer`, `any_other_refusal_is_final_and_the_pointer_is_not_tried` to call native `scroll` with `{"app", "id", "dx"/"dy", "unit": "lines"}`. Add `pixels_and_points_keep_the_pointer_path` (a call with `unit: "pixels"`, and one with `x, y`, never calls `perform`) and `a_stop_refuses_the_bar_route_too` (Review Focus 2: stop set, assert `error: user_stopped` or the engine's stop wording and zero `perform` and zero pointer calls).
- [ ] **Step 2: Run** `cargo test -p deskhand-mcp --test scroll_bars` → FAIL.
- [ ] **Step 3: Implement** in the `scroll` arm as in `compat.rs:494-519`: clamp `dy, dx` to the range `perform` accepts, try the bar verb, and on `unsupported` only continue to the pointer. The result text says which route ran ("moved the scroll bars" vs the pointer wording already there).
- [ ] **Step 4: Run** the test file and `cargo test -p deskhand-mcp` → PASS (update the `scroll` description in the snapshot as in Task 1).
- [ ] **Step 5: Commit** `feat(scroll): by element id, the area's own scroll bars first (background-safe)`.

### Task 3: `launch_app` waits for a window

**Files:** Modify `crates/mcp/src/tools.rs` (`LaunchArgs` at ~805, `launch_app` handler, schema at ~159); Test `crates/mcp/tests/integration.rs` (add).

- [ ] **Step 1: Test** `launch_app_can_wait_for_a_window`: fake platform where a window appears after launch; call with `wait_for_window_ms: 1000` → answer contains the launch text and `a window is open`; with a platform that never opens one and `wait_for_window_ms: 50` → still not an error, text contains `no window appeared`; `wait_for_window_ms: 60000` is clamped (no 60 s sleep: assert the call returns within the fake clock's bound, or assert the clamped value is passed to `wait_for`).
- [ ] **Step 2: Run** `cargo test -p deskhand-mcp --test integration launch_app_can_wait` → FAIL.
- [ ] **Step 3: Implement** `LaunchArgs.wait_for_window_ms: Option<u64>` and, after a successful launch, a `wait_for` on `window_count at_least 1` with `timeout_seconds = min(ms, 30000)/1000.0`, as `compat.rs:393-407` does. Add the argument to the schema with a short description.
- [ ] **Step 4: Run** → PASS; update the snapshot.
- [ ] **Step 5: Commit** `feat(launch_app): wait_for_window_ms`.

### Task 4: `list_displays`, `file_picker_state`, `file_picker_choose` become native

**Files:** Create `crates/mcp/src/desktop_tools.rs`; Modify `crates/mcp/src/lib.rs` (`mod desktop_tools;`), `crates/mcp/src/tools.rs` (list at ~376, dispatch at ~1156 beside `app_tools`); Test `crates/mcp/tests/displays.rs`, `crates/mcp/tests/file_picker.rs` (port).

**Interfaces:** Produces: `pub(crate) const NAMES: [&str; 3]`, `pub(crate) fn list() -> Value`, `pub(crate) fn call<B: Backend>(b: &mut B, name: &str, arguments: &Value) -> Option<ToolResult>`, the same trio `window_tools.rs` exports. Schemas are the ones in `compat_tools.json` for these three names (they already take `app`); annotations: `list_displays` read-only; `file_picker_state` read-only; `file_picker_choose` not read-only, destructive.

- [ ] **Step 1: Port tests** to `Local(..)`. Keep every behaviour test (`the_list_goes_through_as_a_read_of_the_machine_and_no_app_policy_is_asked`, `each_way_the_platform_can_fail_is_said_plainly`, `the_state_goes_through_and_a_choice_is_handed_over_as_the_engine_judged_it`, `nothing_goes_without_a_file_policy_and_bad_arguments_never_reach_the_engine`, `each_way_a_panel_can_refuse_says_what_to_do_in_the_pickers_own_terms`, `no_panel_at_all_is_a_not_found_as_the_old_server_said_it_and_not_an_empty_list`). Replace each `the_old_names_are_listed_with_their_schema` with `it_is_listed_read_only_with_this_schema` asserting the entry is in `tools::list()` (via `Backend::tool_list`), with the right `annotations`. Drop "old server" from test and assertion wording. Add `choosing_a_file_with_no_upload_dirs_is_policy_blocked` (Review Focus 3).
- [ ] **Step 2: Run** the two test files → FAIL (unknown tool).
- [ ] **Step 3: Implement** the module by moving `displays()` (`compat.rs:242`) and `compat/picker.rs` (`state`, `choose`, `refusal`); replace `app_of(st, a)` with the required `app` argument parsed through `tools::args`. Register in `tools::list()` and `call_tool`'s dispatch. Add `desktop_tools::NAMES` to the "unknown tool" list if one exists.
- [ ] **Step 4: Run** both files and `cargo test -p deskhand-mcp` → PASS (snapshot and `mcp_e2e` count updated in Task 7, so expect those two to fail until then; do not edit them here: note the expected new byte total in the commit message).
- [ ] **Step 5: Commit** `feat: list_displays and the file picker tools are native tools`.

### Task 5: `get_media_state`, `media_control` become native

**Files:** Create `crates/mcp/src/media_tools.rs`; Modify `lib.rs`, `tools.rs` (register as in Task 4); Test `crates/mcp/tests/media.rs` (port).

**Interfaces:** Produces: `NAMES: [&str; 2]`, `list()`, `call()` as in Task 4. Schemas from `compat_tools.json`: `get_media_state {app}`, `media_control {app, action: play|pause|toggle_play|mute|unmute|toggle_mute}`; the latter is not read-only (it presses). Consumes: `tools::call(b, "press", ..)` for the press, `Backend::tree_read` for reads, as `compat/media.rs` does.

- [ ] **Step 1: Port** all nine tests in `media.rs` to `Local(..)`; replace the last (`the_old_names_are_listed_with_their_schema`) as in Task 4. Add `a_stop_refuses_media_control_before_any_press` (Review Focus 3) if `the_app_policy_and_a_stop_apply_as_for_any_read_and_press` does not already assert zero presses after a stop; if it does, say so in the commit message instead.
- [ ] **Step 2: Run** `cargo test -p deskhand-mcp --test media` → FAIL.
- [ ] **Step 3: Implement** by moving `compat/media.rs` (350 lines) into `media_tools.rs`, swapping `super::{bad, str_arg}`/`super::native` for `tools::{args, ...}` and `tools::call`. Behaviour and wording unchanged except "old server" phrases.
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** `feat: get_media_state and media_control are native tools`.

### Task 6: Audit the 35 shared-name tools

**Files:** Create `docs/superpowers/specs/2026-12-21-one-tool-list-gaps.md`; Test: whatever the audit finds.

**Interfaces:** Produces: a table `tool | compat behaviour native lacks | verdict (present / folded / added / dropped)`; the "dropped" rows become the CHANGELOG `Dropped` section in Task 8.

- [ ] **Step 1:** For each name in the spec's 35-name list, read its arm in `compat.rs` (and `compat/forms.rs`, `compat/credentials.rs` for `browser_form_snapshot`, `browser_fill`, `browser_frames`, `browser_request_credentials`) against the native handler. Known differences to settle: `press_key` `modifiers` plus key names (native takes a chord string), `run_steps` limits (20 steps, 60 s batch wait; check `check_steps` and `MAX_STEPS`), `open_resource` argument names (`url` vs `resource`), `read_text` defaults (4000 chars, max 20 000), `wait`'s 30 s cap, `type_text` with `element_id`.
- [ ] **Step 2:** For each difference that is a real capability (not argument spelling), write a failing native test, implement it in the native tool, and commit it with the tool. Spelling differences are `present`.
- [ ] **Step 3:** Write the table, commit `docs: gaps between the compat and native versions of the shared tools`.

### Task 7: Delete compat, legacy and the flags

**Files:** the deletions in "File structure"; Modify `crates/cli/src/args.rs` (fields `legacy_names`, `compat`, usage line 276, parse arms 600-601, checks 887-893, tests 1329-1342), `crates/cli/src/main.rs` (371-391), `crates/mcp/src/backend.rs`, `crates/mcp/src/lib.rs`, `crates/mcp/tests/{parity,size_guards,tool_docs,redteam,finder_read,browser_tools}.rs`, `crates/cli/tests/mcp_e2e.rs`, `crates/core/src/outcome.rs` (comment), `ci/windows/fixture.cs` (comment), the bench scripts.

- [ ] **Step 1: Port `compat_browser.rs`'s 82 tests.** Keep a test if it asserts engine behaviour (a policy block, the risky gate, a secret never typed or filled, ownership of tabs, taint) that `browser_tools.rs` does not already assert; re-point it at the native tool names and argument shapes (`tab` not `tab_id`, an explicit `app`, ids from `read_tree`). Delete a test that only pins old names, old argument shapes or compat's current-tab bookkeeping. In the commit body, give counts: kept, deleted, already covered.
- [ ] **Step 2: Write the failing tests.** In `args.rs` replace the two flag tests with `mcp_compat_and_legacy_names_flags_no_longer_exist` (`p("mcp --compat").is_err()`, `p("mcp --legacy-names").is_err()`). In `mcp_e2e.rs` change the tool count 55 to **60**, delete the two `legacy_names_*` tests, and add `the_five_new_tools_are_served_through_the_daemon` (daemon plus `--fake`, `tools/list` contains them; `list_displays` answers `unsupported`; `file_picker_choose` is `policy_blocked`). Add to `redteam.rs` or `integration.rs`: `run_steps_rejects_every_removed_name_and_the_new_tools` for `click`, `get_app_state`, `edit_text`, `open_app`, `list_displays`, `media_control` (Review Focus 4).
- [ ] **Step 3: Run** `cargo test --workspace` → the new tests FAIL.
- [ ] **Step 4: Delete and edit** everything listed. Regenerate `tools.native.json` (delete `tools.legacy.json` and its test in `parity.rs:50`). In `size_guards.rs` add `DESKTOP_TOOLS_BYTES` and `MEDIA_TOOLS_BYTES` constants (measured, one-line justification each) and the `press`/`scroll`/`launch_app` description growth to `TOOL_LIST_BYTES_MAX`, in the file's existing style. In `parity.rs`/`docs/parity.md` drop the "deskhand-mcp" column and update the status column for the Munim tools the five new tools cover. Point `bench/bench.py` and `bench/bench2.py` at plain `deskhand mcp`; leave `bench/results*.json` untouched. `tool_docs.rs` line 142 (the `--legacy-names` sentence) goes; regenerate `docs/tools.md` with the documented command.
- [ ] **Step 5: Run** `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo build --release -p deskhand-cli`, then `./target/release/deskhand mcp --compat` exits non-zero. Expect all green and the tool count 60.
- [ ] **Step 6: Commit** `refactor: one tool list; remove --compat and --legacy-names`. (If clippy or tests need a fix that is not part of this task, make it a separate commit before this one.)

### Task 8: The foreground rule (`block | ask | allow`)

**Files:** Modify `crates/core/src/policy.rs` (policy-file shape, `FileShape` has `deny_unknown_fields`), `crates/core/src/engine.rs` (where `Facts.foreground` is read, ~1422 and ~1750, and the act path), `crates/core/src/plan.rs`, `crates/core/src/approvals.rs` (a `foreground` kind), `crates/cli/src/args.rs` and `main.rs` (flag and plumbing), `crates/mcp/src/protocol.rs` (`INSTRUCTIONS` sentence); Test `crates/core/src/engine.rs` tests (fake platform, which has a `frontmost` field), `crates/mcp/tests/pointer.rs`, `crates/cli/tests/approvals_e2e.rs`.

**Interfaces:** Produces `pub enum ForegroundRule { Block, Ask, Allow }` (default `Block`) in `deskhand_core`, `Engine::with_foreground(self, ForegroundRule) -> Self`, `Policy`/`PolicyFile` carrying an `Option<ForegroundRule>`, and `Cli.foreground: ForegroundRule`. Consumes `Foreground::{InFront, NotInFront, NotNeeded}` and the engine's existing activate action and focus hand-back (`crates/core/src/focus.rs`).

- [ ] **Step 1: Failing tests** on `Engine<FakePlatform>` with the front set to another app: `block_is_the_default_and_refuses_with_foreground_required` (every pointer tool and `cmd+s`, zero platform acts); `allow_brings_the_app_forward_acts_and_hands_the_front_back` (platform log order: activate target, act, activate previous; result text says it); `allow_hands_the_front_back_even_when_the_action_fails`; `allow_does_not_activate_when_the_person_used_the_input` (`user_active`, nothing sent, nothing activated); `allow_never_overrides_the_stop_the_budget_or_the_risky_gate`; `a_window_covering_the_point_after_activation_is_still_refused`; `ask_answers_approval_required_first_then_acts_once_approved_and_not_twice`; `dry_run_says_it_would_bring_the_app_forward_and_does_nothing`; `an_app_already_in_front_is_acted_on_with_no_activation_under_every_rule`; `an_accessibility_action_never_activates_under_allow`. In `args.rs` tests: `--foreground allow|ask|block` parse, anything else is an error, default `block`; a policy file with `"foreground": "allow"` loads, and an unknown value is refused. In `crates/mcp/tests/pointer.rs` pin the block refusal for `click_at` (by `x, y` and `id`), `hover`, `drag`, `scroll` by `unit: pixels` and by `x, y`, and `press_key` `cmd+s`.
- [ ] **Step 2: Run** `cargo test -p deskhand-core -p deskhand-mcp -p deskhand-cli` → the new tests FAIL.
- [ ] **Step 3: Implement** `ForegroundRule` and its plumbing. In the engine, when an action's `foreground` fact is `NotInFront` and the rule is `Allow` (or `Ask` with a matching approval), activate the target through the same policy-checked path `activate_app` uses, confirm it is in front (bounded wait, then `foreground_required` with the reason), run the action, then hand the front back with the existing focus restore (skipped when the person used the input). The audit log records the activation as its own entry. Add one sentence to `INSTRUCTIONS` and one to each affected tool description only if the existing `foreground_required` wording would now mislead; keep the byte growth in the `size_guards.rs` constants.
- [ ] **Step 4: Run** the three test commands plus `cargo test --workspace` → PASS.
- [ ] **Step 5: Commit** `feat: --foreground block|ask|allow, bring the app forward for one pointer action and hand the front back`.

### Task 9: Agent pointer overlay (macOS)

**Files:** Modify `crates/core/src/` (the `Activity` enum and `activity_begin`/`activity_end` emitters in `engine.rs` ~361), `crates/platform-macos/src/indicator.rs` (line format, helper drawing, `is_pill`), `crates/cli/src/exec.rs` (plumbing, if the sink changes); Test `crates/core/src/activity_tests.rs`, tests in `indicator.rs`.

**Interfaces:** Produces `Activity::Pointer { app: &str, x: i32, y: i32, kind: PointerKind }` with `PointerKind::{Move, Click, DoubleClick, Drag, Scroll}` (screen points, as the pointer tools take them); the helper line `P <x> <y> <kind>`; `indicator::encode`/`decode` and `Msg::Pointer { x, y, kind }`. Consumes the helper's existing pipe, `HELPER_ARG`, `clean_name` and `is_pill(pid, layer, w, h)`.

- [ ] **Step 1: Failing tests:** in `activity_tests.rs`, `a_pointer_action_that_passed_the_gates_emits_a_pointer_activity_with_its_point` and `a_refused_call_emits_no_pointer_activity` (blocked app, stop, `foreground_required`, risky, budget), `a_press_by_id_emits_none`, `a_drag_emits_its_start_then_its_end`. In `indicator.rs`: `pointer_lines_round_trip_through_encode_and_decode`, `a_malformed_pointer_line_is_ignored`, `screen_points_convert_to_cocoa_coordinates_on_the_main_display` and for a display left of the main one (pure function `to_cocoa(x, y, main_height) -> (f64, f64)`), `the_pointer_fades_after_its_linger_and_glides_between_two_points` (pure easing with a made-up clock, as the pill timing is tested), `the_overlay_window_is_recognised_by_is_pill_and_is_not_a_window_in_the_way` (extend `is_pill` to cover the overlay's size and layer), `the_overlay_is_off_with_no_indicator`.
- [ ] **Step 2: Run** `cargo test -p deskhand-core -p deskhand-platform-macos` → FAIL.
- [ ] **Step 3: Implement.** Emit `Activity::Pointer` from the engine just before delivering a pointer action, after every gate passed. `encode` the new line; the helper draws a 22-point pointer glyph in a click-through, non-activating, above-windows panel (the pill's own window recipe), glides about 150 ms from its last position, flashes a ring on `Click`/`DoubleClick`, and fades 1 s after the last event; its failure (helper dead, pipe closed) is swallowed so the pointer action itself is never affected (`starts_left` logic in `Indicator::report` already limits restarts; do not widen it). Draws no text.
- [ ] **Step 4: Run** the same command and `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` → PASS. No live run unless the person asks.
- [ ] **Step 5: Commit** `feat(indicator): an agent pointer shows where a pointer action lands (macOS)`.

### Task 10: Docs, numbers and notes

**Files:** `README.md`, `docs/tools.md` (generated), `docs/parity.md`, `docs/benchmark.md`, `docs/vs-munim.md`, `docs/quickstart.md`, `docs/trust.md`, `docs/versioning.md`, `docs/manual-tests.md`, `docs/migrating-from-deskhand-mcp.md`, `docs/assets/architecture.svg`, `docs/assets/compare.svg`, `CHANGELOG.md`, `NOTICE`, `CONTRIBUTING.md`, `PLAN.md`, `docs/roadmap.md`, `docs/audit-2026-12.md`; Test: `crates/mcp/tests/tool_docs.rs`, `crates/mcp/tests/parity.rs`.

- [ ] **Step 1: Re-measure** with the README's method (`docs/vs-munim.md` "Method"): tool count (60), `tools/list` bytes, start to initialize. Record the three numbers.
- [ ] **Step 2: Edit** each file (and add to `docs/focus.md` a section "Foreground actions and the pointer": the three rules and their defaults; what `allow` does and never overrides; that the real pointer is never moved because events go to the app's process; the overlay, what it shows and that `--no-indicator` turns it off; link it from the README Limits and `docs/trust.md`, and update `docs/vs-munim.md`: the agent pointer overlay and the foreground rule are no longer gaps, background pointer input still is): remove the "Drop-in for the old server" bullet and `--compat` install line from the README and replace the numbers in the README, `compare.svg` and `vs-munim.md` with the measured ones; delete the `--compat` column or rows from `benchmark.md` and `vs-munim.md` (keep the old measurements as history with a note that the mode was removed); shrink `migrating-from-deskhand-mcp.md` to a table `old name -> native tool` generated from the spec's disposition table; one-line "removed in the one-list change" notes in `PLAN.md`, `roadmap.md`, `audit-2026-12.md`; `architecture.svg` loses the compat box; `NOTICE` keeps the deskhand-mcp line but drops "the migration modes speak its tool names"; CHANGELOG gets an `Unreleased` entry: Removed (`--compat`, `--legacy-names`), Added (five tools, three folds), and the `Dropped` list from Task 6.
- [ ] **Step 3: Check** `git grep -n -i "compat\b\|--compat\|legacy-names\|drop-in" -- . ':!bench/results*.json' ':!CHANGELOG.md' ':!target'` shows only the historical notes allowed in Global Constraints. `cargo test --workspace` passes (docs tests included).
- [ ] **Step 4: Commit** `docs: one tool list`; push the branch and open one PR titled `refactor: one tool list (remove --compat and --legacy-names)`.

---

## Self-review

- **Spec coverage:** goals 1-6 are Tasks 7 and 9; folds and five tools are Tasks 1-5; the shared-name rule is Task 6; tests, parity, size guards and snapshots are Task 7; bench scripts and the old results are Task 7; registration was already changed by the user's request (no task).
- **Names are consistent:** `desktop_tools`, `media_tools`, `NAMES`, `list`, `call` are defined in Task 4 and reused in Task 5.
- **Proportion:** the plan states interfaces, test names and the values the spec fixes; bodies are left to the implementer except the wording to reuse from `compat.rs`.
