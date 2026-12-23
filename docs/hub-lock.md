# The hub lock, and what a hung app can hold up (R5.5, audit F5)

The daemon has one `Hub` (sessions, leases, the engine with its policy, budgets, taint, approvals and audit log) shared by every connection thread behind one mutex. Until R5.5 a request held that mutex for its whole life, **including every call into the operating system**. An app that stops answering (a beach ball) makes each accessibility call wait the backend's timeout (macOS: 2 s per call; a tree walk makes hundreds), so one hung app froze every session, every other app, and the check for the person's Escape-twice stop.

## What changed

Two things, both inside the daemon's request loop (`handle_line_shared` in `crates/rpc/src/protocol.rs`). Every check, count, audit line and answer is still the engine's own; only **where the thread waits** moved.

1. **A `tree` read waits for the platform without the hub lock.** The read is cut in two at the platform call: `Hub::read_start` (session, policy and budget checks, the audit line for a refusal; nothing asked of the platform) and `Hub::read_finish` (the answer becomes the engine's: counters, dialog scoping, the taint guard, the version and delta, the audit line, the recording). Between them the connection thread calls the backend through a `LiveSource` with no lock held. Other calls run in the gap, so `read_finish` sets again whatever a read leaves behind belongs to (who is calling, which session the backend scopes to) and refuses if the session closed meanwhile. A backend that gives no `LiveSource` (`Platform::live_source` returns `None`, the default) is read the old way, under the lock, through the same two functions.
2. **An element action on an app that does not answer is refused before the lock is taken.** For `click`, `append_text`, `set_value`, `perform`, `menu` and `undo` (the actions that need the app's own accessibility elements), by a session that may use the app and holds its lease, the daemon first asks the app one cheap question through `LiveSource::probe`, still without the lock. If that call times out (`unavailable`), the action is refused `unavailable` with "nothing was sent", one `act` line in the audit log (no `act.request`: it never started) and `hung_app_refusals` is counted. Any other answer, including other errors, lets the action go on to the engine, which judges it as always. A key, typed text, a pointer action, a launch, a window operation and the rest are not probed: they can work on an app that answers no accessibility call at all.

Who gets a `LiveSource`: **macOS** (`MacLive`: the same `tree_view`, and a probe that is one `AXRole` read of the application element where only `kAXErrorCannotComplete` counts as hung). `Composite` (the browser bridge) forwards the desktop backend's handle for every app the extension does not serve, and declines (`serves`) for a browser it is attached to, which keeps going through the bridge under the lock. **Windows and Linux return none** until concurrent UI Automation and AT-SPI use has been checked on a real machine; the seam is the same one-line `Platform::live_source`.

## F5, second half: an action's platform call is made without the lock too

An action (`act`: every `click`, `append_text`, `set_value`, `perform`, `menu`, `press`, `type_text`, `undo`, key, pointer and window tool goes through it) is now three steps, like a read, and the daemon takes the hub lock for the first and the last only. The cut is made at the one place an action calls the platform:

1. **Decide** (`Hub::act_start`, under the lock). Everything that was ever checked before the call, in its old order: the session, the session's policy, the lease, the intent line (`act.request`, written before anything is done), the stop flag, the daemon's policy, the taint guard, secrets, the budget, self-heal and the reads it makes, the risky gate, approvals, the foreground rule, the shadow rules, and the start of the focus watch. A refusal ends here, audited as before. What the later steps need goes into one value (`ActJob`/`HubActJob`): the action as the engine resolved it (an undo is a write, a healed id is the new one), who is acting and with which policy, what the last refusal said so far.
2. **Do** (`HubActJob::fetch`, **no hub lock**). One call to `Platform::act` through the backend's `LiveSource::act`. This is where a hung app waits, and it includes the platform's own read-back of the write and its own checks (the yield-to-human wait, the foreground and window-over-the-point gates), because those are inside the platform's call.
3. **Record** (`Hub::act_finish`, under the lock again). Counters, the focus verdict (before and after), the undo stack, the taint note for what the outcome shows, the outcome's wording, the lease renewal, the `act` line, the shadow lines. The first thing it does is set again what other calls may have changed in the gap: who is acting, the session's policy and process chain, what the last refusal said, the backend's session scope.

`Engine::act` and `Hub::act` are still there and are the three steps in a row under the caller's lock; every in-process caller, every test and every backend without a `LiveSource` uses them, so there is one implementation of the checks and only the place the thread waits differs.

### Each app takes one action at a time

Without the lock, two actions on one app would otherwise be in it together (two keystrokes interleaved, a press between another action's write and its read-back). `Lanes` (`crates/core/src/lanes.rs`) is the queue that stops that: before the lock is taken, the daemon waits for its turn on the app's lane, in arrival order, and gives it back after the record. A lane is named by the app's own name in lower case (`Engine::lane_key`), so two spellings of one app share it; actions on different apps never wait for each other. The wait is counted (`lane_waits` in `metrics`). A queued action then decides under the lock *after* its turn, so a stop pressed meanwhile, a lease that lapsed, a budget spent, all apply to it exactly as they did when it waited for the hub lock.

Who takes a lane: every connection's `act` (`act_shared`, also what the plugin host calls) on a backend that can act without the lock, and every `capability` that is about an app (a tab or file write must not run in the middle of an action in the same app; the call itself is still made under the hub lock). `Hub::act`, the whole-action entry point, refuses (`unavailable`, one audit line, "nothing was sent") if a lane for the app is busy, so a caller that bypasses `act_shared` on a shared hub cannot run beside an action in the same app.

### What still holds the whole hub

An action keeps the lock for its call, as before, when it:
- **brings an app forward** (`--foreground allow` or `ask`), is **meant to put its app in front** (`activate_app`, a launch that activates), **quits** an app (the platform needs the session's process chain) or **types a secret** (the engine loads the value). The front is the person's, and these are rare. `ActJob::can_unlock` is the rule;
- is on an app the backend routes elsewhere (a browser the extension serves goes through the bridge under the lock; `CompositeLive::serves` says no);
- is on a backend that gives no `LiveSource` that can act (`can_act`): Windows and Linux, see below.

### The focus watch has a window per action

The macOS focus watch (`FocusWatch`) used to have one window: an action that began ended the last one's, and the first to return closed whichever was open. With two actions in the platform at once that would let one action's start end the other's watch and its return cut the other's grace short. It now keeps one window per action (`Platform::focus_end_for(seq)` closes only that action's); actions one after another behave exactly as the single window did (a test replays that), and at most one restore is asked for at a time. Where two windows overlap, a change of the front is reported for each window that is open, which errs toward over-reporting: the in-engine verdict (the front before and after the action) is unchanged, and so is the budget it charges.

### What it does not fix

- **The decide step still reads under the lock.** Self-heal, the risky gate and an undo's check read the app's tree to decide (only when those features are on: self-heal and `--risky` are off by default). An app that answers the probe and then hangs inside *one of those reads* holds the lock for as long as the read takes, as a read did before R5.5. Moving them out would mean a second cut in the middle of the decision, with the taint and approval state in between. Not done.
- The platform calls an action makes in the decide and record steps (the front app, the focus watch, `own_name`) are quick and stay under the lock, as do the `capability` calls themselves (screenshots, clipboard, browser tabs, file picker), `plan`, `apps`, `app_infos`, `diagnostics`, `metrics` and leases.
- A tree read or an action that is parked still occupies its own connection thread, and `MAX_CONNECTIONS` still bounds those. An action queued behind a hung one on the same app waits on its thread too; its caller's own timeout is what ends the wait.
- **Windows and Linux** have no `LiveSource` (the seam is the same `Platform::live_source` and they return none until concurrent UI Automation and AT-SPI use has been checked on a real machine), so an action on them is still made under the hub lock. They do run the new decide / call / record code (through `Hub::act`), so the conformance suite exercises it; only the place the thread waits differs.
- After a **panic** in the platform call the intent line gets its closing line (`unavailable`) and the lane its turn back, and the panic goes on to the thread as before.
- If the **session closes** while its action is in the platform, the action still happened, so it is audited with the answer it got; nothing is kept for the closed session (undo, budget, what it read), and the lease is renewed only for its holder, never for another session that took the app meanwhile.

## The stop key

Escape twice is read by the backend's own sampler thread into a flag; the engine looks at the flag at the start of every action. With the lock free of a hung read, another session's action reaches that check at once and is refused `stopped`, while reads keep working (they always did). The test presses the flag while another app's read is parked.

## Counters

`metrics` gains `unlocked_reads` (reads whose platform call was made without the lock), `hung_app_refusals`, and, from the event-id caches (F24), `window_cache_hits` and `window_cache_misses`; and, for actions, `unlocked_actions` (actions whose platform call was made without the lock) and `lane_waits` (actions that had to wait for an earlier action on the same app). Additive on protocol 0.12.0: nothing renamed, nothing required; an older client ignores them, a payload from before reads as zero.

## How it is tested

`crates/rpc/tests/lock_split.rs` runs two sessions against a fake with apps of which one parks every call on a gate the test opens by hand. For reads: while the call is parked, the other session reads, acts, is stopped by the flag and still reads; the parked read then finishes with its audit line and counters; a parked probe ends in `unavailable` with nothing sent. For actions (`SharedDesktop`, a fake desktop whose calls can be made from any thread):
- while an action on app A is parked in the platform, app B is read, acted in twice and stopped by the flag; the audit log holds A's intent and not its result in the meantime, and B's actions between the two; the counters say three actions went the unlocked way and none of the refused one;
- two actions on one app (a lease that lapsed and was taken by another session while the first was parked) take turns: the second does not reach the platform while the first is in it, a counter of calls inside the platform together never passes one, the first's result is written before the second's intent, and `lane_waits` is 1; the same for the plugin host's entry point (`act_shared`);
- a panic in the call closes the intent and frees the turn;
- seven actions of different kinds (including an undo, a refused element, a key, typed text) go down the plain path and the unlocked path with the same replies, audit lines and counters (only the counters about where the call was made differ: 0 against 7);
- **the control**: the same hung action on a backend without a `LiveSource` blocks the other session's action, which is the behaviour these tests are written against.

`crates/core/src/split_tests.rs` runs scenarios the whole way (`Hub::act`) and the split way (`act_start`, the call through the `LiveSource`, `act_finish`) on fresh worlds and compares the whole transcript: replies, every audit line in order, every counter. Scenarios: plain actions, undo and its refusals, a policy, a missing lease, a closed session, the stop flag and a resume, a budget running out, the taint guard with shadow rules, the risky gate, an `ask` rule with an approval and its single use, a focus steal, self-heal. It also tests what the gap between the halves must not break: another session's whole action in the gap, shadow hits written under the session that decided (not the next one to log), a session closed in the gap, a lease that lapsed and was taken in the gap and is not renewed by the late finish, and `Hub::act` refusing beside a busy lane. `crates/core/src/focus.rs` tests the per-action windows, `crates/core/src/lanes.rs` the lane (arrival order, other keys never wait, a panic gives the turn back).

Mutation checks (each rule taken out, the tests that fail are the ones that guard it): see the PR description for the list and results.

