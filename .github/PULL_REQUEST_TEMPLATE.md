<!--
Title: `type(scope): what changed` (feat, fix, perf, docs, test, build, ci, refactor).
The title becomes the commit message on main, so write it as one.
-->

## What and why

<!-- What does this change, and why? Link the issue or the roadmap row (for example R7.4) if there is one. -->

## Design

<!-- What can it break? What does it refuse? Does the wire change (then: protocol-version note)? -->

## How it was checked

<!-- Say where each check ran: fakes, CI, or a real machine. Say what was NOT run. -->

- [ ] `cargo clippy --workspace --all-targets -- -D warnings` is clean
- [ ] `cargo test --workspace` passes
- [ ] New or changed behaviour has tests; a safety rule has a mutation check (break it, see the test fail, restore)
- [ ] A change to a tool regenerates `docs/tools.md` (`UPDATE_SNAPSHOTS=1 cargo test -p deskhand-mcp`)
- [ ] `CHANGELOG.md` has a line under **Unreleased**; docs and `docs/parity.md` are updated
- [ ] No code was copied from another project (or [NOTICE](../NOTICE) and file headers are updated, see [CONTRIBUTING.md](../CONTRIBUTING.md))
