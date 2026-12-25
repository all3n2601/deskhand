# Package validation (R8.2, R8.3)

The Homebrew formula, the winget manifests and the npm launcher are prepared but **not published**. This page says
how they are checked anyway, by what, and what that does not prove. Nothing here publishes, submits, tags or pushes;
no job has a secret.

```sh
node scripts/validate-packages.mjs              # gen, schema, npm: needs node and ruby only
node scripts/validate-packages.mjs --only npm
node scripts/validate-packages.mjs --all        # also brew and winget (fails if a tool is missing)
node scripts/validate-packages.mjs --all --skip-missing   # a missing tool becomes a loud SKIP
```

The input is `scripts/test/fixtures/dry-run-checksums/`: the file names a release dry run produces, with made-up
hashes. The generated formula and manifests start with a line saying they are generated from unsigned files and are
not for publishing. Add `--checksums DIR` to use the `.sha256` files of a real dry run or release instead.

## What each step does

| Step | Needs | What it proves | What it does not prove |
|---|---|---|---|
| `gen` | node, ruby | The generator runs on the file names a release makes; the formula parses as Ruby; the three YAML files parse and carry the keys the generator requires | That Homebrew or winget accept them |
| `schema` | node, ruby | The three winget files satisfy Microsoft's published **1.6.0** `version`, `installer` and `defaultLocale` JSON schemas, pinned in `packaging/winget/schemas/` (hash-checked), and have no key the schema does not list | That `winget validate` agrees: it is a different program (see below) |
| `npm` | node, npm | `npm pack` holds exactly `package.json`, `README.md`, `bin/`, `lib/` (no tests); the tarball installs into a throwaway prefix, npm links `deskhand`, the postinstall runs (download skipped); the installed launcher exits 127 with the fix when no binary is there (on macOS: the missing file and `npm rebuild deskhand`; on Linux and Windows, where no release binary exists yet, the "no prebuilt deskhand" text), passes `--version`, arguments, exit codes (0, 7), stdin and stdout through to the binary it finds, and exits 126 for a `DESKHAND_BIN` that does not exist | That the real download, SHA-256 check and unzip work (they need a published release), or that a registry install behaves like a tarball install |
| `brew` (opt-in) | Homebrew | In a throwaway local tap: `brew style` is clean and `brew audit --strict --formula` passes, offline | `brew audit --online` (URL answers, checksum matches, repository notable), `brew install`, `brew test` |
| `winget` (opt-in) | `winget.exe` | `winget validate --manifest` accepts the generated folder | `winget install --manifest`, the winget-pkgs validation bot |
| `brew-install` (opt-in, CI) | Homebrew, a real macOS zip from `scripts/release-macos.sh` in `--checksums` | The formula generated from that build's `.sha256`, with only its URL pointed at the build (`file://`), installs with `brew install` from a throwaway tap; both binaries land in the prefix; `brew test` passes; the installed `deskhand recipe list` runs; `brew uninstall` removes it; the same formula with a wrong `sha256` is refused with a checksum mismatch | The real download URL, a signed and notarized zip (Gatekeeper is not involved in a `file://` install), the universal binary (CI builds the runner's architecture only), the `on_linux` leg |
| `winget-install` (opt-in, CI) | `winget.exe`, administrator rights, a real Windows zip from `scripts/release-unsigned.sh` in `--checksums` | The manifest generated from that build's `.sha256`, with only `InstallerUrl` pointed at a file server on 127.0.0.1, installs with `winget install --manifest` (LocalManifestFiles enabled for the run, disabled again if it was off); the portable command alias `deskhand` exists and `deskhand recipe list` runs; the package is uninstalled with `winget uninstall --manifest` (or `--name`), and **if winget finds nothing to uninstall, it is removed by hand** (the alias, the `Packages\<id>_*` folder and the HKCU uninstall entry) with a warning saying so; the same manifest with a wrong `InstallerSha256` is refused for the hash (winget's code `0x8A150011`) | An HTTPS download from GitHub, SmartScreen on a signed `.exe`, a fresh terminal's `PATH`, the winget-pkgs bot |

## CI

Three read-only jobs in `.github/workflows/ci.yml` (they run on every pull request, never in `release.yml`):

