# Window-level leases and handoff (R7.6)

Design note. Status: built on the fake platform and tested there; nothing here has run against a real app with two live agents yet.

## The problem

A lease today is per app (`Hub::leases`, keyed by app name). Two agents cannot work on two windows of one app (two TextEdit documents, two Finder windows), and a person has no way to say "this window is mine now" short of stopping everything.

## What changes

A lease has a **scope**: the whole app (as before) or **one window** of it. The window is named by the id `list_windows` gave (`0.2`, a position under the app root: the same id the window has in `read_tree`).

| Held by session A | B asks for | Result |
|---|---|---|
| nothing | app, or any window | granted |
| app | app, or a window | `locked`, the error names A |
| window W1 | app | `locked`, the error names A and W1 |
| window W1 | window W1 | `locked`, names A |
| window W1 | window W2 | granted: A and B work side by side |
| window W1 | W1 again (A) | renewed |
| window W1 (A) | app (A) | granted, and A's window leases on the app are folded into it |
| app (A) | window (A) | granted as a renewal of the app lease: it already covers the window |

A lease, of either scope, has a time to live, is renewed by the holder's successful actions, is dropped when its session closes, and lapses if not renewed. Nothing about TTLs changes.

### Which lease an action needs

The check happens in `act_decide`, where the app lease was checked before, and with no window lease on the app it is **exactly** the old check (no platform call, no extra cost). Only when some session holds a window lease on the app does the hub read the app's windows (one `Capability::Windows` call) and decide per action:

- **An action on an element** (`click`, `append_text`, `set_value`, `perform`, a pointer action anchored on an element): the element id is a position, so the window it is in is the window whose id is the id or a prefix of it up to a `.` (`0.2.1.3` is in window `0.2`; `0.20` is not). That window's lease decides. A drag needs both ends in windows the session holds.
- **A window operation** (`manage_window`): the window it names.
- **Keys and typed text** (`type_text`, `press_key`, `type_secret`) go to whichever window has the keyboard focus, so the focused window's lease decides. If no window says it is focused, a window-lease holder is refused (it may use the app lease, or an element id).
- **A pointer action at a point** needs every window the point is inside (bounds, minimized windows ignored) to be held by the session; a point inside no window needs the app lease.
- **Everything that is the app's, not a window's** (`launch`, `activate`, `quit`, a menu choice, `undo`, a browser tab operation, a file chosen in an Open panel) needs the **app** lease.

