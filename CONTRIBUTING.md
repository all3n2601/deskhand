# Contributing to deskhand

Thank you for helping. deskhand lets an agent operate a person's machine, so changes are reviewed for safety as well as for correctness. This page says how to build it, how to propose a change, and what a change must have before it merges.

By taking part you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md). To report a vulnerability, use the private route in [SECURITY.md](SECURITY.md), not a public issue.

## Getting started

You need a [Rust toolchain](https://rustup.rs) (stable) and, for the extension and the scripts, Node 18 or newer. The [quick start](docs/quickstart.md) covers the macOS permissions.

```sh
git clone https://github.com/all3n2601/deskhand && cd deskhand
cargo build -p deskhand-cli --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

The browser extension and the scripts have their own tests, which CI runs:

```sh
node extension/test/background.mjs         # the service worker, against a fake browser
node --test scripts/test/*.test.mjs        # packaging and docs scripts
node extension/test/e2e/run.mjs            # headless Chrome for Testing, throwaway profile (CI job browser-e2e); see extension/README.md
```

The CI jobs in [.github/workflows/ci.yml](.github/workflows/ci.yml) are the full list of checks a change has to pass, per platform.

## Making a change

1. **Look first.** Search the [issues](https://github.com/all3n2601/deskhand/issues) and [docs/roadmap.md](docs/roadmap.md). For anything bigger than a small fix, open an issue (or comment on one) before you write code, so the design can be agreed first.
2. **Branch from `main`.** Use a short name with a type prefix, such as `fix/stale-id-refind` or `docs/quickstart-linux`. One change per branch.
3. **Write the change** to the [definition of done](#definition-of-done-for-a-change) below. Keep it focused; unrelated cleanups go in their own pull request.
4. **Commit messages and PR titles** follow `type(scope): what changed`, in the present tense, for example `fix(macos): the indicator helper never takes the front`. Types in use: `feat`, `fix`, `perf`, `docs`, `test`, `build`, `ci`, `refactor`. A roadmap row can go in brackets at the end of the title, for example `(R7.4)`. Pull requests are **squash-merged**, so the PR title becomes the commit on `main`: make it say what the change does.
5. **Open a pull request** against `main` and fill in the template: what and why, the design, and how it was checked. Say where each check ran (fakes, CI or a real machine) and what was **not** run. Do not claim a check that did not happen.
6. **CI and review.** CI must be green. A maintainer reviews every pull request; review findings are fixed in the same pull request. Push follow-up commits to the same branch rather than opening a new one.
7. **Merge.** A maintainer squash-merges, and the branch is deleted. If `main` moved and the pull request conflicts, update your branch from `main` and resolve it. `CHANGELOG.md` is the file most likely to conflict; keep both entries.

Small fixes (typos, a doc correction) can skip the issue and go straight to a pull request.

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

## Sourcing and licensing
We write our own code.

- **Ideas, techniques and platform knowledge** from other projects may be used freely, and are credited in [NOTICE](NOTICE). Say where in the PR description.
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

The plan these rules serve is [docs/roadmap.md](docs/roadmap.md).
