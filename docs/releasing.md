# Releasing: signing and notarizing the macOS build

A signed, notarized build does three things an unsigned one cannot: macOS opens it without a warning, it can be downloaded by a browser, and the permissions a person grants it (Accessibility, Screen Recording) stay attached across updates, because they belong to a fixed signing identity instead of to one particular file.

## What you need (once)
1. **An Apple Developer Program membership.** You have one (team `Y95S4NY8AF`).
2. **A `Developer ID Application` certificate.** Your Mac currently has an `Apple Distribution` and an `Apple Development` certificate; neither works for software distributed outside the App Store. Only the account holder can create it: Xcode > Settings > Accounts > your team > Manage Certificates > **+** > *Developer ID Application*. Check with `security find-identity -v -p codesigning`; a line starting `Developer ID Application:` is what is needed.
3. **Notarization credentials.** In App Store Connect > Users and Access > Integrations, create an API key (role: Developer). Keep the `.p8` file, the key id and the issuer id.

## Releasing from your Mac
```sh
xcrun notarytool store-credentials deskhand-notary --key AuthKey_XXXX.p8 --key-id XXXX --issuer <issuer-id>   # once
DESKHAND_SIGN_IDENTITY="Developer ID Application: Your Name (Y95S4NY8AF)" \
DESKHAND_NOTARY_PROFILE=deskhand-notary \
scripts/release-macos.sh
```
`scripts/release-macos.sh` with no argument builds and signs; `build` and `sign` run the halves separately, which is what CI does. `package` zips the built binaries **without** signing them, after the same input checks as `sign`, as `dist/deskhand-<version>-macos-unsigned.zip` (the name keeps it from ever passing for the signed zip the npm launcher downloads). It builds arm64 and x86_64, joins them into one universal file, signs with the hardened runtime and a secure timestamp, zips, submits to Apple, waits for the verdict and writes `dist/deskhand-<version>-macos.zip` and its `.sha256`.

Without `DESKHAND_NOTARY_PROFILE` it signs but does not notarize. With `DESKHAND_SIGN_IDENTITY=-` it signs ad hoc, which only proves the script runs.

## Releasing from GitHub
Push a tag (`git tag v0.1.0 && git push origin v0.1.0`). `.github/workflows/release.yml` does the same on a macOS runner and attaches the zip to a **draft** release for you to read before publishing. Add these repository secrets first (Settings > Secrets and variables > Actions):

| secret | what |
|---|---|
| `MACOS_CERT_P12_BASE64` | the Developer ID Application certificate with its private key, exported from Keychain Access as `.p12`, then `base64 -i cert.p12` |
| `MACOS_CERT_PASSWORD` | the password you gave that `.p12` |
| `MACOS_SIGN_IDENTITY` | `Developer ID Application: Your Name (Y95S4NY8AF)` |
| `APPLE_API_KEY_P8_BASE64` | `base64 -i AuthKey_XXXX.p8` |
| `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID` | from App Store Connect |

What the workflow does is decided first by its **plan** job, from whether each secret is set (it never sees their values):

| run | secrets | plan | what happens |
|---|---|---|---|
| Actions > release > *Run workflow*, **dry run** ticked (the default) | any number, 0 to 6 | `dry-run` | builds the universal binary and packages `deskhand-<version>-macos-unsigned.zip` as a workflow artifact (`deskhand-macos-unsigned`, kept 7 days), then stops: no signing, no release. Safe to run from any branch at any time. |
| a pushed `v*` tag | all six | `signed` | builds, signs, notarizes and attaches the signed zip to a **draft** release |
| a pushed `v*` tag | none | `unsigned-draft` | builds and attaches the **unsigned** zip to a **draft prerelease** titled `vX.Y.Z (UNSIGNED, not for distribution)`, so the tag never fails halfway. Do not publish it as the release. |
| *Run workflow* with dry run **unticked** | all six | `signed` | builds and signs (a signing test; on a tag ref it also makes the signed draft) |
| *Run workflow* with dry run **unticked** | none | `signed` | builds, then the sign job stops at its secrets check and the run fails, as before, instead of making an unsigned build |
| a pushed `v*` tag, or *Run workflow* with dry run **unticked** | 1 to 5 of the six | fails | the plan job fails and names the missing secrets; nothing is built or signed |

Before compiling, the build job runs `node scripts/check-versions.mjs` (every crate, both extension manifests, `npm/package.json` and `npm/server.json` must state the same version) and, on a tag, holds the tag to `v<that version>`: a mislabelled release stops there.

The workflow keeps the jobs apart so that each holds only what it needs. **build** compiles (build scripts and dependency code run there) and has no secrets. **sign** holds the certificate and the notarization key, runs no build tooling, and deletes the temporary keychain at the end. **publish** may write to the repository and has no signing secrets. The two jobs for the unsigned path have no secrets either: **package-unsigned** runs `scripts/release-macos.sh package` on the build's output (no build tooling), and **publish-unsigned** may write to the repository only to create that draft prerelease. **plan** has no checkout and an empty token. Runs for one ref are queued, never cancelled halfway. Actions are pinned to full commit SHAs. (A security review of the first version found the build and the key in the same job.) What the build job hands over is treated as data: the sign step takes the version from the checked-out `Cargo.toml` and holds it to a strict pattern, refuses anything but the two expected binaries as plain Mach-O files (no extra files, no symlinks, no scripts), and deletes any stale zip before it makes its own. One thing no pipeline can remove: the signature says "built by this workflow from this tag", so the source and its dependencies are still what you are trusting. Keep `Cargo.lock` reviewed and the build `--locked` (it is).

