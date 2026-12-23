# The hub lock, and what a hung app can hold up (R5.5, audit F5)

The daemon has one `Hub` (sessions, leases, the engine with its policy, budgets, taint, approvals and audit log) shared by every connection thread behind one mutex. Until R5.5 a request held that mutex for its whole life, **including every call into the operating system**. An app that stops answering (a beach ball) makes each accessibility call wait the backend's timeout (macOS: 2 s per call; a tree walk makes hundreds), so one hung app froze every session, every other app, and the check for the person's Escape-twice stop.

## What changed

Two things, both inside the daemon's request loop (`handle_line_shared` in `crates/rpc/src/protocol.rs`). Every check, count, audit line and answer is still the engine's own; only **where the thread waits** moved.

1. **A `tree` read waits for the platform without the hub lock.** The read is cut in two at the platform call: `Hub::read_start` (session, policy and budget checks, the audit line for a refusal; nothing asked of the platform) and `Hub::read_finish` (the answer becomes the engine's: counters, dialog scoping, the taint guard, the version and delta, the audit line, the recording). Between them the connection thread calls the backend through a `LiveSource` with no lock held. Other calls run in the gap, so `read_finish` sets again whatever a read leaves behind belongs to (who is calling, which session the backend scopes to) and refuses if the session closed meanwhile. A backend that gives no `LiveSource` (`Platform::live_source` returns `None`, the default) is read the old way, under the lock, through the same two functions.
2. **An element action on an app that does not answer is refused before the lock is taken.** For `click`, `append_text`, `set_value`, `perform`, `menu` and `undo` (the actions that need the app's own accessibility elements), by a session that may use the app and holds its lease, the daemon first asks the app one cheap question through `LiveSource::probe`, still without the lock. If that call times out (`unavailable`), the action is refused `unavailable` with "nothing was sent", one `act` line in the audit log (no `act.request`: it never started) and `hung_app_refusals` is counted. Any other answer, including other errors, lets the action go on to the engine, which judges it as always. A key, typed text, a pointer action, a launch, a window operation and the rest are not probed: they can work on an app that answers no accessibility call at all.

Who gets a `LiveSource`: **macOS** (`MacLive`: the same `tree_view`, and a probe that is one `AXRole` read of the application element where only `kAXErrorCannotComplete` counts as hung). `Composite` (the browser bridge) forwards the desktop backend's handle for every app the extension does not serve, and declines (`serves`) for a browser it is attached to, which keeps going through the bridge under the lock. **Windows and Linux return none** until concurrent UI Automation and AT-SPI use has been checked on a real machine; the seam is the same one-line `Platform::live_source`.

## What it does not fix

- **Every action still holds the lock for its whole run** (its reads for the risky gate and self-heal, the action itself, the verification read). The probe covers the usual case, an app that is already hung when the action arrives. An app that answers the probe and then hangs inside the action holds the lock up to the backend's timeouts, as before.
- The other methods (`capability`, `plan`, `apps`, `app_infos`, `diagnostics`, `metrics`, leases) are unchanged and quick, except `capability` (screenshots, clipboard, browser tabs), which still calls the platform under the lock.
- A tree read that is parked still occupies its own connection thread, and `MAX_CONNECTIONS` still bounds those.
- The honest reason it is not a full split: the engine's state (budgets, taint, approvals, undo, the focus bookkeeping) is one `&mut` value that every call needs across its platform calls, so splitting the lock for actions means re-cutting each of those calls into "decide, do, record" halves, as was done here for the read. That is the next step, not a rename.

## The stop key

Escape twice is read by the backend's own sampler thread into a flag; the engine looks at the flag at the start of every action. With the lock free of a hung read, another session's action reaches that check at once and is refused `stopped`, while reads keep working (they always did). The test presses the flag while another app's read is parked.

## Counters

`metrics` gains `unlocked_reads` (reads whose platform call was made without the lock), `hung_app_refusals`, and, from the event-id caches (F24), `window_cache_hits` and `window_cache_misses`. Additive on protocol 0.12.0: nothing renamed, nothing required; an older client ignores them, a payload from before reads as zero.

## How it is tested

`crates/rpc/tests/lock_split.rs` runs two sessions against a fake with two apps, one of which parks every call on a gate the test opens by hand. While the call is parked: the other session reads, acts, is stopped by the flag and still reads; the parked read then finishes with its audit line and counters; a parked probe ends in `unavailable` with nothing sent. The same scenario on a backend without a `LiveSource` blocks, which is the control showing the tests would fail on the single-lock code; and with the daemon's new path turned off (`outside_lock` returning `None`) the isolation tests fail. A further test sends the same requests down both paths and compares replies, audit lines and every counter. `crates/core/src/live_tests.rs` interleaves another session between the two halves.
