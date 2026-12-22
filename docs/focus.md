# Focus: not taking the front, and giving it back

The engine acts through accessibility, which does not need the target app in front, so most actions never touch focus. Some apps come forward anyway, sometimes a moment after the press that caused it. This page says what the engine does about that, what was measured, and what it cannot do.

## What happens
1. **Before each action** the engine notes which app is in front and opens a *window* for that action. The window stays open for 1.5 s after the action returns.
2. **During the window** a watcher reads the front app every 15 ms (measured: 1.2% of one core when acting every 2.2 s, so each look is well under a millisecond; nothing when idle). On macOS this runs on its own thread, which sleeps until an action starts.
3. **If a different app is in front** and you have not touched the keyboard or mouse since the action began, it counts as a steal by that action, with how long after the action returned it happened.
4. **With restore on**, and only if the app that came forward is the one the action was aimed at, the previous app is brought back to the front, at most twice per action. Two methods are tried in turn and each is judged by who is in front afterwards, not by what the call returned: the accessibility `AXFrontmost` attribute (about 12 ms when it works), then Cocoa's `activate` for apps that accept the first and ignore it (Chrome did).
5. **The next result tells the session whose action it was**: `[focus: Finder came to the front 385 ms after the previous action (it had been Google Chrome); the front was handed back to Google Chrome]`. Another session is never told, and an app that session is not allowed to see is named "another app". The counters `focus_steals`, `late_focus_steals`, `focus_restored` and `focus_restore_failures` are in `metrics` (shared by the daemon, like all of them).

## What it will not do
- **It never undoes what you did.** If you used the keyboard or mouse during the window, the change of front is yours: it is not counted against the action and not reverted. If the idle time cannot be read, it still reports a steal but does not restore.
- **It never hides an unrelated app.** Any app that comes forward is reported, but only the action's target is handed back, so a calendar reminder stays put.
- **It does not fight an app.** After two hand-backs for one action it stops.

## Flags
| flag | effect |
|---|---|
| `--restore-focus` / `--no-restore-focus` | hand the front back after a steal. On by default for `mcp` and `daemon`, off for one-shot commands (they exit before a late steal can happen; they only see steals that occur while the action runs) |
| `--focus-settle-ms N` | after a press with no steal seen, wait N ms and look once more. Off by default; the watcher above makes it unnecessary for the macOS server |

## Measured (macOS, one machine)
Control used: Finder pulls itself to the front 300 ms after a press returns, while you are idle (`python3 bench/focus_e2e.py`).

