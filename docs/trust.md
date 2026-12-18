# Trust and control: stop, risky actions, budgets

Four things the person running deskhand can rely on, and what each one does not promise. All are off or inert until used, except the stop key.

## Stop: press Escape twice (R4.3)

Two quick presses of Escape stop the session. From then on every action is refused with `stopped` (presses, typing, keys, launching, activating, performing, writing the clipboard), for every session on that engine, until someone resumes. Reads, screenshots and `doctor` still work, so the person can ask what happened. `metrics` counts `user_stops`, `stopped_refusals` and `resumes`; `doctor` shows a failing `user stop` check while stopped.

- **Resume:** `deskhand resume --daemon` (or `--socket <path>`), run by the person. There is no MCP tool for it: an agent must not be able to lift the person's stop. The daemon's `resume` method is accepted only on a connection that has not opened a session (the CLI connects that way; an agent's MCP bridge always opens one first) and is refused, and logged, on one that has. It is logged under the session name `person`. An in-process `deskhand mcp` (no daemon) has nothing to resume it: restart it, or run the daemon.
- **What counts as a stop:** two presses that begin within 500 ms of each other. A key that is held down is one press however long (auto-repeat does not change the key's state). A press held longer than 400 ms is a hold, not a tap, and does not count as the first of two. Presses closer than 30 ms are one. A key already down when the watcher starts is not a press. After a stop, two fresh presses are needed for the next one. The rules are the pure `StopDetector` in `crates/core/src/stop.rs`, tested with made-up time.
- **How it is read (macOS):** a thread polls the hardware state of the Escape key every 20 ms (`CGEventSourceKeyState`). No event tap is created and nothing is listened to. It starts the first time the engine checks for a stop (the first action), so a process that only reads never runs it. Backends without a key-state source (today: Linux, Windows) never report a stop.
- **Limits:** an action already running when the second press lands is not interrupted (it finishes; the next one is refused). A `run_steps` batch stops at the next step. The stop is latched for the whole engine, so two quick Escapes pressed while no agent is working (closing dialogs, a terminal editor) also stop it; the next action says `stopped` and the person resumes. The agent's MCP tools cannot resume. An agent that can run shell commands as the same user can still run `deskhand resume` or connect to the socket itself: the socket is the person's account, and only approvals (R4.2) or a separate account would close that. Whether polling the key state needs the Input Monitoring permission on every macOS version was not verified.

## Risky-action gate: `--risky deny` (R4.4)

`deskhand mcp|daemon --risky deny` refuses a press (`click`) or a `perform` on an element whose label means Send, Delete, Erase, Purchase, Buy, Pay, Submit, Post, Transfer, Checkout, Confirm payment/order, Place order, Empty trash, or Format disk/drive/volume/card (plus basic Spanish, French, German, Italian, Portuguese, Dutch, Chinese and Japanese equivalents). The error is `risky_blocked` and its detail names the rule that matched and the label. `--risky allow` (the default) does nothing. There is no `ask` yet (it needs approvals, R4.2): `--risky ask` is an error rather than a quiet `deny`.

How it decides (`crates/core/src/risky.rs`): the label is folded (lower case, accents removed, look-alike letters from Cyrillic, Greek, full-width, mathematical, circled and small-capital forms turned into Latin, invisible characters removed or read as a space) and cut into words; a rule matches whole words next to each other. `Sender`, `Sent`, `Undelete`, `Postpone`, `Payment Methods`, a menu bar item `Format` and a text field titled "Send a message" are not caught. A button with no label of its own is judged by the text inside it (two levels down). Submenu openers and menu bar items are never risky.

Which element is judged: the one the agent meant (from its last read through this engine) and the one that will actually be hit, from a fresh read taken just before the press (one extra tree read per press, counted in `risky_reads`), so a UI that moved under the agent cannot walk a press onto Send. If that read fails the press is refused.

**It is a heuristic, not a security boundary.** An app or web page can label a button anything. It reads the label only: `OK` in a dialog titled "Delete 3 files?" passes; `Don't delete` and `Post-it` are caught; `SendButton` (camelCase) is not split. Keyboard actions (`press_key Return` on a default button, `type_text`) have no element and are not gated. Pressing a link that leads to a purchase is only caught if its label says so.

## Budgets: `--max-actions-per-minute`, `--max-read-bytes-per-minute`, `--max-focus-steals` (R4.8)

Per session, off by default. Over a limit a call is refused with `rate_limited`, and the detail says when to retry (or that waiting will not help). Each limit is a token bucket holding one minute's allowance and refilling continuously, so a burst of up to the whole allowance is allowed and in the worst case a window holds about twice it. The clock is injectable; the buckets are in `crates/core/src/budget.rs`.

- Actions: every attempt costs one token, including one that then fails. A call refused for being stopped or for policy costs nothing. Clipboard writes count as actions.
- Bytes read: a read is allowed while the session is not in debt and is charged what it returned (tree text, clipboard text, screenshot data), so one large read goes through and the next waits.
- Focus steals: a count for the session (it does not refill): once the session's actions have taken the front that many times, further actions are refused. Only steals seen as the action returned are attributed to the session; late ones are counted in `metrics` but not charged to anyone.
- A session that closes and reopens starts with a full budget: the daemon cannot tell it is the same agent, so these limits stop a runaway loop, not a determined one.

## Diagnostics that name the cause (R4.9, partly)

macOS `doctor` now has a `user` check that fails with the cause when the process runs as a different account from the one logged in at the console (Accessibility and app lookup are per user), and a `user stop` line. Not done: telling "Accessibility granted but the app does not trust it" from "not granted", and tagging suspicious empty results with a cause; both need a real machine in the failing state to get right.

## Launching an app under a policy (Linux, Windows)

A launch is judged **on names a person can see**, before anything starts, and again by the name of what really runs.

- **Linux.** `launch_app` takes a desktop entry id. A deny matching any of its names refuses the launch with nothing started: the id with and without `.desktop`, the id without its reverse-DNS prefix (`org.gnome.gedit` is `gedit`) and the entry's `Name=`. With an allow-list the launch is permitted only if the id (either spelling) or the `Name=` is explicitly allowed (the shortened id is not: allowing is stricter than denying). An id with no entry is `not_found`, whatever the policy.
- **Windows.** The name must be a bare program name (see `launch_name`); `notepad.exe` and `notepad` are one name to a deny.
- **After the launch** the engine checks the policy again with the app's names as they are once it runs. On Linux that adds the name of the process behind the app on the accessibility bus, so an entry called `Calculator` that starts `firefox` is refused to the agent (every later read and action says `policy_blocked`) if `firefox` is denied.

**The limit, stated plainly.** What an entry's `Exec=` line runs is **not** used by the policy: reading it cannot prove which program starts (field-code and shell quoting, wrappers such as `sh -c`, `env`, `flatpak`, repeated keys), and a rule built on a guess is worse than none. So a launcher entry can start a different program than its name suggests, and a denied program started that way **is started**: the check after the launch only refuses to let the agent drive it. If that is not acceptable, allow-list the ids you mean and keep entries from untrusted sources out of the data directories. On Windows a launcher stub that hands over to another program (for example `calc`) is the same: the program that really runs is judged by its own name when the agent reads or acts on it.
