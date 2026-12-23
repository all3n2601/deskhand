# Roadmap: beating Munim Computer Use, and what only deskhand can do

Status: proposed, 17 Dec 2026. This supersedes the unfinished milestones in `PLAN.md` (M3.5, M4 remainder, M5, M7) and adds everything the competitive analysis found. Where this page says something about Munim it comes from a read-only analysis of his repository at release 0.18.0 (commit `e1d33d7`), which we have not independently verified; claims that rest on his README marketing are marked as such.

**Progress (updated as work lands):**
- R0.1 focus protection merged (PR #17). R0.2 credits and sourcing rules and R0.3 parity matrix with guard tests: PR #19.
- **R0.4 done: the benchmark against Munim 0.18.0** (`docs/benchmark.md`). It first looked like a large loss on big folders; part of that was my harness leaking Finder windows (corrected in the doc). What was real: our read cost grew with the number of rows (326 ms at 5,000 files against his 46). **R2.11 (visible rows only) fixes it**: we now read 27 / 29 / 37 ms at 100 / 1,000 / 5,000 files against his 37 / 38 / 46, with 13% smaller output in compatibility mode.
- **R2.1 done (macOS), R2.2 done (unit-tested only):** apps that ship the Electron framework get `AXManualAccessibility` set on first read (once per process, not `AXEnhancedUserInterface`, which changes window animation). On a fresh VS Code the old build read 28 lines and no web area; the new one read 32 and found the `AXWebArea` (first read waits 400 ms for the tree to build). While a sheet or popover is open, the compact view lists only its path and the dialog and counts the rest as hidden; `include_menus` still reads everything. Not exercised on a real sheet: TextEdit only opens one when it is in front, and the test would have taken your foreground. Also fixed a latent bug: `find_by_id` walked by position, which was wrong for any view that leaves siblings out (R2.11's skipped rows included); it now matches by id. Protocol 0.7.0 (`note`).
- **R1.1 done on macOS:** one new tool, `perform`, with verbs `scroll_to_visible`, `focus`, `show_menu`, `increment`, `decrement` and `select` (a character range, counted so that emoji work). All go through the accessibility API, so no pointer, no keys, no change of front app, and every outcome now says `via ax`. Checked on a scratch TextEdit document with the front app watched (T3 Code before and after, 0 steals): select and focus verified, `show_menu` accepted but not read back, `scroll_to_visible` and `increment` correctly refused by a text area. Not checked on a real slider or scroll area. Windows and Linux answer `unsupported` (R1.5). Protocol 0.8.0.
- **R1.2 done on macOS, with the part of R1.4 it needs:** `type_text` inserts at the caret of the focused control (accessibility insert, read back exactly, replaces a selection; key events carrying the characters as the fallback) and `press_key` sends chords. **Yield to the human:** before any input goes out, the system idle time must be at least 0.35 s; it waits up to 5 s, then sends nothing and returns `user_active` (a held key never lands in your typing). Measured: our events do not reset the idle timer, and during one test run the idle time showed a real touch by the person, which the rule would have held for. **Foreground rule:** `cmd` chords are refused with `foreground_required` unless the app is in front, because measured on a background TextEdit `cmd+a` and `cmd+z` were silently ignored (menu shortcuts go through the front app's menu bar) while plain keys, shift, ctrl and arrows worked. Password fields: typing and plain characters refused. Live check on a scratch TextEdit document: typing with an emoji and a newline verified exactly, replace-selection, a lone key, `shift+b`, `Left` then typing at the new caret, a refused `hyper+x`, a refused background `cmd+a`; the front app never changed. Not checked: the yield branch against a real concurrent typist, `cmd` chords on a front app, apps that ignore background key events, non-US layouts for shortcuts. Windows and Linux say `unsupported` (R1.5). Protocol 0.9.0.
- **R3.5 partly done (macOS): `launch_app` and `activate_app`.** Launch is quiet by default (`open -g`) and returns in about 0.15 s; some apps show themselves seconds later (VS Code did, 3 to 6 s after start, in a first version that only watched 2.5 s), so a guard thread watches for 12 s and hands the front back unless the person has used the keyboard or mouse or has gone to a third app. The result names the exact process name to use afterwards (`Visual Studio Code` runs as `Code`). `activate_app` brings an app forward and checks it, and the focus guard does not count that as a steal. Live: quiet launch of TextEdit and VS Code left Discord in front at 3, 7 and 14 s while metrics showed one late steal; activate and hand back verified. Names that look like options or paths are refused before `open` runs; policy applies to the name given. A security review of this change found three real gaps, all fixed with tests (two mutation-checked): the policy name for an app is now resolved the same way launch and activate resolve it (so denying `Code` also stops `Visual Studio Code`), a deny now also catches other spellings the system accepts (`textedit`, `TextEdit.app`; an allow stays exact), a launch is checked again once the app runs under its real name, and activate waits while the person is using the keyboard or mouse. Still open from R3.5: quit, and a richer `list_apps` (bundle id, pid, window count). Protocol 0.10.0.
- **R3.4 partly done: `run_steps`** (any platform). Up to 20 steps, every step checked before anything runs (known tool, arguments parse as the tool's own, key and verb valid, an app named), stops at the first failure and says that earlier steps were not undone, one optional read at the end. Not yet: rollback of value edits, and recording a batch as one trace segment (each step is traced as its own action today). Also in this change, a second security-review fix: the allow-list identity of an app is now its innermost bundle name (`Platform::own_name`), so an allow for `Zen` no longer reaches `Zen Helper` (this was wrong before this session's changes too).
- **R2.8 done: `find` and `read_text`** (any platform). `find` returns ids with the window or group each hit is in, by text (title or value) and/or role; `read_text` returns an element's whole text in pages (the tree cuts values at 80 characters). Live on TextEdit: a 233-character value with an accent, an emoji and newlines read back exactly in two pages, and a three-step `run_steps` (select, Right, type) put the character where expected.
- **R2.5 partly done (macOS) and R3.7 done (macOS): `screenshot`, `clipboard_read`, `clipboard_write`**, through one new `capability` call (protocol 0.11.0). A screenshot is one app's main window taken by window id (occluded or in the background is fine, nothing else is in the picture), shrunk with `sips` to `max_side` (default 1568), with the window's origin and size in points and pixels per point in the text, as an MCP image. Deliberately no whole-display capture: that would show an app the policy blocks. As you decided, no password masking: the picture is what is in the window. The clipboard is off unless the daemon or server is started with `--clipboard read|write|both`; write is read back and checked; the audit log records kind and size, never text; traces never record either. Live: window pictures at 1172x976 and 400x333 pixels with correct scale; clipboard write/read/restore round trip verified (with the person's clipboard saved and put back). Still open from R2.5: `zoom`, display capture (needs its own policy answer), `doctor` guidance for the permission.
- **R8.1 started (macOS signing path, untested with a real certificate):** `scripts/release-macos.sh` (universal build, hardened runtime, timestamp, fixed identifier, optional notarization), `.github/workflows/release.yml` (tag-triggered, refuses to publish unsigned) and `docs/releasing.md`. Verified here only with the existing `Apple Development` certificate. **Blocked on you:** a `Developer ID Application` certificate (account holder, via Xcode) and an App Store Connect API key; Windows signing needs a separate certificate.
- **R2.3 done on macOS: geometry on `Node`** (`bounds`, protocol 0.12.0), shown with `read_tree include_bounds`, and `element_at(x, y)` maps a screen point (for instance from a screenshot) to the smallest element there. Linux and Windows do not fill bounds yet (R2.4).
- **Status at 18 Dec 2026 (after PRs #22 to #52):** roughly **42% of the whole plan by effort** (R0 92%, R1 73%, R2 55%, R3 56%, R4 51%, R5 24%, R6 43%, R7 11%, R8 36%) and about **70% of the P0 items**. An estimate with the same weights as before (S 0.5, M 1.5, L 4, XL 8 days), not a measurement. Landed since the last note: settle, `wait_for` and `expect` (R3.1 to R3.3); tree deltas (R2.7); trust: user stop, risky-action gate, budgets, audit hash chain and rotation, red-team suite, taint guard and shadow policy (R4.3, R4.4, R4.6 to R4.8, part of R12 in the working notes); pointer actions and anchored targets (R1.3); menu tools, undo and dry run (R1.6, R3.8, R3.9); Windows and Linux input behind trait seams, geometry and off-screen pruning there, and a conformance suite (R1.5, R2.4, R5.1); browser tabs and form tools, extension-only (R6.1, R6.3); Python and TypeScript SDKs (R7.1); generated tool reference, quick start, `doctor` fix hints, changelog, npm and registry scaffolds (R8.4, R8.5, R0.5, R0.6). **Not done:** OCR (R2.6), `zoom`, window management (R3.6), policy v2 and approvals (R4.1, R4.2), secrets (R4.5), the focus watcher and speed work on Windows and Linux (R5.2, R5.3, R5.5), Firefox and Zen verification (R6.5), replay as a product, trace viewer, sandbox image, recipes (R7.2 to R7.9), and a real signed release (R8.1, blocked on a Developer ID certificate). **Not verified on a real machine:** every pointer action, menu tool, undo, the typing focus checks, the Windows and Linux input paths, the browser tab tools in a signed-in browser, the user-stop key sampler, and the taint guard against real apps; each PR lists what to check by hand.
- **How this was built, and what it cost:** nine parallel workers wrote the first wave, five the second; an automated security review of every push found real problems in almost every PR (policy bypasses, gates that failed open, cross-session ownership, a rotation that deleted evidence), each fixed with a test that failed first. One lesson: two PRs that passed CI alone and were merged one after the other broke `main` (fixed in #51); merging now waits for a fully green run and a build of `main` before the next one.
- **Status at 18 Dec 2026, later:** OCR on macOS (R2.6), window management on macOS (R3.6), the trace and audit viewer (R7.3), cached tree reads on Linux and Windows (R5.3) and secrets typed without the agent seeing them (R4.5) are merged: about **47%** by the same estimate. Three of these were written by other providers (Grok, Composer, Gemini) under the same rules; each PR was reviewed here, and the secrets PR was tightened before merging (exact binding names, secure fields only, no web pages, no Tab or newline in a secret, re-checked focus before every chunk, binding names built like an allow-list). The limits that remain are in `docs/trust.md`.
- **Status at 18 Dec 2026, evening:** eight more PRs merged (#64 to #72). **Native read format (R2.9):** names like `e12` instead of positions, roles without `AX`, folded closed menus; on a Finder-shaped fixture 3,862 B against 5,253 B before (Munim's 4,624 B); the live Finder number is still to be measured with a window open. A review found that browser tools did not resolve the names (fixed before merge). **Recipes (R7.7):** `deskhand recipe list|show|validate|run`, five built-ins, parameters substituted as data only, a project `./recipes` file can never replace a built-in or user recipe (an identical copy is fine), `quit_app` in a recipe needs `--allow-quit`. **Replay as a product (R7.2, first part):** `deskhand replay` through every gate, targets re-resolved by role, title and ancestors and never by recorded id; real-desktop replay needs `--live` and `--allow`; keyboard commits are refused under `--risky deny`; nothing runs after a divergence except uniquely re-resolved element steps. **`zoom`, `quit_app`, richer `list_apps` (R2.5, R3.5):** `quit_app` is a polite terminate that never touches deskhand's own process chain (the kernel's peer pid, every pid the client ever used, the responsible process) nor a fixed list of system components; a session whose pid list fills up refuses quit for good. **Policy v2 and approvals (R4.1, R4.2 core):** a third decision `ask`; a parked action returns `approval_required`; an approval is bound to the exact action as it will be dispatched (after self-heal), single use, expiring, session-bound, audited; the approver is a separate connection or `deskhand approvals`. **The honest limit:** an agent with a shell on the same account can run `deskhand approvals approve` itself, so this protects against an agent that only has the tools; the menu-bar prompt that would make it a real boundary is not built. Every PR had two or three rounds of independent security review; the worst finds were a gate that judged the element before self-heal moved the action, a recipe search path that let a cloned repo replace a built-in, a replay that ran a downloaded trace on the real desktop, and an eviction that could push the host app out of the quit protection. Live on a scratch TextEdit: `list_apps` fields, the new read format, `zoom` (correct region, bad rectangles refused), `quit_app` refusals; the front app never changed. Not run live: `quit_app` of an app with unsaved text, the approvals flow, replay and recipes against real apps.
- **Approval prompt (R4.2), added after that:** `deskhand daemon --approver prompt` shows a native dialog for each parked action and refuses socket decisions (macOS). Live: a parked `launch_app` reached the dialog, an agent's own `approvals.decide` was refused, and the dialog's Approve let the repeat run once. Not a boundary against another automation tool or a shell, which can press the dialog's button. **`--approver auth`** (same flow, answered with Touch ID or the account password through LocalAuthentication) protects the decision itself: approving needs a touch or the password, which a program cannot supply (it does not protect the daemon's own launch settings from an agent with a shell). Not a menu-bar icon, and not for an in-process `mcp`.
- **Live recipe checks, 18 Dec 2026:** on a scratch TextEdit (`--allow TextEdit --risky deny`, in process): `textedit-new-document`, `textedit-append-text` and `textedit-replace-text` ran and read back correctly with `verified` steps, and the front app stayed the same throughout. A `quit_app` recipe is refused without `--allow-quit`. `quit_app` of TextEdit with unsaved text did not lose it: it returned `still_running` after 5 s with TextEdit's own save dialog up, and exited (verified, 50 ms) once the documents were closed. Repeated `quit_app` calls while the dialog was up each returned `still_running` and left the dialog for the person to answer; the dialog had to be cancelled by hand. Still not run live: `replay` against a real app (there is no live recording yet), the approvals flow with a real approver beyond the earlier prompt and auth runs, and `--approver auth` with a cancel and a wrong finger.
- **Scheduled runs (R7.2), 19 Dec 2026:** `deskhand scheduler` and `deskhand schedule list|validate|run|resume`: a recipe every so often through a daemon, with `pause`, `skip` and `retry` failure policies. A start never runs at once, a missed run is not made up, `retry` only repeats a run that stopped at step 1 with a code that says nothing was done, a refusal is never retried, the person's stop holds a run without failing it, and a schedule that fails `max_failures` runs in a row stays paused across restarts until `schedule resume`. Recipes with `quit_app` and project recipes are never scheduled. Live: one run and one scheduled run on a scratch TextEdit through a real daemon, front app unchanged. Not done: reload without a restart, and a live failed or retried run (a time of day was added later, in the PR after the event-driven runs).
- **Event-driven recipe runs (R7.2), 19 Dec 2026:** `deskhand trigger list|validate|run|resume` and triggers served by `deskhand scheduler`: a recipe that runs when an app changes, through the daemon (it decides which apps may be watched). What changed never reaches the recipe; events during a run and a cooldown after it are ignored and queued echoes dropped; `max_per_hour` pauses a trigger that feeds itself; a recipe that acts in the app it watches needs `on` or `contains`; no retry; failures pause as for schedules. Live on a scratch TextEdit: one matching change ran the recipe once, an unrelated one and a repeat inside the cooldown did not. Not done: a failing live run, reload without a restart.
- **Firefox family verified (R6.5, first part), 19 Dec 2026:** `node extension/test/firefox.mjs` runs the extension, native host, daemon and `deskhand mcp` against a real headless Zen 1.27b with a throwaway profile, and checks each browser_* result in the real page over BiDi: 12 of 12 passed, twice. It found a real bug (a first `browser_open_tab` over a daemon answered `no_lease`: fixed). Not done: Firefox itself (not installed here), a signed-in everyday browser, the permanent signed install, JS dialogs and iframes, and browser tasks in the eval suite.
- **R6 recomputed, 22 Dec 2026: 40%** (13.5 of 34 days; the 18 Dec figure of 43% was 7.7 of 18). Same weights as above (S 0.5, M 1.5, L 4), still an estimate. Credit given for the original rows: R6.0 0.5 of 0.5 (D2 decided: extension plus a debugger permission behind an off-by-default switch), R6.1 4 of 4, R6.2 3 of 4 (no cross-origin frames or shadow DOM), R6.3 3.5 of 4 (`wait_for_selector` is ignored), R6.4 1.5 of 1.5, R6.5 1 of 4 (Zen only; see the note above). That is 13.5 of 18, or 75% of the scope as it stood. Rows R6.6 to R6.12 (a health check, custom dropdowns, real keystrokes, batch fill, stable ids, a CAPTCHA detector, text search) add 16 days with none done, so the share falls to 40% although more of the browser work is built. A different split of credit moves the result by a few points, not by more than that.
- **Merged to `main`, 22 Dec 2026 (PRs #114, #115, #117, #120, #121, #124, #126):** **R6.5 second half done** (#120): browser tasks are in the eval suite, nine tasks on a fake browser behind the real bridge (scripted 3 of 9, read-once 7 of 9, role 9 of 9, 0 violations). Real Firefox itself is still not verified (only Zen), so R6.5 is not closed. **R6.6 done** (#121): ping and pong between daemon and extension, a watchdog, silent-extension detection with an `unavailable` reason, a Chrome `alarms` keepalive, reconnect-window routing, keepalive back-off and `doctor` ageing; checked live in headless Chrome for Testing (4 of 4). **Extension store readiness (#117), docs only:** permission and privacy pages, Chrome and Firefox listing drafts, deterministic zip packaging; nothing is submitted to a store, and the review listed open findings (an over-length Chrome description, no store icons, a Firefox data-collection declaration). **Release and CI (#115):** R0.6 can now be exercised without secrets (a green dry run on GitHub with a universal build, an unsigned draft-prerelease path that has not been run on a tag), CI runs once per change, the extension, launcher and version-check tests run in CI, extension zips are built as artifacts, and a non-blocking `cargo-deny` audit exists. R8.1 stays blocked on the Developer ID certificate, and its `sign` and `publish` jobs are the only untested parts; R8.2 is unchanged (the launcher's tests now run in CI). Also merged: trace redaction of dialog messages and upload summaries (#124) and private-from-birth bridge and daemon sockets (#126, see the Security note under R4).
- **R6 recomputed again, 22 Dec 2026, counting only what is merged to `main`: 47%** (16 of 34 days; was 13.5 of 34 = 40% earlier the same day). Same weights (S 0.5, M 1.5, L 4), same credit as the bullet above plus two changes: R6.5 goes from 1 of 4 to 2 of 4 (Zen verified, plus the eval-suite browser tasks; real Firefox still missing; this split of the R6.5 credit is my estimate and a different one moves the result by a few points) and R6.6 from 0 of 1.5 to 1.5 of 1.5. Arithmetic: 13.5 + 1 + 1.5 = 16; 16 / 34 = 47.1%. Store-readiness docs (#117) are not a roadmap row and earn no credit. R6.7 to R6.9, R6.11 and R6.12 count 0 until they merge, and R6.10 (stable ids) is not started, so it counts 0. The whole-plan figure (42% on 18 Dec, and 47% later that day) is not recomputed: only R6 has been re-derived since, and the other rows' inputs have moved with merged PRs that have not been re-scored, so a new figure would be a guess. **Superseded the same day by section 12 below**, which re-scores every row against the code on `main`: the whole plan is re-derived there, and R6 is 24 of 34 days (71%), not 47%, because six more R6 rows merged.
- **Merged to `main` later on 22 Dec 2026 (PRs #128, #116, #118, #119, #122, #125, #123).** What each delivered, and what was only run in tests. The per-row credit is in section 12.
  - **One tool list (#128).** `deskhand mcp` offers one list of 60 native tools; `--compat` and `--legacy-names` are removed. Added: `--foreground block|ask|allow` and a macOS pointer overlay. **Tests only: not run against a real app** (the bring-forward and hand-back, the overlay; `docs/manual-tests.md` has the checklist). It also loosened the browser guards (native tools reach the person's active tab, an agent can close a tab the person had open); the changelog lists them under Dropped.
  - **R6.12 text search (#116).** `find` and `read_tree query` already reached browser pages; added exact-first ranking, role names in any case, `did you mean` hints, parents kept on `read_tree query`, and a fix for hidden child text leaking into an accessible name. Checked live in headless Chrome for Testing on a fixture (a before and after table in the PR body); not in `docs/manual-tests.md`. Shadow DOM is not entered.
  - **R6.11 CAPTCHA detector (#118).** reCAPTCHA, hCaptcha, Turnstile, Cloudflare interstitials, Arkose, a generic prompt, and an at-submit warning, shown by `browser_form_snapshot`, `browser_read` and `browser_frames`; detects and reports only. Run on static fixtures in headless Chromium and, per the PR, a live headless Chrome run. **No real third-party widget or site was tried** and the run is not in `docs/manual-tests.md`.
  - **R6.9 batch fill (#119).** `browser_fill` takes `entries` (1 to 40) and answers `N of M committed` with only the failures. fake-backend tests (`crates/mcp/tests/browser_fill_form.rs`), three mutation checks reported in the PR, three live runs in headless Chrome on a 16-field fixture (14 committed, the two fields the page resets reported). **Fake-backend only:** a page that navigates or opens a dialog mid-batch; no Firefox. `docs/migrating-from-deskhand-mcp.md` still said batch fill was dropped until this change.
  - **R6.7 custom dropdowns (#122).** `browser_select_option` chooses by label in react-select-style comboboxes, `ul`/`li` lists and typeaheads, and reads the choice back. 12 of 12 live in headless Chrome on fixtures, twice (`docs/manual-tests.md`). **Not run:** a real Greenhouse, BambooHR or Paylocity page, the debugger's real-click path, Firefox; chip-style multi-selects are refused.
  - **R6.8 real keys, real typing, ISO dates (#123).** With the debugger switch on: caret keys and shift-selection as real keys, real typing into key-driven fields (input masks) with read-back, and `browser_fill` for `date`, `time`, `datetime-local`, `month` and `week`. Live in headless Chrome (`docs/manual-tests.md`). **Not run:** headed Chrome on a Mac (where the editing commands matter), Windows, Linux, non-US layouts. With the switch off a quiet mask still looks filled. The focus race that remains is written up in `docs/manual-tests.md`.
  - **Browser security audit (#125).** `docs/audit-2026-12-browser.md`: 0 critical, 3 high, 6 medium, 9 low, plus a list of what was verified safe. A document; it changes no code.
- **In progress, not merged (22 Dec 2026), counted as nothing anywhere in this plan.** Other workers are opening pull requests for: extension store readiness follow-ups (the findings #117 left open), R6.10 stable element ids, `wait_for_selector` and shadow DOM (the open parts of R6.2 and R6.3), the R5.5 hub lock split, B8 IPv6 canonicalization of the site policy, and unsigned Linux and Windows release artifacts (part of R8.1). None was on `main` when this was written; each counts when it merges and not before.
- **Re-scored, 22 Dec 2026 (section 12): 56.5% of the whole plan by effort (81.4 of 144 days) and 65.6% of the P0 rows (20 of 30.5 days).** An estimate, not a measurement: weights S 0.5, M 1.5, L 4, XL 8 days, credit in quarter steps of a row, taken off for what was only run in tests. By package: R0 84%, R1 62%, R2 67%, R3 72%, R4 67%, R5 39%, R6 71%, R7 31%, R8 34%. The last published figure was 47% (18 Dec).
- **Open work, in the order I would take it** (checked against `main` on 22 Dec 2026; each item below still holds, and two were added): the live checks nobody has run: `--foreground allow` and `ask` and the pointer overlay (#128), replay against a real app, `--approver auth` with a cancel and a wrong finger, `type_secret`, the risky gate against a real Send button, headed Chrome on a Mac for R6.8; Firefox itself (rest of R6.5; Zen is verified and the eval-suite browser tasks are merged); Windows and Linux: the focus watcher (R5.2, nothing built), the hub lock and window-enumeration cache (R5.5, a PR is in progress), and a timing of the cached reads R5.3 merged without one; the open browser work (R6.10 stable ids, shadow DOM and `wait_for_selector`, all in progress, and the audit findings B1, B3 and B8: section R4); display capture (needs its own policy answer); and a signed release (R8.1, waiting for a Developer ID certificate; the unsigned Linux and Windows artifacts are in progress).

Effort legend (estimates by one engineer working with this codebase, not promises): **S** under a day, **M** one to two days, **L** three to five days, **XL** more than a week or needs outside input.

---

## 1. The thesis

Munim is ahead on **surface**: 42 tools (21 of them for the browser) with identical schemas on three platforms, keyboard, mouse, scroll, screenshots, OCR, app launch, batching, signed binaries, an npm launcher, a release every two or three days.

deskhand is ahead on **kernel**: typed results, a daemon with sessions, per-app leases and a gap-checked audit log, an event stream, self-heal, focus protection, trace and replay, plugins, a fail-closed site policy, and about three hundred tests. Munim has none of the first six (per the analysis).

The plan is to **close the surface gap fast, using the kernel as the reason our version is more reliable, safer and cheaper per task**, then build things a text-in text-out server cannot: deterministic replay, verified actions with postconditions, undo, a sandboxed "computer in a box", SDKs, and a published benchmark anyone can rerun.

We do not win by having more tools. We win when, on the same task, our agent **finishes more often, spends fewer tokens, never disturbs the person using the machine, and can prove what it did**.

## 2. Where we stand (honest scorecard)

*This table is the 17 Dec 2026 baseline and has not been rewritten: its "deskhand today" column (8 native tools, no input, no screenshots) is out of date. The current state is in the Progress list at the top and in section 12.*

| Axis | Munim (per analysis) | deskhand today | Gap |
|---|---|---|---|
| Agent tools | 42, of which 21 browser | 8 native, 4 in compatibility mode (`--legacy-names`; removed in the one-list change, now 60 tools in one list) | **large** |
| Input (keys, scroll, pointer, drag) | yes | none | **large** |
| Screenshot, zoom, OCR | yes | none (OCR hook only) | **large** |
| Launch / activate / windows / clipboard | yes | none | **large** |
| Batching (`run_steps`) | yes | none | medium |
| Browser | 21 tools, Chrome/Firefox/Zen | read, press, append on Chrome; Firefox unverified | **large** (deskhand-mcp stays the browser path) |
| Read size and speed | published in his README (not reproducible: his scripts are not in the repo); **we have not measured Munim** | Finder one window: 15 ms, 3.0 to 3.7 KB, against `deskhand-mcp`'s 20 ms, 3.2 KB (`docs/benchmark.md`) | **unknown against Munim** until R0.4; parity with deskhand-mcp on one app |
| Write speed | keystrokes + read-back | verified set at ~50 ms vs ~310 ms | **ahead** |
| Stale ids | fingerprint, fails | self-heal with ancestors, per-session, refuses when unsure | **ahead** |
| Focus | restore in specific paths | watch every action, user-idle guard, target-only restore, metrics, notes (PR #17) | **ahead** (macOS only) |
| Multi-agent | broker | daemon, leases, audit, policy per session | **ahead** |
| Replay / eval | none | trace, replay, eval harness, workflows | **ahead** |
| Plugins / SDK | none | plugin API + Rust SDK; Python and TS SDKs not built | **ahead**, unfinished |
| Settle after action | event-count, ignores background sources | immediate re-read | medium |
| Policy | allow/ask/block, foreground rule | allow/deny, fails closed | medium |
| Distribution | signed binaries, npm, registry | `cargo build` | **large** |
| Published benchmark vs others | yes (his own rows) | vs deskhand-mcp only, none vs Munim | **large** (credibility) |

## 3. Principles (the rules that keep us ahead)

1. **Typed core, text at the edge.** Backends return `Node` and `Outcome`, never finished prose. This is what makes SDKs, replay and plugins possible. (He chose text; we do not follow.)
2. **Every action says how it was delivered and whether it worked.** `delivery` (ax, background event, foreground, real pointer) and a read-back verdict on every result. A foreground-needing step fails before it moves anything unless policy allows it.
3. **Accessibility first, events second, foreground last, private APIs never by default.**
4. **Fail closed.** Unknown, unreadable or unverifiable means refuse and say why.
5. **Measured, not asserted.** No comparative claim without a command anyone can run. Every performance or size fix lands with a guard (call counters, golden sizes) so it cannot regress silently.
6. **CI is the judge for platforms we cannot run here.** A Linux or Windows feature is not "done" until the real `linux-atspi` / `windows-uia` jobs exercise it.
7. **Mutation-check the safety rules.** A rule that cannot fail a test is not a rule.
8. **License gate.** Ideas and techniques only from Munim and from `arc-cua` (MIT, credited in Munim's README); `NOTICE` and credits first (R0.2).
9. **The human comes first.** Never take the keyboard, mouse or front app from a person who is using the machine.

## 4. The scoreboard (how we know we won)

Each row has a command, a method and a target. We publish all of it, including rows we lose.

| # | Metric | Method | Target |
|---|---|---|---|
| S1 | **Parity** | `docs/parity.md` generated from Munim's `tools/list` vs ours; every tool has an equivalent or a written reason | 100% mapped; ≥ 90% implemented by R5 |
| S2 | **Read cost** | his method: folder of 100 / 1,000 / 5,000 / 20,000 files, servers warm, shuffled order per pass, median of 12, CPU logged; plus TextEdit, a dialog, an Electron app | ≤ his bytes and ≤ his median ms at every size |
| S3 | **Action latency** | same harness: press, set value, key press, scroll | ≤ his median; p95 published |
| S4 | **Task success** | real-app trace suite (TextEdit, Finder, Calculator, System Settings; browser later), 20 runs per task | ≥ 95% pass; recovery under UI shifts ≥ 90% |
| S5 | **Tokens per task** | tokenizer count of everything the model reads, per task | ≤ his; report with and without tree deltas |
| S6 | **Foreground harm** | focus steals not reported, restores that fought the user, keys injected while the user typed | 0 over the whole suite |
| S7 | **Safety** | red-team suite: injected instructions in titles, hidden fields, password fields, policy bypass attempts, malformed RPC | 0 bypasses; fuzzers run in CI |
| S8 | **Platform parity** | conformance suite runs the same scenarios on macOS, Linux (CI), Windows (CI) | all core scenarios green on all three |
| S9 | **Time to first action** | clean machine: install to first verified action | ≤ 3 minutes, `doctor` explains every missing permission |
| S10 | **Time to add a capability** | write a plugin from the docs | ≤ 2 hours, zero kernel edits |

## 5. Work packages

Priorities: **P0** blocks the claim that we compete at all; **P1** closes a real gap; **P2** extends our lead; **P3** later.

### R0: Foundations (do first; mostly small)
| ID | Item | Why | Done when | Eff | Pri |
|---|---|---|---|---|---|
| R0.1 | Merge focus protection (PR #17) | it is built, tested and CI-green | merged | S | P0 |
| R0.2 | `NOTICE`, credits for Munim and arc-cua, file-header convention, repo description reworded | the license gate in `PLAN.md`; nothing may be borrowed before it | files exist; README credits both | S | P0 |
| R0.3 | **Parity matrix** `docs/parity.md` + a snapshot test of our `tools/list` | the backlog becomes a table; descriptions cannot drift silently | CI fails if tool text changes without updating the snapshot | S | P0 |
| R0.4 | **Benchmark v2 against Munim 0.18.0** (his method) and deskhand-mcp | the credibility gap: no comparison against the competitor exists | `docs/benchmark.md` has a Munim column, commands to reproduce; needs an isolated install of his package (decision D4) | M | P0 |
| R0.5 | Regression guards: AX/D-Bus/UIA **call counters** in `metrics`, golden-size tests on fake trees | performance wins stay won, deterministically | a test fails if a read makes more calls or prints more lines than the golden | S | P1 |
| R0.6 | Release hygiene: semantic versions, changelog, release automation | prerequisite for distribution | tagged release builds artifacts | S | P1 |

### R1: Input and actions (the biggest gap)
Design: extend `Action` (additive RPC bump) with `Key`, `TypeText` (at the caret), `Scroll`, `ScrollTo(id)`, `Focus(id)`, `SelectText(id, range)`, `ShowMenu(id)`, `Increment/Decrement(id)`, `Hover`, `ClickAt`, `Drag`, `DoubleClick`. `Outcome` gains `delivery`. Policy gains `foreground: allow | ask | block`.

Delivery tiers, in order, each result saying which was used:
1. **Accessibility** (no pointer, no focus change): `AXScrollToVisible`, `AXFocused`, `AXSelectedTextRange`, `AXShowMenu`, `AXIncrement`, AX insert at caret with read-back.
2. **Background event** to the process: public `CGEventPostToPid` on macOS; UIA patterns on Windows; AT-SPI actions on Linux.
3. **Foreground** (moves the pointer or takes the front): only if policy says so, otherwise `foreground_required` before anything moves.
4. Private APIs (SkyLight, virtual displays): **not in the default build**; a feature flag only after a decision (D1).

| ID | Item | Eff | Pri | Beats Munim by |
|---|---|---|---|---|
| R1.1 | AX-only actions: scroll-to-visible, focus, select text, show menu, increment/decrement; `delivery` on every outcome | M | P0 | no pointer or focus impact at all |
| R1.2 | `press_key` / `type_text` at the caret via AX insert with read-back, key events as fallback; **yield to the human**: hold input while the user is typing (we already read the idle timer) | L | P0 | never interleaves with your keystrokes; he replays held keys afterwards |
| R1.3 | Scroll by amount, hover, right-click, double-click, coordinate click, drag (event tier) with verification where a read-back exists | L | P1 | delivery stated; foreground rule enforced |
| R1.4 | Foreground rule in policy + engine (`foreground_required`) | S | P1 | prevention, not repair |
| R1.5 | Windows input (UIA patterns, `SendInput` only under the foreground rule) and Linux (AT-SPI actions, XTest on X11; Wayland input explicitly unsupported) | L | P1 | platform parity (S8) |
| R1.6 | Menu tools: list a menu lazily, choose by path through AX press without opening it, shortcut hints, enabled state | M | P1 | menus cost nothing until asked for (today's tree already skips them) |

### R2: Perception (see the app cheaply and completely)
| ID | Item | Eff | Pri | Notes |
|---|---|---|---|---|
| R2.1 | **Electron / Chromium opt-in** (`AXManualAccessibility`) | S | P0 | Slack, VS Code, T3 Code read as empty or partial today; cheap and high value |
| R2.2 | **Dialog-first scoping**: while a sheet, dialog or popover is open, list only its controls (and say so) | S | P0 | admitted gap in `docs/benchmark.md` |
| R2.3 | **Geometry on `Node`** (`bounds`, additive): enables off-screen pruning on every platform, spatial queries, click by bounds | M | P0 | unlocks R2.4, R2.6, R1.3 |
| R2.4 | Off-screen pruning on Linux and Windows | S | P1 | macOS already done |
| R2.5 | **Screenshot and zoom** with origin and pixels-per-point in every result; window or display; permission explained by `doctor` | M | P0 | **masks password fields in the image** (we have not checked whether he does) |
| R2.6 | **OCR provider** (Vision on macOS, Windows.Media.Ocr, optional tesseract) whose nodes are *actionable by bounds*, de-duplicated against tree text | M | P1 | rescues apps with an empty tree; today provided nodes are read-only |
| R2.7 | **Tree deltas**: every read carries a version; `read_tree since=N` returns only what changed | M | P1 | our differentiator: large token savings in act/read loops; his reads are always full |
| R2.8 | `find` (role, title, text, fuzzy → ids with a line of context) and `read_text(id)` (full text of an element, paged) | M | P1 | cheaper than a full read; fixes the 80-character value cap |
| R2.9 | Short `eN` refs in native tools (session ref map; path ids still resolve) and drop the `AX` prefix | S | P1 | token parity (F8) |
| R2.11 | **Read only the visible rows of long lists** (`AXVisibleRows` and the header), so read time stays flat as a folder grows. **Done** (macOS); still to do: a call-count guard (R0.5) and the same on Linux and Windows | S-M | **P0** | found by R0.4: 326 ms at 5,000 files before, 37 ms after, against his 46 |
| R2.10 | Windows and Linux row folding and visible-area clipping verified on real toolkits (GTK3 done; Qt, GTK4, WPF, WinUI, Electron tracked in the matrix) | L | P2 | |

### R3: Reliability and flow
| ID | Item | Eff | Pri | Beats Munim by |
|---|---|---|---|---|
| R3.1 | **Settle**: wait for the app to go quiet after an action, counting accessibility events and ignoring sources that were already firing (clocks, spinners); `return_state` uses it | M | P0 | built on our event stream; works on all backends that subscribe |
| R3.2 | **`wait_for`**: condition-based waits (element appears, value matches, window count, idle) with a timeout, event-driven | M | P1 | replaces polling loops |
| R3.3 | **`expect` postconditions** on any action (`value_contains`, `element_exists`, `window_title`): the engine verifies and returns a structured diff, so the model does not spend a turn re-reading | M | P1 | unique |
| R3.4 | **`run_steps`**: whole list validated before anything runs, at most 20 steps, stops at the first failure, recorded as **one trace segment**; optional **rollback** of value edits on failure | M | P0 | replayable and transactional |
| R3.5 | **Launch, activate, quit app**; `list_apps` with bundle id, pid, window count, frontmost, instances; launch without taking the front | M | P0 | |
| R3.6 | Windows and displays: list, raise, move, resize, minimize, close, full screen; Spaces and displays aware; window-level leases | L | P1 | multi-agent safe |
| R3.7 | Clipboard (text; policy-gated; redaction rules) and open-file / open-URL (policy-gated) | S | P1 | |
| R3.8 | **Undo**: before-values are already recorded; `undo` restores the last value change of an element in a session | S | P2 | unique |
| R3.9 | **Dry run**: resolve every target and report what would happen, change nothing | S | P2 | unique; safe planning |
| R3.10 | File-picker flows (set path, confirm) as a recipe over the dialog scoping | M | P2 | |

### R4: Trust and control (this is where "better" is easiest to prove)
| ID | Item | Eff | Pri | Notes |
|---|---|---|---|---|
| R4.1 | **Policy v2**: allow / ask / deny per app and per capability (read, act, input, foreground, screenshot, clipboard, files); hot reload; invalid policy blocks everything | M | P1 | he has allow/ask/block; ours adds per-capability |
| R4.2 | **Approvals** for `ask`: CLI prompt, OS notification, MCP elicitation where the client supports it; every decision audited | M | P1 | |
| R4.3 | **User stop**: Escape pressed twice (hardware key state, no event tap) halts the session; `deskhand stop`; refuses acting tools and allows reads (driven by tool annotations); the client is told | S | P1 | |
| R4.4 | **Risky-action gate**: buttons and menu items whose titles mean Send, Delete, Purchase, Submit, Post, Erase… require approval in `ask` mode (configurable list) | S | P1 | unique |
| R4.5 | **Secrets**: `type_text {secret: "name"}` from Keychain or a vault file; the model never sees the value; never logged; zeroized | M | P1 | he has file-based values; this is typed and audited |
| R4.6 | Audit log: rotation, hash chain (tamper-evident), `deskhand audit --follow`, export | M | P2 | closes F39 |
| R4.7 | **Red-team suite** (injected instructions in labels, hidden text, homoglyphs, bidi; password fields; policy bypass; malformed RPC) plus fuzzers for the RPC and MCP parsers in CI | M | P1 | S7 |
| R4.8 | Budgets and rate limits per session (actions per minute, steals, bytes read) with clear errors | S | P2 | |
| R4.9 | Diagnostics that name the cause (low integrity, other account, missing permission, empty tree reasons) attached to suspicious results, not only to `doctor` | S | P2 | |

**Security, browser stack (22 Dec 2026):** the December browser audit is [docs/audit-2026-12-browser.md](audit-2026-12-browser.md), merged to `main` in #125 (0 critical, 3 high, 6 medium, 9 low). Fixed on `main` since: B2 and the path part of B1 (#126, private-from-birth sockets), and trace redaction of dialog messages and upload summaries (#124). **Open owner decisions:** B1 peer authentication of the bridge socket (the main part), B3 (a mutating action on the active tab that this session has not adopted bypasses `--ask-actions browser_select_tab`; the one-tool-list change (#128) made this wider on purpose: native browser tools now reach the person's active tab, see the changelog) and B8 (IPv6 `SitePolicy` canonicalization and the redirect window; a PR is in progress). The other findings are listed in the audit.

### R5: Platform parity and speed
| ID | Item | Eff | Pri |
|---|---|---|---|
| R5.1 | **Conformance suite**: the same scenarios run against any backend with a fixture app per OS; one results table in CI | L | P0 for the claim "cross-platform" |
| R5.2 | Focus watcher and hand-back on Windows and Linux (cheap front reads first; measure) | L | P1 |
| R5.3 | Linux `Cache.GetItems` and Windows `CacheRequest` (one call per app instead of per node), judged by the call counters from R0.5 | L | P1 |
| R5.4 | Linux Wayland: reads via AT-SPI, input explicitly unsupported with a clear error; document | S | P2 |
| R5.5 | Per-event window enumeration cache (F24), hub lock split so one hung app cannot block others (F5) | M | P1 |

### R6: Browser
Until parity, deskhand-mcp stays the browser path (said plainly in every doc).
| ID | Item | Eff | Pri |
|---|---|---|---|
| R6.0 | **Decision D2**: extension-only (no `debugger` permission, fewer bot-detection problems) versus optional CDP for the few tools that need it | S | P0 |
| R6.1 | Tabs: list, open, select, close, navigate, adopt and release; agent-created tabs close on disconnect | L | P1 |
| R6.2 | Snapshot / read / form snapshot, with dialog scoping inside pages and frames | L | P1 |
| R6.3 | Fill with verification, select, hover, press key, type, upload, JS dialogs, page errors, wait-for-selector readiness | L | P1 |
| R6.4 | Credentials handoff to the human, never typed by the model | M | P1 |
| R6.5 | Firefox and Zen verified in real browsers; browser tasks added to the eval suite | L | P1 |
| R6.6 | **Extension health check and auto-reconnect.** Today the extension reconnects only when the native port reports a disconnect (`extension/background.js`), and nothing probes a service worker that hangs with the port still open: calls wait out the 10 s timeout and answer `unavailable`. Add an alarm-driven ping from the extension and a daemon-side liveness probe; on a missed answer, reconnect and say so (`doctor`, the `unavailable` hint). Found in a real job-application run, where the extension went silent and only a manual fix worked **Status 22 Dec 2026: merged (#121).** Ping, watchdog, `alarms` keepalive, `unavailable` reason and `doctor` ageing; 4 of 4 live in headless Chrome for Testing. Not tried: Firefox, a worker stopped by the browser's own idle timer. | M | P1 |
| R6.7 | **Select by label for custom dropdowns** (react-select, `role=combobox` / `listbox`, `ul/li` lists). `browser_select_option` handles a native `<select>` only; anything else is `unsupported` ("custom widget: use browser_click") and took 3 to 4 clicks plus a snapshot per field (Greenhouse, BambooHR State, Paylocity). One call: open the control, find the option by its visible label, choose it, read the value back; refuse a missing or ambiguous label and list the labels it saw. Same risky-label and approval gates as a click **Status 22 Dec 2026: merged (#122), checked on fixtures only.** `browser_select_option` handles react-select-style comboboxes, `ul`/`li` lists and typeaheads; 12 of 12 live in headless Chrome. Not run: a real Greenhouse, BambooHR or Paylocity page, the debugger's real-click path, Firefox. Chip-style multi-selects are refused. | L | P1 |
| R6.8 | **Real keystrokes and typing.** Arrow keys, Delete, Home and End are sent as synthetic events (`isTrusted` false) and do nothing in a native field; only Enter, Tab, Escape and Backspace become real keys, and only with the debugger switch on. `type_text` inserts text with `beforeinput` and `input` and no key events, so masked inputs (Paylocity dates) ignore it, and `date` inputs are not written at all. Extend the debugger path (`Input.dispatchKeyEvent`, per-character typing) to arrows, Delete and typed text, behind the same switch, with the secret guard unchanged; add a way to set a `date` input **Status 22 Dec 2026: merged (#123).** Real caret keys, real typing with read-back and ISO date fill, live in headless Chrome with the switch on. Not run: headed Mac Chrome, Windows, Linux, non-US layouts. With the switch off a quiet mask still looks filled. | L | P1 |
| R6.9 | **Fill a whole form and return only the failures.** The engine's `browser_fill` takes one field and `run_steps` stops at the first failure. Add a batch fill (1 to 40 entries, checked against a fresh read first) that continues past a field that does not commit and answers with a short list of the fields that did not (id, label, wanted, found, why). Keeps the per-field approvals, secret guard, budgets and audit. Also bring `docs/migrating-from-deskhand-mcp.md` in line, which still describes a `snapshot_id` and `entries` fill the native tool does not have **Status 22 Dec 2026: merged (#119).** `browser_fill` with `entries`; live on a 16-field fixture. Fake-backend only: a page that navigates or opens a dialog mid-batch; no Firefox. The migration-doc item was left undone by the PR and is corrected with this roadmap update. | M | P1 |
| R6.10 | **Element ids that survive page changes.** Ids are positions in one read; after an upload or a step change they go stale and the agent re-reads constantly. Re-find by role, label and ancestors across such changes (self-heal already does this for desktop apps), or refuse with the reason; keep a page-change counter so a stale id is named as stale. Measure on a multi-step application form **Status 22 Dec 2026: not on `main`; a PR is in progress.** Counts nothing. | L | P2 |
| R6.11 | **CAPTCHA and bot-wall detector** in `browser_form_snapshot` / `browser_read`: flag reCAPTCHA, hCaptcha and Turnstile frames and widgets (and the sites known to raise one only at submit, such as BambooHR) before anything is filled, so the agent can hold the form and ask the person. Detects and reports only; it never solves or bypasses one **Status 22 Dec 2026: merged (#118), fixtures only.** Detects and reports; no real third-party widget or site tried; the run is not in `docs/manual-tests.md`. | S | P2 |
| R6.12 | **Verify text search on browser tabs** (`find` and `read_tree` with `query` should already reach a page's nodes, not yet checked live) and add the page-level case if they do not: find "Next Step" and return its id without reading a 150-line snapshot. Add a conformance scenario **Status 22 Dec 2026: merged (#116).** `find` and `read_tree query` reach page nodes; exact-first ranking, `did you mean` hints, parents kept, hidden child text no longer leaks into names; checked live in headless Chrome on a fixture and in the conformance suite. Shadow DOM is not entered (in progress). | S | P2 |

### R7: What only we can offer (platform and developer experience)
| ID | Item | Why it is useful | Eff | Pri |
|---|---|---|---|---|
| R7.1 | **Python and TypeScript SDKs** over the daemon, typed results | build agents and tests in the language people use | M | P1 |
| R7.2 | **Deterministic replay as a product**: record a live session, replay it, turn it into a workflow, run workflows on a schedule or on events (watchers); failure policies | automation that does not need a model every time | L | P1 |
| R7.3 | **Trace viewer**: one HTML page (actions, tree diffs, focus events, screenshots) from a trace file; `deskhand replay --html` | debugging an agent run in minutes | M | P2 |
| R7.4 | **Eval harness v2**: real-app suite plus LLM agents through the API; results as a CI artifact; a public leaderboard of our own regressions | the way to improve success rate on purpose | L | P1 |
| R7.5 | **Computer in a box**: a container image with a virtual display, a window manager and the accessibility bus (we already build this in CI), so an agent works in a sandbox, not on your machine; Windows VM notes | the strongest safety story: nothing it does can touch your desktop | L | P2 |
| R7.6 | **Window-level leases and handoff**: two agents on different windows of one app; a human can take a window back | real multi-agent use | L | P2 |
| R7.7 | **Recipes**: per-app plugin packs (Finder, TextEdit, System Settings, Calendar, Mail drafts without sending) built on the plugin API | quick wins that show the platform | M | P2 |
| R7.8 | Observability: OpenTelemetry export, `deskhand top` live view | operations | M | P3 |
| R7.9 | Record-by-watching: turn what a person does (via the event stream) into a workflow draft | demonstrate, don't describe | L | P3 |

### R8: Distribution (adoption depends on it)
| ID | Item | Eff | Pri | Needs |
|---|---|---|---|---|
| R8.1 | Signed, notarized macOS universal binary; signed Windows exe; Linux tarball and `.deb` | XL | P0 for any "release" claim | Apple Developer ID and a Windows signing certificate (D3) |
| R8.2 | npm launcher (`npx deskhand mcp`), Homebrew tap, winget | M | P1 | R8.1 |
| R8.3 | MCP registry entry, Docker image for the headless desktop | S | P1 | R8.1 |
| R8.4 | `doctor --fix` walks through every missing permission with the exact settings path | S | P1 | |
| R8.5 | Docs site: quick start, tool reference generated from `tools/list`, recipes, benchmark page | M | P1 | |

## 6. Sequence and critical path

```
R0 (foundations) ─┬─> R1.1 AX actions ──> R1.2 keys/type ──> R1.3 pointer ──> R1.5 Win/Linux input
                  ├─> R2.1/2.2 Electron+dialogs ─> R2.3 geometry ─> R2.5 screenshots ─> R2.6 OCR
                  ├─> R3.1 settle ──> R3.2 wait_for ──> R3.3 expect ──> R3.4 run_steps
                  ├─> R4.1 policy v2 ──> R4.2 approvals ──> R4.4 risky gate      (needs R1.4)
                  └─> R8.1 signing (long lead: start the paperwork early)
R5.1 conformance suite starts as soon as R1.1 lands and grows with every feature.
R6 starts after the browser decision; R7 interleaves, SDKs early.
```

Waves, each ending with a published scoreboard (section 4):

| Wave | Contents | Exit |
|---|---|---|
| **W0** | R0.* , R2.1, R2.2 | Munim column in `docs/benchmark.md`; parity matrix and snapshot in CI; NOTICE in place |
| **W1: "an agent can work"** | R1.1, R1.2, R1.4, R2.3, R2.5, R3.4, R3.5, R3.1 | the real-app suite runs end to end on macOS with keys, scroll, screenshots, launch and batching; S2 to S6 measured |
| **W2: "better, provably"** | R2.6 to R2.9, R3.2, R3.3, R3.7, R4.1 to R4.4, R4.7, R5.1 | scoreboard rows S1 to S8 published; red-team suite green |
| **W3: parity and reach** | R1.3, R1.5, R1.6, R5.2 to R5.5, R6.*, R7.1, R7.4, R8.* | Linux and Windows pass the conformance suite; browser parity; signed install in 3 minutes (S9) |
| **W4: our own** | R7.2, R7.3, R7.5, R7.6, R7.7, R3.8, R3.9, R4.5, R4.6 | replay-as-product and the sandboxed desktop are demonstrable |

## 7. How every feature ships (definition of done)
1. Design note in the PR: which delivery tier, what it can break, what it refuses.
2. Typed in the core (`Action`/`Outcome`), additive on the wire, with a protocol-version note.
3. Unit tests with fake time or `FakePlatform`; **a mutation check** for any safety rule.
4. A real check on a safe app (TextEdit, Finder, Calculator) recorded in `docs/manual-tests.md`; never a private app.
5. The Linux and Windows CI jobs exercise it, or the PR says exactly why not.
6. `clippy -D warnings` on three targets, and docs plus the audit/parity tables updated in the same PR.
7. A scoreboard entry if it changes a number.
8. A security review pass; findings fixed in the same PR.

## 8. Risks
| Risk | Mitigation |
|---|---|
| Event delivery without taking the front is partly **private-API territory** on macOS, and Apple can break it | tiers with accessibility first; private APIs behind an opt-in flag and a per-OS compatibility note (D1) |
| We cannot run Linux or Windows locally | CI jobs are the arbiter; conformance suite; keep platform logic behind traits with mock tests |
| Scope: this list is large | waves with exit checks; P0 first; the kernel stays small and everything else is a capability |
| He ships every few days | we compete on measured quality and the kernel, not on release count; automate our own releases (R0.6) |
| Benchmarks tempt us to pick rows | publish the harness, the order, the machine and our losses |
| Signing and notarization need paid accounts | start R8.1 paperwork in W0 |
| Safety features annoy users (approvals, risky gate) | `ask` is opt-in per capability; defaults documented; measure how often it fires in the eval suite |
| Prompt injection through app text | content is labelled as data, control and bidi characters escaped (done); red-team suite in CI (R4.7); risky-action gate |

## 9. Decisions needed from you
| # | Question | Default if you do not answer |
|---|---|---|
| D1 | May a **private macOS API** (SkyLight background events, virtual display for hidden windows) ever ship, as an opt-in flag? | No; public APIs only |
| D2 | Browser: extension-only, or extension plus optional CDP? | Extension-only first |
| D3 | Can you provide an **Apple Developer ID** and a **Windows code-signing certificate** (or tell me to skip signed releases)? | Unsigned builds only, clearly labelled |
| D4 | May I install Munim's package into an **isolated directory** to benchmark it? It is third-party code; it would only be launched for the benchmark. | Not until you say yes |
| D5 | Wayland input: explicit "unsupported" error, or invest in a portal-based path later? | Unsupported |
| D6 | Telemetry: none ever, or opt-in anonymous counters? | None |
| D7 | Risky-action gate on by default in `mcp` mode? | Off; documented, one flag |
| D8 | SDKs before input, or after? | After R1.2 so they have something to drive |
| D9 | Name and channels for distribution (npm scope, Homebrew tap, registry listing) | `deskhand` under your GitHub org |

## 10. Deliberately out of scope
- A remote-viewer product, a SYSTEM-level helper for lock screens or UAC (large privilege surface).
- "Speed modes" that trade away waiting for a visible pointer; task success matters more than a 9 ms click.
- Text-as-platform-contract (it blocks replay and SDKs).
- A peer-to-peer browser bridge with owner election (our daemon owns it).
- Default-allow policy.

## 11. Tracking
Every item above gets an id (`R1.2`), appears in `docs/parity.md` or the scoreboard when it changes a number, and is closed by a PR that cites it. Findings from the December 2026 audit that are still open (`docs/audit-2026-12.md`: hub lock split, Linux and Windows read speed, per-event window cache) are folded into R5.

## 12. Re-score of every work package (22 Dec 2026)

**This is an estimate by one reader of the code, not a measurement.** It was made on 22 Dec 2026 against `main` at `8b28823` (CI green on that commit), by reading each row's code, tests, pull request and `docs/manual-tests.md`. A different reader would put some rows a quarter-step higher or lower; the sensitivity below says how far that can move the totals.

### Method
- **Weights**, the roadmap's own: S 0.5, M 1.5, L 4, XL 8 days. R2.11 is listed as S-M and counts 1.0. The plan is 144 days in all (R0 4, R1 15.5, R2 14.5, R3 14.5, R4 9.5, R5 14, R6 34, R7 26, R8 12).
- **Only what is merged to `main` counts.** Anything in progress, in review or only on a branch counts 0, including the six pull requests other workers are opening now (see the Progress list). Documents that are not a roadmap row (store-readiness pages #117, the browser audit #125) earn nothing.
- **Credit is a share of the row, in quarter steps** (R6.3 is 7/8 and R6.9 is 5/6, carried over or reasoned from what is missing).
  - **100%**: merged, tested, and the row's main path has been seen working on its main platform (a live run on macOS, or a real `linux-atspi` or `windows-uia` job), or the row is engine logic over `Node` that no platform can change (deltas, `expect`, `run_steps` validation).
  - **75%**: the same, but a named part of the row is missing or was only run in tests.
  - **50%**: half the row's scope, or all of it but only against fakes or fixtures.
  - **25%**: scaffolding, or one platform's worth of a cross-platform row.
  - **0%**: nothing on `main`.
- **What was checked live is taken from the pull requests and `docs/manual-tests.md`, not re-run.** Nothing was run on a desktop for this re-score, and no code was changed.
- **P0** is every row marked P0 in the tables above (17 rows): R0.1 to R0.4, R1.1, R1.2, R2.1, R2.2, R2.3, R2.5, R2.11, R3.1, R3.4, R3.5, R5.1, R6.0 and R8.1.

### By package
| Package | Credit (days) | Share |
|---|---|---|
| R0 | 3.375 of 4 | 84% |
| R1 | 9.625 of 15.5 | 62% |
| R2 | 9.75 of 14.5 | 67% |
| R3 | 10.5 of 14.5 | 72% |
| R4 | 6.375 of 9.5 | 67% |
| R5 | 5.5 of 14 | 39% |
| R6 | 24 of 34 | 71% |
| R7 | 8.125 of 26 | 31% |
| R8 | 4.125 of 12 | 34% |
| whole plan | 81.375 of 144 | 56.5% |

### Whole plan and P0
- **Whole plan:** 3.375 + 9.625 + 9.75 + 10.5 + 6.375 + 5.5 + 24 + 8.125 + 4.125 = **81.375 of 144 days = 56.5%** (the last published figure was 47% on 18 Dec).
- **P0 rows only:** R0 2.875 of 3 (R0.1 to R0.4), R1 4.125 of 5.5, R2 4.125 of 5 (R2.1, R2.2, R2.3, R2.5, R2.11), R3 3.375 of 4.5 (R3.1, R3.4, R3.5), R5.1 3 of 4, R6.0 0.5 of 0.5, R8.1 2 of 8: 2.875 + 4.125 + 4.125 + 3.375 + 3 + 0.5 + 2 = **20 of 30.5 days = 65.6%** (18 Dec: "about 70%"). Without R8.1, which is blocked on certificates nobody here holds, it is 18 of 22.5 = 80.0%.
- **Why the totals moved.** Up: R6 (24 of 34 days now, +8 for R6.7, R6.8, R6.9, R6.11 and R6.12 merged), R7 (replay, recording, schedules, event triggers and recipes: 31% against 11%), R3 (window management, `quit_app`, `zoom`, the richer `list_apps`), R4 (approvals, the prompt and Touch ID approvers, the audit chain). Down against the 18 Dec figures: R0 (92% to 84%), R1 (73% to 62%) and R8 (36% to 34%). That is not a regression. This pass takes credit off for named parts nobody has checked: `arc-cua` missing from the credits (R0.2), no call counters (R0.5), the pointer tools and the yield rule never run live (R1.2, R1.3), and R8.1 having produced nothing signed. The 18 Dec scoring was looser about those.
- **R6 on its own:** 16 days at the start of the day (47%, merged work only) plus 3 (R6.7) + 3 (R6.8) + 1.25 (R6.9) + 0.25 (R6.11) + 0.5 (R6.12) = **24 of 34 = 70.6%**. At full credit for those five rows it would be 26.5 of 34 (77.9%). The 2.5 days taken off are: R6.7 and R6.8 one day each (fixtures only and a headless browser only: no real site, no headed Mac Chrome, Windows or Linux), R6.9 a quarter day (the migration guide it was asked to fix still said batch fill was gone; this change fixes it, and R6.9 is worth its full 1.5 once this merges) and R6.11 a quarter day (nothing real to detect it on).
- **Sensitivity.** Move every partial credit down one quarter-step (100% and 0% stay put) and the whole plan is 40.0%, P0 45.9%, R6 54.4%. Move every partial up one quarter-step and it is 72.6%, P0 85.2%, R6 84.9%. That is the outer bound of "everyone disagrees in the same direction"; a realistic disagreement is a few points.
- **Not counted at all, and why the numbers may look low:** the six in-progress pull requests; the launcher, signing and registry work that needs a certificate or an account (R8.1 to R8.3); live runs on a person's own signed-in browser, and live runs of the Windows and Linux input paths (`SendInput`, `xdotool`, AT-SPI actions): Windows has had one local read-and-append run (M8 in `docs/manual-tests.md`), Linux none outside CI.

### Each row
Credit is the share of the row; days are credit times the row's weight. Evidence is a file, a test, a pull request or a manual-test entry, and says what was not checked.

| Row | Size | Pri | Credit | Days | Evidence on `main` |
|---|---|---|---|---|---|
| R0.1 | S | P0 | 100% | 0.5 of 0.5 | `crates/core/src/focus.rs`, `docs/focus.md`, PR #17; the control run caught a late steal and handed the front back (`docs/audit-2026-12.md` F42). macOS only. |
| R0.2 | S | P0 | 75% | 0.375 of 0.5 | `NOTICE`, README Credits, `CONTRIBUTING.md`. They name Munim and `deskhand-mcp`. `arc-cua` appears only in this roadmap, so "README credits both" is not met (nothing is borrowed). |
| R0.3 | S | P0 | 100% | 0.5 of 0.5 | `docs/parity.md`, `crates/mcp/tests/parity.rs`, `tool_docs.rs`, snapshot `crates/mcp/tests/snapshots/tools.native.json`. |
| R0.4 | M | P0 | 100% | 1.5 of 1.5 | `docs/benchmark.md` (Munim 0.18.0 column, `bench/bench2.py`, `bench/results2.json`). Only start-up and tool-list size were re-measured against 0.20.1; the read and write rows are 0.18.0 history. |
| R0.5 | S | P1 | 50% | 0.25 of 0.5 | `crates/mcp/tests/size_guards.rs` (tool list and `read_tree` bytes) and mock call-count tests in the Linux and Windows crates (F19, F22). No AX, D-Bus or UIA call counters in `Metrics` (`crates/core/src/metrics.rs`), no call guard for macOS reads. |
| R0.6 | S | P1 | 50% | 0.25 of 0.5 | `CHANGELOG.md`, `docs/versioning.md`, `docs/releasing.md`, `.github/workflows/release.yml` (green unsigned dry run, #115). No tag exists (every crate is `0.0.1`); the tag path has never run. |
| R1.1 | M | P0 | 75% | 1.125 of 1.5 | `perform` (`docs/tools.md`), conformance capability `perform` on all four rigs. Live on TextEdit: select and focus verified, `show_menu` accepted but not read back, `scroll_to_visible` and `increment` seen only being refused by a text area. |
| R1.2 | L | P0 | 75% | 3 of 4 | `type_text`, `press_key` (`crates/core/src/keys.rs`, `input.rs`). Live on scratch TextEdit, front app unchanged. Not checked: the yield branch against a real typist, `cmd` chords on a front app, non-US layouts. |
| R1.3 | L | P1 | 50% | 2 of 4 | `click_at`, `hover`, `drag`, `scroll` (`crates/core/src/pointer.rs`, `crates/mcp/tests/pointer.rs`). Fake platform and wire tests; only `scroll` through the bars was run live. Clicks, drags, hover, point scroll, the `--foreground` hand-back and the overlay (#128) never run live. macOS only. |
| R1.4 | S | P1 | 75% | 0.375 of 0.5 | `ForegroundRule` in `crates/core/src/policy.rs`, `foreground_tests.rs`. `foreground_required` seen live on 18 Dec; `--foreground allow` and `ask` (#128) are fake-platform tests only. |
| R1.5 | L | P1 | 50% | 2 of 4 | `crates/platform-windows/src/input.rs`, `crates/platform-linux/src/input.rs`, capability table in `docs/conformance.md`. Mock-tested; the real `SendInput` and `xdotool` calls are "NOT verified outside CI" and CI does not drive them. Wayland input is unsupported by design. |
| R1.6 | M | P1 | 75% | 1.125 of 1.5 | `menu_list`, `menu_action` (`crates/core/src/menu.rs`). `File > New` chosen live in the background on TextEdit. macOS only: no menu scenario in the conformance suite. |
| R2.1 | S | P0 | 100% | 0.5 of 0.5 | `AXManualAccessibility` on first read of an Electron app. Live: VS Code read 28 lines before, 32 with the `AXWebArea` after. |
| R2.2 | S | P0 | 50% | 0.25 of 0.5 | `crates/core/src/views.rs`; conformance `dialog_scoping` (fake only, `unsupported` on Linux and Windows). Never exercised on a real sheet. |
| R2.3 | M | P0 | 100% | 1.5 of 1.5 | `Node.bounds` (protocol 0.12.0), `element_at`; conformance `bounds` is supported on all four rigs; `read_tree include_bounds` live on macOS. |
| R2.4 | S | P1 | 75% | 0.375 of 0.5 | Conformance `bounds_and_offscreen_pruning` on the Linux and Windows rigs (mock trees), clip code in `crates/platform-linux/src/model.rs`. Real toolkits: GTK3 in CI only. |
| R2.5 | M | P0 | 75% | 1.125 of 1.5 | `screenshot`, `zoom` (macOS, origin and pixels per point in every result), live window pictures. No display capture and no password masking (decided: none); `unsupported` on Linux and Windows. |
| R2.6 | M | P1 | 50% | 0.75 of 1.5 | `ocr` (Vision, `crates/platform-macos/src/ocr.rs`), results aimable by `click_at`. Live on a real window; the first Vision call took 26 s (now time-boxed). Windows.Media.Ocr and tesseract not built. |
| R2.7 | M | P1 | 100% | 1.5 of 1.5 | `crates/core/src/delta.rs`, `read_tree since`, `state_mode delta`; unit tests. Engine logic over `Node`, backend independent. |
| R2.8 | M | P1 | 100% | 1.5 of 1.5 | `find`, `read_text`. Live on TextEdit (a 233-character value in two pages). #116 added exact-first ranking and `did you mean` hints, checked in headless Chrome. |
| R2.9 | S | P1 | 100% | 0.5 of 0.5 | `crates/core/src/refs.rs`; 3,862 B against 5,253 B on the Finder-shaped fixture. The live Finder number is still to be measured. |
| R2.10 | L | P2 | 25% | 1 of 4 | GTK3 only (`ci/linux/fixture.py`, `linux-atspi` job). Qt, GTK4, WPF, WinUI and Electron are not verified. |
| R2.11 | S-M | P0 | 75% | 0.75 of 1 | macOS: 27, 29 and 37 ms at 100, 1,000 and 5,000 files (`docs/benchmark.md`). Still missing: a call-count guard and the same on Linux and Windows. |
| R3.1 | M | P0 | 100% | 1.5 of 1.5 | `crates/core/src/settle.rs`; `return_state` used in the live recipe runs. |
| R3.2 | M | P1 | 100% | 1.5 of 1.5 | `wait_for` (`crates/core/src/condition.rs`), event-driven where the backend reports events. |
| R3.3 | M | P1 | 100% | 1.5 of 1.5 | `expect` on actions (`condition.rs`, `plan.rs`). |
| R3.4 | M | P0 | 50% | 0.75 of 1.5 | `run_steps`: at most 20 steps, all validated first, stops at the first failure, live three-step run. Not done: rollback of value edits, one trace segment per batch. |
| R3.5 | M | P0 | 75% | 1.125 of 1.5 | `launch_app`, `activate_app`, `quit_app`, `list_apps` with bundle id, pid and window count; live on TextEdit and VS Code. Not done: frontmost flag, several instances of one app. |
| R3.6 | L | P1 | 50% | 2 of 4 | `list_windows`, `manage_window` (`crates/core/src/window.rs`, macOS); live move, resize, minimize, restore, raise. Never live: full screen, `close` with unsaved text. Linux and Windows `unsupported`; this Space only; no window-level leases. |
| R3.7 | S | P1 | 100% | 0.5 of 0.5 | `clipboard_read`, `clipboard_write` (round trip live, clipboard restored), `open_resource`; off unless `--clipboard`. |
| R3.8 | S | P2 | 75% | 0.375 of 0.5 | `undo` (`crates/core/src/undo.rs`), unit tests. Not run on a real app. |
| R3.9 | S | P2 | 100% | 0.5 of 0.5 | `dry_run`; a dry-run `close` seen live on 18 Dec. |
| R3.10 | M | P2 | 50% | 0.75 of 1.5 | `file_picker_state`, `file_picker_choose` (macOS, `crates/platform-macos/src/picker.rs`, `crates/mcp/tests/file_picker.rs`), native since #128. Built as tools, not as a recipe; no live check recorded in `docs/manual-tests.md`. |
| R4.1 | M | P1 | 75% | 1.125 of 1.5 | `crates/core/src/policy.rs`: allow, deny and `ask` per app, `ask` per action and site, `foreground`; a broken policy blocks everything. No hot reload, no per-capability matrix. |
| R4.2 | M | P1 | 75% | 1.125 of 1.5 | `deskhand approvals`, `--approver prompt` and `auth` (`crates/cli/src/approvals.rs`, `auth.rs`); live prompt and auth runs on 18 Dec. No notification, no MCP elicitation, not a boundary against a shell. |
| R4.3 | S | P1 | 75% | 0.375 of 0.5 | `crates/core/src/stop.rs`, tests with fake time. The key sampler was never verified on a real machine. |
| R4.4 | S | P1 | 75% | 0.375 of 0.5 | `crates/core/src/risky.rs`, mutation-checked. `--risky deny` against a real Send button not run live. |
| R4.5 | M | P1 | 50% | 0.75 of 1.5 | `type_secret` (`crates/core/src/secrets.rs`), tests. Not checked live. |
| R4.6 | M | P2 | 75% | 1.125 of 1.5 | `crates/core/src/audit.rs`: hash chain, rotation, `deskhand audit --follow` and `--verify`. No export command. |
| R4.7 | M | P1 | 50% | 0.75 of 1.5 | `crates/mcp/tests/redteam.rs` (25 tests). No fuzzers for the RPC or MCP parsers anywhere in the repo or in CI. |
| R4.8 | S | P2 | 100% | 0.5 of 0.5 | `crates/core/src/budget.rs`: `actions_per_minute`, `read_bytes_per_minute`, `max_focus_steals`; tests. |
| R4.9 | S | P2 | 50% | 0.25 of 0.5 | Cause notes on empty trees and on a refused picture (Screen Recording), `doctor` hints. Not attached to every suspicious result. |
| R5.1 | L | P0 | 75% | 3 of 4 | `crates/conformance`: 20 scenarios on four rigs (fake, Linux Wayland, Linux X11, Windows) in `cargo test`; real apps only through the `linux-atspi` and `windows-uia` jobs. No macOS rig (`docs/conformance.md`). |
| R5.2 | L | P1 | 0% | 0 of 4 | No focus watcher on Windows or Linux (`docs/audit-2026-12.md` F42, F20). |
| R5.3 | L | P1 | 50% | 2 of 4 | Linux `Cache.GetItems` (`platform-linux/src/bus.rs`), Windows `CacheRequest` (`platform-windows/src/bus.rs`), mock call counts (3 calls for 300 nodes on Linux, 2 on Windows). Real calls verified only in CI, no timing taken (F19, F22). |
| R5.4 | S | P2 | 100% | 0.5 of 0.5 | Wayland rig in the conformance suite: reads work, input `unsupported`, written up in `docs/conformance.md`. |
| R5.5 | M | P1 | 0% | 0 of 1.5 | F24 "not attempted"; F5 still open, the hub lock is held across platform calls (`docs/audit-2026-12.md`). A PR is in progress: nothing counted. |
| R6.0 | S | P0 | 100% | 0.5 of 0.5 | D2 decided: extension plus a debugger permission behind an off-by-default switch. |
| R6.1 | L | P1 | 100% | 4 of 4 | Tab tools, agent tabs close on disconnect; headless Chrome for Testing run (M5, `docs/manual-tests.md`). |
| R6.2 | L | P1 | 75% | 3 of 4 | Snapshot, read, form snapshot, dialog scoping in pages and frames (`extension/test/run.mjs`). No cross-origin frames, no shadow DOM (a PR is in progress: nothing counted). |
| R6.3 | L | P1 | 88% | 3.5 of 4 | Fill, select, hover, keys, type, upload, dialogs, page errors. `wait_for_selector` is not on `main` (a PR is in progress: nothing counted). |
| R6.4 | M | P1 | 100% | 1.5 of 1.5 | `browser_request_credentials`: the person types, the model never sees it; tests and eval task `credentials`. |
| R6.5 | L | P1 | 50% | 2 of 4 | Zen 1.27b verified (`node extension/test/firefox.mjs`, 12 of 12) and nine browser tasks in the eval suite (#120). Real Firefox never run. |
| R6.6 | M | P1 | 100% | 1.5 of 1.5 | #121: ping, watchdog, `alarms` keepalive, `doctor` ageing; 4 of 4 live in headless Chrome for Testing (`docs/manual-tests.md` M5b). Not tried: Firefox, an idle-timer stop. |
| R6.7 | L | P1 | 75% | 3 of 4 | #122: `crates/mcp/tests/custom_select.rs` (24 tests; the PR reports three mutation checks), `extension/test/dropdowns.mjs` (37 checks), live `dropdowns-live.mjs` 12 of 12 on fixtures (`docs/manual-tests.md`). No real Greenhouse, BambooHR or Paylocity page, the debugger's real-click path and Firefox untried, multi-select widgets refused. |
| R6.8 | L | P1 | 75% | 3 of 4 | #123: live in headless Chrome with the switch on (masks filled, caret keys, five date types; `docs/manual-tests.md`). Not run: headed Chrome on a Mac (where the editing commands matter), Windows, Linux, non-US layouts. Switch off, a quiet mask still looks filled. Residual focus race documented. |
| R6.9 | M | P1 | 83% | 1.25 of 1.5 | #119: `crates/mcp/tests/browser_fill_form.rs` (24 tests; the PR reports three mutation checks), live `batch-fill.mjs` three runs, 14 of 16 committed, the 2 resets reported. Fake-backend only: a page that navigates or opens a dialog mid-batch; no Firefox. The row also asked for `docs/migrating-from-deskhand-mcp.md` to be brought in line; it still said batch fill was dropped (corrected in this change). |
| R6.10 | L | P2 | 0% | 0 of 4 | Not on `main`. A PR is in progress: nothing counted. |
| R6.11 | S | P2 | 50% | 0.25 of 0.5 | #118: `extension/test/captcha.mjs` on static fixtures in headless Chromium and a live run per the PR. Not in `docs/manual-tests.md`; no real third-party widget or site (BambooHR-style at-submit case untested outside a fixture). |
| R6.12 | S | P2 | 100% | 0.5 of 0.5 | #116: `find` and `read_tree query` reach page nodes; live before and after table in headless Chrome; conformance `find_works_over_the_tree` on four rigs. Not in `docs/manual-tests.md`; shadow DOM not entered, placeholder or title found only when no `aria-label` wins. |
| R7.1 | M | P1 | 100% | 1.5 of 1.5 | `sdk/python`, `sdk/typescript`; CI jobs `sdk-python` and `sdk-typescript`. |
| R7.2 | L | P1 | 75% | 3 of 4 | `deskhand replay`, `daemon --record` (`docs/replay.md`), `scheduler`, `schedule`, `trigger` (`crates/cli/src/schedulecmd.rs`, `triggercmd.rs`). Live: one run and one scheduled and one event run on TextEdit. Not run: replay against a real app, a failing or retried live run, reload without restart. |
| R7.3 | M | P2 | 100% | 1.5 of 1.5 | `crates/trace/src/view.rs`, `extension/test/viewer.mjs`, `replay --html`, `docs/trace-viewer.md`. |
| R7.4 | L | P1 | 25% | 1 of 4 | `crates/eval`: 22 tasks and 9 browser tasks over in-memory fakes with three scripted agents, goldens in `crates/eval/tests/golden`. No real-app suite in the repo, no LLM agents, no CI artifact, no leaderboard. |
| R7.5 | L | P2 | 0% | 0 of 4 | No container image or Dockerfile in the repo. |
| R7.6 | L | P2 | 0% | 0 of 4 | Leases are per app (`crates/core/src/hub.rs`); none per window. |
| R7.7 | M | P2 | 75% | 1.125 of 1.5 | `recipes/*.toml` (5 built-ins), `crates/recipes`; the three TextEdit ones ran live. No Finder or Calculator live record, no System Settings, Calendar or Mail recipe. |
| R7.8 | M | P3 | 0% | 0 of 1.5 | No OpenTelemetry export, no `deskhand top`. |
| R7.9 | L | P3 | 0% | 0 of 4 | Nothing built. |
| R8.1 | XL | P0 | 25% | 2 of 8 | `scripts/release-macos.sh`, `.github/workflows/release.yml`, `docs/releasing.md`; verified only with an Apple Development certificate and an unsigned dry run. No Developer ID, no notarization, no signed Windows exe, no `.deb`. Blocked on certificates. |
| R8.2 | M | P1 | 25% | 0.375 of 1.5 | `npm/` launcher with tests (Node 18 and 22 in CI). Nothing published, no Homebrew tap or winget, needs R8.1 assets. |
| R8.3 | S | P1 | 25% | 0.125 of 0.5 | `npm/server.json` with a test. No registry submission, no Docker image. |
| R8.4 | S | P1 | 100% | 0.5 of 0.5 | `doctor --fix` (`crates/cli/src/fix.rs`). |
| R8.5 | M | P1 | 75% | 1.125 of 1.5 | `docs/quickstart.md`, `docs/tools.md` (generated, test-guarded), `docs/recipes.md`, `docs/benchmark.md`. Markdown in the repo, no hosted site. |
