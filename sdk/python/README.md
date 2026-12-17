# deskhand (Python SDK)

A small, typed client for the [deskhand](../../README.md) daemon: JSON-RPC 2.0, one JSON object per line, over a
local unix socket. Standard library only, Python 3.9 or newer, macOS and Linux (the daemon's unix socket).
Not published to PyPI yet; use it from this directory (`pip install -e sdk/python`) or put it on `PYTHONPATH`.

## Quick start

```python
# Start a daemon first:  deskhand daemon --allow TextEdit      (or: --fake for a throwaway in-memory app)
import deskhand

with deskhand.connect(name="my-agent", allow=["TextEdit"]) as dh:   # socket: $DESKHAND_SOCKET or the default
    print(dh.apps())                                    # ['TextEdit']
    tree = dh.tree("TextEdit", menus=False)             # typed Node tree
    box = tree.find(role="AXTextArea")
    out = dh.append_text("TextEdit", box.id, "hello")   # takes and renews the lease for you
    print(out.verified, out.after)                      # True hello
    with dh.subscribe("TextEdit", kinds=["value_changed"]) as events:
        dh.type_text("TextEdit", "!")
        for ev in events.events(idle_timeout=2):        # iterator of typed Events
            print(ev.kind, ev.value)
    dh.screenshot("TextEdit").save("window.png")        # needs the platform's screenshot support
```

## What it does

| Call | Wire method | Result |
|---|---|---|
| `connect(path=None, name=, allow=, deny=)` | `hello`, `session.open` | `Client`; refuses a daemon whose protocol major is not 0 (`ProtocolVersionError`) |
| `tree(app, menus=True)` | `tree` | `Node` (`find`, `find_all`, `find_by_id`, `walk`) |
| `press`, `append_text`, `set_value`, `perform`, `type_text`, `press_key`, `launch`, `activate`; raw `act(app, {...})` | `act` (+ `lease.acquire`) | `Outcome` |
| `lease(app, ttl_ms)`, `release(app)` | `lease.acquire`, `lease.release` | granted ttl in ms |
| `apps()`, `diagnostics()`, `metrics()` | same names | `list[str]`, `list[Check]`, `Metrics` |
| `screenshot(app, max_side=)`, `clipboard_read()`, `clipboard_write(text)` | `capability` | `Image`, `str`, `Done` |
| `subscribe(app, kinds=)` | `subscribe`, `unsubscribe` | `Subscription`: iterate it, or `next_event(timeout)` |

* **Leases.** `act` takes the lease on first use, renews it when under a quarter of the granted time is left,
  and retakes it once if the daemon answers `no_lease`. Another session holding it raises `LockedError`.
* **Errors.** Every `data.code` is an `ErrorCode` and an exception: `PolicyBlockedError`, `LockedError`,
  `NoLeaseError`, `NotFoundError`, `VerifyFailedError`, `UserActiveError`, `CallTimeoutError`, ... all under
  `DeskhandError` (`.code`, `.message`, `.rpc_code`, `.data`). Codes this SDK has not heard of arrive as
  `ProtocolError` with `.code_name` set.
* **Reconnect.** If the connection dies, the next call opens a new one and a new session with the same name and
  policy (`auto_reconnect=False` turns that off). Leases and subscriptions do not carry over, and element ids
  from before the break are refused (`NotFoundError`) until you `tree()` the app again. A request that was
  sent but not answered is never repeated: whether it ran is unknown (`UnavailableError` or `CallTimeoutError`).
* **Threads.** Calls on one `Client` are serialized; events are delivered on any thread that iterates them.
* `session.open` can only narrow the daemon's own policy (`allow`, `deny`), never widen it.

## Tests

```sh
cd sdk/python
python -m unittest discover -s tests -t .                  # unit tests against an in-process mock daemon
cargo build -p deskhand-cli                                 # from the repo root, once
python -m unittest tests.integration_test                   # real daemon, fake backend only; skipped if no binary
```

The integration test starts `target/debug/deskhand daemon --fake --socket <tmp>` itself (override the binary with
`DESKHAND_BIN`) and only ever talks to the in-memory fake app.