| | detected | handed back | next result |
|---|---|---|---|
| restore on, original app T3 Code or Chrome-with-a-window (`AXFrontmost` works) | 340-370 ms after the press returned | 18 ms after it was seen | carries the note; metrics 1 / 1 / 1 / 0 |
| restore on, original app Chrome with no window on this Space (`AXFrontmost` accepted and ignored) | 400 ms | by Cocoa `activate`, about 1.1 s after it was seen (Chrome's own activation is slow) | carries the note; metrics 1 / 1 / 1 / 0 |
| `--no-restore-focus` | 368-400 ms | not done; Finder stays in front | carries the note; metrics 1 / 1 / 0 / 0 |

Also measured: the system's idle timer is not reset by our actions (0 resets in 12 actions, 0 in 12 samples with no action), so "you touched the input" is a reliable signal; and a real change of front by the user during a window was neither counted nor undone (observed once by accident, in a test run while the machine was in use).

**Reading who is in front** uses the Process Manager call `GetFrontProcess` (0.2 ms, in process), which is the same Launch Services record `lsappinfo front` prints; `lsappinfo` is the fallback. Two things that look right and are not: the system-wide accessibility read of the focused application fails (error -25204) when an Electron app is in front, and "the owner of the topmost window" is wrong when the front app has no window on the current Space. I shipped the window-based guess first; it passed every test and then reported Finder while Chrome was in front, so the watcher saw nothing. A test now compares our answer with `lsappinfo`.

**`AXFrontmost` can say yes and do nothing** (Chrome with no window here): that is why each method is verified by looking at the front afterwards.

## Compared with deskhand-mcp
It also hands the front back, using the app-activated event and a 1.5 s attribution window, and refuses foreground work in background-only mode. This engine differs in three ways: the hand-back is skipped whenever you have used the input (theirs only checks the 1.5 s window), only the action's own target is handed back, and every steal is counted and reported to the model. It polls every 15 ms where they receive an event, so a steal is seen up to 15 ms late and the hand-back follows within about 20 ms; they react at once. Their Chrome tools also raise your previous window with a fixed 220 ms wait, which this engine does not do (it never drives Chrome through scripting).

## Not covered
- **Linux and Windows**: only the engine's before/after comparison. There is no watcher and no hand-back there yet (reading the front is far more expensive over D-Bus, and nothing has been measured).
- **Steals shorter than 15 ms** that revert on their own can be missed.
- **Apps that refuse** `AXFrontmost` are reported as `could not hand the front back`.
- **A late steal from an app that is not the target** is reported but not undone, by design.
- Only the app that was in front is restored, not its window order within the app.

## Foreground actions and the pointer

Accessibility actions never need the app in front. Pointer actions (`click_at`, `hover`, `drag`, and `scroll` at a point or in pixels) and `cmd` chords do: the events go to the app's process, and macOS only lets an app in front act on them sensibly. What the engine does when the target is not in front is one global rule.

| Rule | Behaviour |
|---|---|
| `block` (**default**) | The call answers `foreground_required`. Nothing is activated. This is the behaviour before the rule existed. |
| `ask` | The same as `allow` once a person approves. The first call answers `approval_required`, naming the app, the action and the app now in front. An approval is good for one use, like any other. An `ask` rule on `activate_app` also holds the bring-forward and merges with `--foreground ask` into one approval. |
| `allow` | The engine brings that app forward for that one action (through the same path as `activate_app`, so the same policy), acts, then hands the front back to the app that was in front, by the hand-back above. The result says what it did. |

Set it with `--foreground block|ask|allow` on `deskhand mcp` and `deskhand daemon`, or with a top-level `"foreground"` key in the policy file. It is global, not per app, and it applies only to a call that would otherwise answer `foreground_required`.

**What `allow` never overrides.** `user_active` (if you are using the keyboard or mouse, nothing is activated and nothing is sent), the stop key, the per-minute budgets, the risky-label gate, the app allow and deny lists (they are checked first, so a denied app is never brought forward), and a window covering the point after the app is forward (still refused, and the front is handed back). `dry_run` and the plan say "would bring X forward (--foreground allow)" and do nothing.

**Waiting for the front.** Under `--foreground allow` the bring-forward waits at most 500 ms for the app to come to the front; if it arrives later, the call answers `foreground_required`, nothing was done, and the late arrival is not handed back.

**The agent pointer in pictures.** A full-screen screenshot or OCR taken within about a second of a pointer action can capture the agent pointer overlay (drawn by deskhand, not app content).

**Your real pointer is never moved.** Pointer events are addressed to the app's own process (`CGEventPostToPid`), not posted to the system, so the cursor you see does not jump and a mouse you are holding is not hijacked. What does change, briefly, is which app is in front: that is why `allow` exists as an opt-in and why it hands the front back. What it cannot do is click an app that stays behind other windows: that needs private macOS interfaces ([vs-munim.md](vs-munim.md)).

**The pointer overlay (macOS).** For a pointer action that passed every gate, a small pointer glides to the target (start, then end, for a drag), rings on a click and fades about a second after the last event. It is drawn by the same helper process as the activity pill, is click-through, never takes focus, and does not count as a window covering the target. It is not shown for `press`, `set_value` and the other accessibility actions, never for a call a gate refused, and draws no text from any app. `--no-indicator` and `DESKHAND_NO_INDICATOR=1` turn it off along with the pill. It is for you to see, not a safeguard ([trust.md](trust.md)).

**Not yet checked live.** The bring-forward, the hand-back after it, and the overlay have been tested against the fake platform and the wire, not run against real apps ([manual-tests.md](manual-tests.md) has the checklist).

## App hints: what the engine has learned about an app
The first `read_tree` of an app in a session carries one short line on its root, `-- hint: Electron app; background typing verified; cmd shortcuts need it in front` (at most 120 characters, nothing when nothing is known, so an ordinary app costs no bytes). It is shown again only if something new was learned since that session last saw it, and never in a delta.

- **Sources:** a table of shipped defaults, applied only where the backend says it was measured (macOS; elsewhere a hint holds only what was learned), for behaviour measured in this project (Electron apps need the accessibility opt-in; VS Code takes the front seconds after a launch; `cmd` chords need the front app; TextEdit refuses `scroll_to_visible` and `increment` on text areas), plus what happened in this process: background typing read back, not read back or failed read-back; a `cmd` chord refused with `foreground_required`; `unsupported` for `scroll_to_visible`, `increment` or `set_value`; an app that came to the front late; an empty read; the Electron test.
- **Privacy:** the profile lives in memory, per process; it is never written, sent or logged. It holds only the app's name (as a lookup key, for apps the policy let the session use) and counters and flags. No title, value, id, path or typed character is ever stored, so one session's lessons carry none of its content to another session reading the same app. A session whose policy blocks an app is refused the read and gets no hint.
- **Not checked live:** the Electron test on a real installed app (`Platform::is_electron`, macOS: the same path test as the accessibility opt-in) and the late-steal lesson against a real late steal.