The holder of an **app** lease may act on any window of the app, except one a different owner holds with a window lease (only a person's take-back can make that happen: see below). A holder of a **window** lease may act only inside its windows.

A refusal is `no_lease` (as before: an agent that lacks the right lease does not hold it) with the holder named in the error detail; `plan` shows the same as a refused plan (`locked`). `lease.acquire` conflicts are `locked`.

### Windows move, close and are renamed

Window ids are positions, so a lease records `(id, title as listed)` and is **re-resolved on every check** with the same rule `manage_window` uses (`resolve_window`): the window at that id still has that title, or else the one window that carries the title (the lease follows it to its new id), or else the window is **gone**. A lease on a gone window is dropped (audit line `lease.window_gone`, the holder's next action says why) so the window cannot be inherited by a different window that slid into its position. When two leases (of different holders) resolve to the same window, because two windows carry the same title and one closed, **both are dropped** (`lease.window_ambiguous`): nobody acts on a window that may not be theirs. Known limit: a window whose title changes while leased (a document saved under a new name) is treated as gone; take the lease again after `list_windows`. The element id an action carries is judged as sent; the engine's self-heal runs after the lease check as before.

### Handoff: a person takes a window back

A person (a connection that never opened a session, exactly as for `resume` and `approvals`) can:

- `lease.list`: who holds what (also allowed on a session's connection, so an agent can see why it was refused);
- `lease.take_back {app, window?, ttl_ms?}`: drop every lease that covers the app, or the window, and put a **person hold** in its place for `ttl_ms` (default 5 minutes, at most 1 hour). `lease.take_back` waits (at most 3 s, without the hub lock) for any call already in the app under the old lease to return, so nothing decided under it lands after the answer; if the app is hung the lease is taken back when the wait ends and the audit log says so (`lease.take_back.wait`). While the hold stands no session can lease or act there (`locked`, "held by the person"); the previous holder's next action says its lease was taken back. Without the hold an agent would simply lease the window again the next instant;
- `lease.give_back {app, window?}`: lift the hold early. The hold also lapses on its own.

The CLI is `deskhand leases list | take-back <app> [<window>] [--for <secs>] | give-back <app> [<window>]` (with `--daemon`). Every one of them is an audit line under the session name `person`.

The lease code does not use the user-active detection, and this change does not make it. `user_active` stays where it is: the input layer holds a synthetic key or click back while the person is using the keyboard or mouse, whoever holds the lease. Taking a window back is the deliberate act; "the person started typing" remains the input layer's.

## Wire (additive: 0.13.0 to 0.14.0)

- `lease.acquire` and `lease.release` take an optional `window` (the id). The `lease.acquire` answer gains `scope` (`app` or `window`) and, for a window, `window` `{id, title}`.
- New methods `lease.list` (session or bare connection), `lease.take_back` and `lease.give_back` (bare connection only; refused and logged on a connection that has or had a session).
- A peer that knows none of this sees nothing change: a call without `window` is the old call.

## MCP (`deskhand mcp --daemon`)

No new tool. `manage_window` takes two more ops, and `list_windows` says who holds what:

- `manage_window {app, id, op: "lease"}` takes the window for this MCP session (`lease.acquire` with `window`); `op: "release"` lets it go. `id` is the one `list_windows` gave. The answer names the window as the daemon resolved it and says what the lease covers: only that window, not the app's own actions (a menu, `undo`, quit, keys with no window of the holder's focused), and that it lapses 30 s after the holder's last action in the app and ends when the bridge disconnects. `dry_run` says what it would do. A lease is not a `run_steps` step (refused as `invalid_input` before anything runs).
- `list_windows` adds, only when someone holds a lease on the app, a block `leases (only the holder may act there):` with one line per lease: `[id] "title": you, N s left unless you act`, `session <id>` for another session, or `the person (taken back)`. With no lease the answer is byte for byte what it was.
- In-process (`deskhand mcp` without `--daemon`) there is one agent and no sessions: `lease` and `release` answer `unsupported` and say the leases are the daemon's.
- Refusals keep their codes and say what to do: `no_lease` (the action falls outside this session's leases: lease the window again, or release the window leases to act on the whole app), `locked` (another session holds the app or a window of it: wait, or take a window nobody holds). When the refusal's detail says the holder is the person (`TAKEN_BACK`, "the person (taken back)") **and** the daemon's lease list shows a hold whose `holder` is `person` (which no session id can be; the detail alone could be spelled by a session's self-chosen name or a window title), the hint is different: do not retry, do not reach it another way, tell the person and wait.
- Holding windows, the bridge never takes the app's lease by itself (the `Client` rule from the wire change): an action outside its windows is refused rather than widened. With no window held it takes the app's lease on the first action, as before.

Why `manage_window` and not a tool of its own: a new tool would repeat `app`, `id`, a title, annotations and a description in every session's tool list; two enum values and one sentence cost 97 bytes (`size_guards.rs`, `WINDOW_LEASE_BYTES`). The bridge learns its own session id from `session.open` (`Client::session_id`) to tell its leases from others' (every bridge's session is named `mcp`).

### Window ids are `read_tree` ids

A window lease judges an element by whether its id lies under the leased window's id, so the listing's ids must be the tree's. The conformance scenario `window_ids_match_the_tree` checks it on the four rigs, before and after a dialog opens:

- **fake**: it listed its windows by a count of its own (and as "Untitled" whatever the tree said); it now takes its windows from the tree's `AXWindow` nodes, lists each under its node's id, and a close takes the node away and renumbers.
- **Linux X11**: windows come from the window manager, ordered by X window id, so their positions were not the tree's. Each is now matched to the app's top-level accessible by title (one X window and one accessible with that title); one that cannot be matched is listed as `xN`, an id no element id lies under, so a lease on it covers no element (safe) and `manage_window` still reaches it. The rig's dialog is now an X window of its own listed before the main window, which the old ids got wrong.
- **Windows**: the window list and the tree's top level are the same UI Automation list, so the ids agree by construction.
- **Wayland**: no window list (`unsupported`), so no window lease.
- **macOS**: ids are positions among the app root's `AXChildren`, which is what `read_tree` numbers; not in the suite (it touches no real app). See the manual check in `docs/manual-tests.md`.

## Not done, on purpose

- **Lanes.** An app still takes one action at a time (`Lanes`): two sessions on two windows of one app are not in the platform together. Parallel platform calls per window would be the next step after the hub-lock split (R5.5).
- A browser's windows are not tracked: a tab operation needs the app lease.

## Tests (fake platform only)

`crates/core/src/window_lease_tests.rs`: two sessions on two windows in parallel; the conflicts and the holder named in the error; app lease covering windows; person take-back, the hold, and give-back; lease expiry and renewal by activity; a window closed mid-lease (lease dropped, the next window in its position not inherited); two same-title windows; keys going to the focused window; protocol round trips in `crates/rpc`. Mutation checks are listed in the PR.

MCP (R7.6, this change): `crates/mcp/tests/window_leases.rs` runs two MCP bridges (`Client` sessions named `mcp`) against a real daemon socket over the fake platform, scripted with `tools/call`: each leases a window with `manage_window` and appends to its own window from its own thread at the same time; each is refused (`no_lease`, holder named, nothing written) in the other's window, for an element action, a `set_value` and a window `move`; the other's window cannot be leased (`locked`); an app-level `undo` by a window holder is refused; a third bridge with no lease is `locked` out of the app; `list_windows` shows who holds what from each side; the person's take-back gives `no_lease` / `locked` with the do-not-retry hint while the other agent goes on, and after `give_back` the window is leased again; a bridge that disconnects frees its window; the audit log has every lease, release and refusal under its session, no window titles, and an intact hash chain. In-process: `lease` is `unsupported`, a lease is not a `run_steps` step, `dry_run` changes nothing. Id agreement: `window_ids_match_the_tree` (conformance, four rigs), `the_fake_lists_each_window_under_its_id_in_the_tree` (core), `a_listed_window_has_the_id_its_frame_has_in_the_tree_and_one_with_no_frame_cannot_cover_an_element` (Linux X11 model). Nothing here has run against a real app.