- **package-npm**: Ubuntu (Node 18 and 22), macOS and Windows (Node 22), each with the npm the runner ships (10.x), plus an Ubuntu leg with npm pinned to 11.20.0 (the install-scripts block, below): `--only npm`.
- **package-brew**: `macos-latest`: `--only brew`. It makes the tap with `brew tap-new --no-git deskhand-ci/validate`
  (no git repository, so it cannot be pushed), copies the generated `deskhand.rb` in, runs `brew trust --formula` on
  it (current Homebrew refuses to load a formula from a tap it was not told to trust; the trust list is a file under
  `$XDG_CONFIG_HOME`, which the script points into its temp folder, so `~/.homebrew/trust.json` is never written),
  runs `brew style` and `brew audit --strict --formula`, and removes the tap. It installs no package. **On your own machine** the step is not sandboxed: `brew tap-new` creates the tap inside the real Homebrew prefix (removed at the end, and the script refuses to touch a tap of that name it did not make), and `brew style` may install rubocop gems into Homebrew's vendor folder, which stay; only the trust list is kept in a temp folder. Prefer CI for this step. The script refuses to touch a tap of
  that name it did not make (a marker file inside it says so).
- **package-winget**: `windows-latest`: `--only gen,schema,winget`. The runner has `winget.exe` (v1.11.510 on the first run) and `winget validate --manifest` accepts the generated folder; the step **fails** if a future image lacks winget, it does not skip. A copy of the manifest without `InstallerUrl` and `InstallerSha256` must be refused by `winget validate` too (a mutation check, so a green result means the validator looked). The pinned-schema check runs in the same job and in the `node-scripts` job's tests.

- **package-brew-install**: `macos-latest`: `scripts/release-macos.sh build` (with `DESKHAND_UNIVERSAL=0`) and `package`, then `--only brew-install --checksums dist`. It **installs** the package in the runner's Homebrew and uninstalls it.
- First CI run (25 Dec 2026): the install from the local manifest over `http://127.0.0.1` worked (hash verified, archive extracted, alias added, `recipe list` ran), but `winget list --id all3n2601.deskhand --exact` and `winget uninstall --id ... --exact` answered `0x8A150014` (no installed package found): a package installed from a local manifest has no source to correlate its id with. The step now uninstalls by manifest or name and says in the log which way it was removed.
- **package-winget-build**, **package-winget-zip**, **package-winget-install**: the Windows zip made the way a release makes it (`scripts/release-unsigned.sh windows build` on Windows, `package` on Linux), then `--only winget-install --checksums dist` on `windows-latest`. It **installs** the package for the runner's user and uninstalls it.

The Linux leg of the formula (`on_linux`) is not audited: the job runs on macOS only.

## The schema check: a second opinion, and the fallback

`scripts/lib/json-schema.mjs` is a small draft-07 checker that knows the keywords the three pinned schemas use
(`type`, `enum`, `const`, `not`, `oneOf`, `$ref`, `properties`, `required`, `items`, the length, size and pattern
keywords, `uniqueItems`) and **throws on any other keyword**, so a schema it cannot judge fails instead of passing.
On top of the schemas it rejects unknown keys in an object that declares its keys (winget does; the schemas alone
would not). The tests in `scripts/test/validate-packages.test.mjs` break a generated manifest twelve ways (bad hash,
bad URL, unknown type, misspelt key, missing keys, over-long text, wrong shapes) and need each to be reported. The
schemas are Microsoft's, MIT licensed, copied byte for byte from `microsoft/winget-cli` at the commit named in
`packaging/winget/schemas/README.md`; `SHA256SUMS` makes an edit fail a test. `.gitattributes` marks them `-text`
so a Windows checkout does not change the bytes.

`winget validate` applies rules of its own that a JSON schema does not express. On a machine without winget (a
Mac, Linux, an image without it) only the schema check runs and those rules are **not** checked; the schema check
is a different program from `winget validate` and passing it is not the same as passing it.

## What the offline audit can and cannot see

After the audit passes, the job audits seven deliberately broken copies of the formula and requires six of them to
be **refused** (exit 1): no `desc`, a description that starts with an article and ends with a full stop, a plain
`http://` download URL, a too-short `sha256`, no `test do` block, a class name that does not match the file. The
seventh, a formula with **no `license` line, is not refused** by `brew audit --strict` in a third-party tap (observed on CI, Homebrew 7.0.21):
that check is a core-tap one. The generator's own `--check` (step `gen`) is what holds the license line, and
`brew audit --online` / the core rules are the owner's run on the real tap.

## Audit checks that cannot apply to an unpublished formula

`brew audit --strict` is run **offline and without `--new`**: nothing is filtered or skipped by the script, and a
failure of `brew style` or `brew audit` fails the job with Homebrew's own output in the log. The checks that need a
published project are the ones behind `--online` and `--new` (the download URL answers, the SHA-256 matches the file,
the GitHub repository is old and notable enough for core, the version is not already in a tap); they would fail on
the fixture's made-up hashes and non-existent URLs. They are left to the owner on the signed release
(`brew audit --strict --online all3n2601/deskhand/deskhand`, [releasing.md](releasing.md)). `--online` can be
passed to the script for that run.

