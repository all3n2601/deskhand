# Versioning

deskhand has three things that carry a version, and they move independently. Each follows [semantic versioning](https://semver.org); this page says what counts as a breaking change for each. The history of changes is in [CHANGELOG.md](../CHANGELOG.md).

Until a `1.0.0` is declared, a **minor** bump (`0.y.0`) may contain a breaking change. When one does, the changelog entry starts with **BREAKING** and says what to do.

## 1. The crates and the binary

All crates in the workspace share one version and are released together (lockstep): `crates/*/Cargo.toml` all say `0.0.1` today. The binary reports that version as `serverInfo.version` in the MCP handshake and as `version` in the daemon's `hello` answer (both read `CARGO_PKG_VERSION`). The crates are not published to crates.io, so their Rust APIs are internal: a change to them is never breaking by itself. What users depend on is the CLI, the wire protocol and the tool surface below.

The CLI is part of the contract: a command or flag that is removed or changes meaning is breaking; a new command or flag is a minor change.

**Release steps** (see also [releasing.md](releasing.md)): one commit `chore(release): X.Y.Z` that sets the version in every crate, both extension manifests and the `npm/` package (`node scripts/check-versions.mjs` checks they agree; CI and the release workflow run it), moves the `[Unreleased]` changelog entries under a new `## [X.Y.Z] - date` heading, then tag `vX.Y.Z`. The tag starts the signing workflow.

**Plan for one version field (not done yet).** The 14 crate versions can become a single `[workspace.package] version` with `version.workspace = true` in each crate. It was left as is because `scripts/release-macos.sh` reads the version from `crates/cli/Cargo.toml` with a strict `sed` pattern (a deliberate input check in the signing job), so the move has to change that script and the workflow's checks in the same PR, with the signing path tested by someone holding the certificate. The first tagged release is expected to be `0.1.0`, set in the release commit above.

## 2. The wire protocol (daemon and plugins)

`PROTOCOL_VERSION` in `crates/rpc/src/protocol.rs` is the version of the JSON-RPC protocol the daemon speaks over its local socket. The client sends its version in `hello`; **a client whose major version differs is refused**, so:

- **minor**: additive only. A new method, a new optional field on a request, a new field on a reply or node, a new action type, a new error code. Old clients keep working because they ignore what they do not know.
- **major**: anything an old client would misread. A removed or renamed method or field, a changed meaning, a field that becomes required.

Every protocol change bumps the version and adds a line to the doc comment on the constant; the comment is the source of this table. (In the source the comment is not in strict order, which is why 0.6.0 sits above 0.5.0; the table below is sorted.)

| Version | Change |
| --- | --- |
| 0.1.0 | the first protocol (older than the doc comment, so its contents are not recorded there) |
| 0.2.0 | every call except `hello` needs a session (`session.open`); `act` needs a lease |
| 0.3.0 | `subscribe` / `unsubscribe`; events arrive as `event` notifications |
| 0.4.0 | `apps` lists the running apps the policy allows |
| 0.5.0 | `tree` takes an optional `menus` (default true); false closes menus on the server |
| 0.6.0 | `act` accepts `{"type":"set_value","id","text"}` |
| 0.7.0 | a tree node may carry `note` (a view cut down to an open dialog) |
| 0.8.0 | `act` accepts `{"type":"perform","id","verb"}` (scroll_to_visible, focus, show_menu, increment, decrement, select:START:LEN); an outcome may carry `delivery` |
| 0.9.0 | `act` accepts `{"type":"type_text","text"}` and `{"type":"key","key"}`; error code `user_active` |
| 0.10.0 | `act` accepts `{"type":"launch","activate"}` and `{"type":"activate"}` |
| 0.11.0 | method `capability` (clipboard and window screenshots) |
| 0.12.0 | tree nodes may carry `bounds` `{x,y,w,h}` in screen points |
| 0.13.0 | `app_infos` entries may carry `frontmost` and `instance`; an `app` may be `Name#pid` to name one instance of several, and a bare name that fits more than one running instance is refused as `not_found` with an `ambiguous_app:` detail listing the pids |
| 0.14.0 | a lease can be on one window: `lease.acquire` and `lease.release` take an optional `window`, `lease.acquire` answers `scope` (and `window`); methods `lease.list`, and `lease.take_back` / `lease.give_back` (a connection that never opened a session only). See [leases-windows.md](leases-windows.md) |

Everything above 0.1.0 is additive, which is why none of it moved the major version. A diagnostics check may also carry an optional `fix` hint (added without a version bump because it is an optional field that older peers ignore; the next bump that touches the wire will list it). `zoom` and `quit_app` are the same: `act` accepts `{"type":"quit"}`, `capability` accepts `{"type":"zoom","app","x","y","w","h","max_side"}` and answers an `image`, `session.open` takes an optional `pid` (the client's own process, which can only add to what the daemon's kernel lookup of the peer says), and there is a new method `app_infos` (`apps` with `bundle_id`, `pid` and `windows` on each entry, every field but `name` optional), with no bump; a client that gets `unsupported` for `app_infos` from an older daemon falls back to `apps`, and the next bump will list them. Window management is the same: `act` accepts `{"type":"window","id","op",...}` and `capability` accepts and answers `{"type":"windows","app"}`, with no bump (an older daemon answers a new request as invalid params, which a client reads as unsupported); the next bump will list it. Approvals (R4.2) are the same, again with no bump: error codes `approval_required`, `approval_denied` and `approval_expired`; `error.data.approval` on `approval_required`; an optional `approval_id` in the params of `act` and `capability`; the plan verdict `would_ask`; and the methods `approvals.list` and `approvals.decide`, which only a connection that never opened a session may call. An older daemon has no such method (it answers `method not found`) and ignores the extra param; an older client reads an unknown code as a refusal. The next bump will list them. Recipes' risky steps (R7.7) add the method `risky_mode`, again with no bump: it answers `{"risky": "allow" | "ask" | "deny"}`, the risky-action mode that applies to the session's next action (raised to `deny` while the taint guard holds a tainted session), and needs a session. `run_steps` asks it before each step a recipe marked `risky`; an older daemon answers `method not found`, which the client reads as "cannot say", and the step is refused. The next bump will list it. An `event` notification may carry `"secure": true` (R7.9): the element is a password or secure field by the backend's own word (absent otherwise), again with no bump; an older client ignores it, and `deskhand record` drops such an event. The next bump will list it.

The MCP side has its own, separate negotiation: `deskhand mcp` supports the MCP protocol revisions in `SUPPORTED_VERSIONS` (`crates/mcp/src/protocol.rs`) and answers with the one the client asks for.

## 3. The tool surface (what a model sees)

The tools `deskhand mcp` offers, their arguments and their annotations are a public interface: clients, prompts and saved workflows depend on them. The list is generated into [tools.md](tools.md) and snapshotted in `crates/mcp/tests/snapshots/`, so any change shows up in review.

| Change | Level |
| --- | --- |
| a new tool; a new optional argument; a new value accepted by an existing argument; more detail in a result | minor |
| rewording a description, with the same behaviour | patch (the snapshot and `docs/tools.md` still have to be regenerated, because a model reads that text) |
| removing or renaming a tool or argument; making an optional argument required; narrowing what an argument accepts; changing what a result means; making a read-only tool change things | major (breaking) |
| a tool that becomes **safer** (refuses more, asks for more) | minor, but say so in the changelog: it can break a workflow that relied on the old behaviour |

There is one tool list. The migration modes for the old Swift `deskhand-mcp` (`--compat` and `--legacy-names`) were removed in the one-list change, while the project was unreleased, so no deprecation period applied; [migrating-from-deskhand-mcp.md](migrating-from-deskhand-mcp.md) maps the old names to native tools.

Size matters too: `crates/mcp/tests/size_guards.rs` fails when the tool list or a read grows past a bound, because every session pays for that text.
