# deskhand on Linux Wayland

On Wayland, deskhand **reads apps through AT-SPI and refuses synthetic input and window activation on purpose** (decision D5 in [roadmap.md](roadmap.md), tracked as R5.4).

> **Verification status:** This behaviour is tested with unit tests and the conformance suite's Wayland rig ([conformance.md](conformance.md)) over an in-memory AT-SPI mock. It has **not** been run on a real Wayland compositor (CI runs GTK3 on X11 under Xvfb; see [manual-tests.md](manual-tests.md)).

## Session detection

`deskhand_platform_linux::input::session_from_env` checks `XDG_SESSION_TYPE`, `WAYLAND_DISPLAY`, and `DISPLAY`:

- If `XDG_SESSION_TYPE` (case-insensitive) is `wayland`, **or** `WAYLAND_DISPLAY` is set and non-empty, the session is treated as **Wayland**.
- Any sign of Wayland wins even when `DISPLAY` is also set (XWayland). X11 synthetic input under XWayland reaches only XWayland windows, never native Wayland apps.
- Otherwise, if `XDG_SESSION_TYPE` is `x11` or `DISPLAY` is non-empty, the session is **X11**.
- Otherwise it is **Unknown** (for example, a console or service with no display).

## What works vs. what is unsupported

| Capability | Under Wayland | How / why |
| --- | --- | --- |
| Reads (`read_tree`, `find`, `read_text`, `list_apps`, `watch_events`) | Supported | AT-SPI over D-Bus |
| Element press (`press`) | Supported | AT-SPI `Action.DoAction(0)` (no synthetic pointer) |
| Append text (`append_text`) | Supported | AT-SPI `EditableText.InsertText`, read back |
| Element actions (`perform`: `scroll_to_visible`, `focus`, `show_menu`, `increment`, `decrement`, `select`) | Supported | AT-SPI `Component`, `Action`, `Value`, `Text` |
| Type at caret (`type_text`) | Supported | AT-SPI `EditableText.InsertText` at the focused control's caret (no key events; non-empty selections are refused) |
| Launch app (`launch_app`, `activate: false`) | Supported | `gtk-launch` (desktop entry id) |
| Launch with `activate: true` | Starts app, **does not** bring it forward | Returns `verified: false` explaining Wayland will not let an app take the front |
| `press_key` | **Unsupported** (`error: unsupported`) | Wayland has no safe synthetic keyboard input; detail names Wayland and what still works |
| Pointer input (`click_at`, `hover`, `drag`, coordinate `scroll`) | **Unsupported** (`error: unsupported`) | Wayland has no global coordinates or safe synthetic pointer input (note: pointer input is also not implemented on X11 yet) |
| `activate_app` | **Unsupported** (`error: unsupported`) | Wayland compositors do not let a client take the front; detail names Wayland and what still works |
| `list_windows`, `manage_window` | **Unsupported** on Wayland (`error: unsupported`); supported on X11 with an EWMH window manager | A Wayland client cannot list, move, resize, raise or close other clients' windows; the compositor owns them. The detail names Wayland and what still works |
| `set_value`, `menu_action`, `undo`, `type_secret`, `quit_app` | Unsupported (all Linux sessions) | Not implemented on AT-SPI yet |

## Error code and message

Refusals use the stable error code `unsupported` (`ErrorCode::Unsupported`). `deskhand_platform_linux::input::session_refusal_detail` produces the detail message attached by the engine:

- **`press_key`**: `Wayland session: press_key is unsupported on purpose (Wayland has no safe synthetic keyboard input). Reads, accessibility actions (press, append_text, perform), type_text (when the focused control exposes EditableText) and launch_app still work.`
- **Pointer input**: `Wayland session: pointer input (click_at, hover, drag, coordinate scroll) is unsupported on purpose (Wayland has no global coordinates or safe synthetic pointer input). Reads, accessibility actions (press, append_text, perform), type_text (when the focused control exposes EditableText) and launch_app still work.`
- **`list_windows` and `manage_window`**: `Wayland session: list_windows and manage_window are unsupported on purpose (a Wayland client cannot list, move, resize, raise or close other apps' windows; the compositor owns them). Reads, accessibility actions (press, append_text, perform), type_text (when the focused control exposes EditableText) and launch_app still work.`
- **`activate_app`**: `Wayland session: activate_app is unsupported on purpose (Wayland compositors do not let a client take the front). Reads, accessibility actions (press, append_text, perform), type_text (when the focused control exposes EditableText) and launch_app still work.`

On Wayland, `Platform::foreground` returns `Foreground::NotNeeded` for `press_key`, so even under `--foreground allow` or `ask` the engine does not try to bring the app forward and returns `unsupported` with the Wayland message directly instead of `foreground_required`.

## `deskhand doctor`

`deskhand doctor` includes an informational `synthetic input` check on Linux (including when the AT-SPI bus is not connected):

```text
Wayland session: press_key, pointer input and activate_app are unsupported on purpose (Wayland has no safe synthetic input, no global coordinates, and does not let an app take the front); reads, accessibility actions, type_text and launch_app work
```

It is reported as informational (`ok: true`) because refusing synthetic input on Wayland is a deliberate policy choice, not a broken install.

## Bounds and focus on Wayland

- AT-SPI `Component.GetExtents(SCREEN)` may return `0x0` or `-1x-1` on Wayland because Wayland does not expose global window coordinates; `bus.rs` drops non-positive sizes (`None`).
- Active-window detection (`frontmost`) depends on the compositor marking the active window with AT-SPI's `STATE_ACTIVE`. If it does not, `deskhand doctor` reports focus detection as blind (`focus_steals` reads 0).