## npm 11 and install scripts

Found while building the check: npm 11.20 (current at the time of writing) **blocks a dependency's install scripts by
default**; a project must list the package under `allowScripts` in its `package.json`. The launcher gets its binary
in a `postinstall` script, so on such an npm:

- installing the tarball without an approval skips the postinstall (npm warns "install scripts not yet covered by
  allowScripts"), and the installed `deskhand` then prints the "no deskhand binary" text and exits 127;
- the launcher's own advice, `npm rebuild deskhand`, does not run it either unless the package is approved;
- `--allow-scripts` is refused for a project-scoped install (`EALLOWSCRIPTS`) and works for `npm install -g` and
  `npx`/`npm exec`. A package installed from a tarball is approved by its `file:` spec, not by name; a registry
  package by name (`deskhand` or `deskhand@0.0.1`).

The check therefore writes the approval into the throwaway prefix's `package.json` (older npm ignores the field).
What this means for `npx deskhand mcp` once the package is published is **not tested** (no registry copy exists):
see the manual checks in [manual-tests.md](manual-tests.md). A launcher that downloads the binary on its first run
instead of in `postinstall` would not depend on this; that is a design decision for the owner, not made here.

## The MCP registry entry (R8.3)

`npm/server.json` is checked with the official registry's **own validation code**, not a copy of its schema:

```sh
node scripts/validate-mcp-registry.mjs                        # schema, semantic rules, write preflight, package field checks
node scripts/validate-mcp-registry.mjs --online --mutations   # plus the publish-time lookups and five broken copies
```

The script clones `modelcontextprotocol/registry` at a pinned tag and commit (`REGISTRY_TAG`, `REGISTRY_COMMIT` in the
script; a moved tag is refused), copies `packaging/mcp-registry/validate.go` into that checkout (Go's `internal`
packages can only be used from inside their module) and runs, in the order the registry's publish path runs them:
`validators.ValidateSubmission` with `ValidationAll` (JSON schema, schema version, semantic rules, submission limits;
what `mcp-publisher validate` asks the live registry to run), `validators.ValidateWriteRequest` with outbound checks
off (the write-time preflight), and `validators.ValidatePackage` for each package. Without `--online` the package
check runs with an already-cancelled context: every field rule before the lookup is applied for real and the lookup
fails at once ("not looked up"). With `--online` it does the registry's anonymous lookups (npm metadata, the OCI
image's labels on ghcr.io). Nothing is sent to the registry and nothing is published; `mcp-publisher validate` is
**not** used because it posts the file to the live registry.

A failed lookup is printed as `LOOKUP` with a warning annotation and does not fail the run: an unpublished package
always fails it. A rule the entry breaks whatever is published fails the run. `--mutations` then requires five broken
copies (an OCI package with `registryBaseUrl`, an OCI package with `version`, an npm package with another registry's
base URL, an npm package without a version, a name outside the `namespace/name` form) to be **refused**, so a green run
means the validator looked. CI runs `--online --mutations` in the `mcp-registry` job.

What it found on its first run (25 Dec 2026, registry v1.8.42):

- **The registry refused the entry.** The OCI package had `registryBaseUrl: "https://ghcr.io"`, which the registry
  rejects for OCI packages ("use canonical reference in 'identifier' instead"); the published JSON schema allows it,
  which is why the earlier schema-only check passed. Removed; `npm/test/server-json.test.js` now requires it absent.
- **The npm name `deskhand` belongs to someone else.** `--online` reports `NPM package 'deskhand' exists, but version
  '0.0.1' was not found`: the name is published by another maintainer, whose `mcpName` is
  `io.github.duncanbottrill/deskhand`. The ownership check of `packages[0]` cannot pass until the launcher is
  published under a name the owner controls (for example a scoped `@all3n2601/deskhand`); that is the owner's choice
  and is not made here ([releasing.md](releasing.md#npm-launcher-and-mcp-registry-entry-unpublished-scaffolds)).
- **The OCI lookup** answers "private or requires authentication": ghcr.io answers an image that does not exist that
  way. Expected until the owner pushes the image and makes it public.

What it does not prove: that the live registry at the time of publishing runs the same code as the pinned commit (bump
the pin when the registry changes), the GitHub login that proves the `io.github.all3n2601` namespace, and the label
on an image that nobody has pushed (`npm/test/server-json.test.js` checks the Dockerfile's label text instead).

## Still needs the owner

A signed release, a real tap, a winget-pkgs pull request and a real install on a clean machine: the list is in
[manual-tests.md](manual-tests.md#package-validation-r82-r83-checks-that-ran-in-ci-and-what-still-needs-the-owner)
and the publishing steps are in [releasing.md](releasing.md).