## How to cut a release
1. **Dry run** (anyone, any time): Actions > release > *Run workflow* on the branch, dry run ticked. It must end green with a `deskhand-macos-unsigned` artifact; the run summary shows the plan, the zip's SHA-256 and the architectures (`x86_64 arm64`).
2. **Release commit** on `main`, as in [versioning.md](versioning.md): `chore(release): X.Y.Z` sets the version in every crate, both extension manifests (`extension/manifest.*.json`), `npm/package.json` and `npm/server.json` (both fields), and moves the `[Unreleased]` changelog entries under `## [X.Y.Z] - date`. `node scripts/check-versions.mjs` must pass; CI runs it too (`package-extension` job). `node scripts/check-extension-store.mjs` (also in that job) guards the store-submission facts: description length, icons, required manifest keys, the listing drafts' text, and the listing graphics.
3. **Secrets** (the person, once): the six repository secrets above, from the Developer ID certificate and the App Store Connect key. Without them step 4 makes an unsigned draft prerelease instead.
4. **Tag** (the person): `git tag vX.Y.Z && git push origin vX.Y.Z` on the release commit. Tag only a commit that is on `main` and whose CI is green: the tag push runs CI again (tests and clippy) beside the release workflow, but the release workflow does not wait for it, so a tag on an untested commit can still build a release from it.
5. **Read the draft** (the person): download the zip, check its `.sha256`, run `deskhand doctor`, and only then publish the draft by hand. The workflow never publishes anything that is not a draft.
6. Optional, later: the npm launcher and the registry entry (below), which need the published signed release.

**Still needs the person, and cannot be done by CI or an agent:** the `Developer ID Application` certificate (account holder, in Xcode) and the App Store Connect API key; adding the six secrets; pushing the tag; publishing the draft release; and, for npm, removing `"private": true`, `npm login` and `npm publish`. A tag pushed before the secrets exist gets an unsigned draft prerelease: delete it, add the secrets, then run the workflow on the tag with dry run unticked (or delete and push the tag again).

## What was and was not tested
- The script was run here with the `Apple Development` certificate and `DESKHAND_UNIVERSAL=0`: it builds, signs with the hardened runtime (`flags=0x10000(runtime)`), timestamps, reports the team id, zips, and the signed binary runs (`doctor` passes).
- `scripts/release-macos.sh package` and `sign` with an ad-hoc identity were run here on a single-architecture build: both refuse an extra file in `dist/stage`, `package` refuses a symlinked binary and a missing stage, and each removes the other's stale zip.
- The workflow's **dry run** was run on GitHub (22 Dec 2026, run 51002878109, 6 minutes): plan `dry-run`, the version check, the **universal** build (`x86_64 arm64` for both binaries, the first time that build ran anywhere) and the unsigned package; sign and both publish jobs were skipped. The downloaded zip matched its `.sha256` and holds only the two binaries, each with just the linker's ad-hoc signature.
- **Not tested:** notarization, the sign and publish jobs on GitHub, the unsigned-draft path (it needs a pushed tag), and anything with a `Developer ID Application` certificate, because none exists yet.
- A bare command-line binary cannot have a notarization ticket stapled to it; Gatekeeper checks Apple's servers instead. Shipping a `.pkg` or `.dmg` would allow stapling and is a later option.
- **Windows** needs its own certificate (an EV or Azure Trusted Signing identity). That is a separate purchase and is not set up.

## npm launcher and MCP registry entry (unpublished scaffolds)
`npm/` holds a skeleton for `npx deskhand mcp` and `npm/server.json` an entry for the MCP registry. **Neither is published, and nothing in this repository publishes them.** `npm/package.json` is marked `"private": true` so `npm publish` refuses until the owner removes that on purpose.

How the launcher works: `npm install` runs `lib/postinstall.js`, which downloads `deskhand-<version>-macos.zip` and its `.sha256` from the GitHub release `v<version>` of this repository (the only host it will use, over HTTPS), compares the SHA-256, and **refuses to install on any mismatch** (also for a missing, empty or mislabelled checksum). Only then does it unpack the binary into `vendor/macos/deskhand`. `bin/deskhand.js` finds that binary and runs it with the same arguments, stdio and exit code; `DESKHAND_BIN` points it at a binary you built yourself. Only macOS has a signed release today: other platforms get a message that says to build from source. The tests (`cd npm && npm test`, Node 18 or later, no dependencies, no network) simulate the download with in-memory files.

What the owner must do before it can be used:
1. Cut a signed release (above) so a `deskhand-<version>-macos.zip` and `.sha256` exist at `v<version>`; set the same version in `npm/package.json` and `npm/server.json` (`packages[0].version` too).
2. Reserve the name: `deskhand` may already be taken on npm. If it is, use a scoped name and change `name`, `mcpName` and `identifier` together.
3. Remove `"private": true`, sign in with `npm login`, and `npm publish` from `npm/`.
4. Publish the registry entry from `npm/` with `mcp-publisher login github` then `mcp-publisher publish`. The registry checks that the published npm package's `mcpName` equals `server.json`'s `name` (`io.github.all3n2601/deskhand`, which GitHub login for that account can prove).
5. Not done at all: Homebrew tap, winget, a Docker image for a headless desktop (roadmap R8.2, R8.3). A Linux or Windows release has to exist first for the launcher to fetch.
