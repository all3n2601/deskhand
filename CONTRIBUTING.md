# Contributing

## Sourcing and licensing
We read other projects to learn; we write our own code.

- **Ideas, techniques and platform knowledge** from Munim Computer Use, `deskhand-mcp`, `arc-cua` or anything else may be used freely, and are credited in [NOTICE](NOTICE). Say where in the PR description.
- **Code** may be copied or adapted only from a project whose licence allows it (Apache-2.0, MIT, BSD), and only if all of this happens in the same PR, before merge:
  1. its licence text or NOTICE is added to [NOTICE](NOTICE), with the project, the version or commit, and the licence;
  2. every changed or borrowed file carries this header (below the copyright line), and the changes are listed in NOTICE:
     ```
     // Portions adapted from <project> <version/commit> (<licence>), <url>.
     // Changed: <one line of what was changed>.
     ```
  3. the README credit still names the project.
- No code is copied from a project without a licence, or with an unclear one.
- Third-party data (icons, fixtures) follows the same rule.

## Definition of done for a change
1. The design is in the PR description: what it can break, what it refuses.
2. Typed in the core (`Action`, `Outcome`, `Node`), additive on the wire, with a protocol-version note if the wire changes.
3. Tests with fake time or `FakePlatform`; **a mutation check** (break the rule, see the test fail, restore) for any safety rule.
4. A real check on a safe app (TextEdit, Finder, Calculator) recorded in `docs/manual-tests.md`; never a private app, and never an app the person is using without asking.
5. The Linux and Windows CI jobs exercise it, or the PR says exactly why not.
6. `cargo clippy --workspace --all-targets -- -D warnings` is clean on the stable toolchain; `cargo test --workspace` passes.
7. Docs and the parity table (`docs/parity.md`) are updated in the same PR (a change to a tool also regenerates `docs/tools.md`: `UPDATE_SNAPSHOTS=1 cargo test -p deskhand-mcp`, and adds a line to `CHANGELOG.md`); claims about speed or size come with a command that reproduces them.
8. Security-review findings are fixed in the same PR.

The plan these rules serve is [docs/roadmap.md](docs/roadmap.md).
