# Docs site (R8.5)

The Markdown files under `docs/` can be built into a static, offline-capable HTML site with [mdBook](https://github.com/rust-lang/mdBook) (pinned to `v0.5.4`).

> **Not deployed.** GitHub Pages is **not** enabled on this repository, and `.github/workflows/docs-deploy.yml` has **never been run**. CI only builds the site, verifies it offline, and uploads the output as a workflow artifact (`docs-site`).

## What is guaranteed

- **Every doc is accounted for.** `scripts/check-docs-site.mjs` walks all `*.md` files under `docs/` (except `docs/SUMMARY.md`) and fails if any file is neither listed in `docs/SUMMARY.md` nor explicitly listed with a reason in `ci/docs-site-exclude.json`. It also fails on stale exclusions, duplicate entries, or files listed in both places.
- **Non-Markdown files are accounted for too.** The same script fails on any non-`.md` file under `docs/` that no published doc links to and `ci/docs-site-assets.json` does not list with a reason, and on Markdown written as `.MD` or `.markdown`.
- **`docs/tools.md` stays generated and test-guarded.** The site builds directly from `docs/tools.md` without forking or copying it into the repository. `scripts/check-docs-site.mjs` also verifies that `tools.md` remains in `docs/SUMMARY.md` and that `tools.html` is rendered.
- **No external JS, CDNs, fonts, or analytics.** mdBook `v0.5.4` bundles fonts and search scripts locally (no remote Google Fonts), and `book.toml` sets `mathjax-support = false`. `scripts/check-docs-site.mjs --check-html` scans rendered HTML and CSS for external resource loads (`<script src>`, `<link href>`, `<img src>`, `<iframe src>`, CSS `@import`/`url(...)`, etc.) and common analytics/CDN references, and fails on any match.
- **Offline internal link and anchor checking.**
  - Source Markdown links and anchors are checked directly against `docs/` (and repo-relative `../` links are verified to exist in the repository).
  - During the site build (`scripts/build-docs-site.mjs`), repo-relative links that point outside `docs/` (such as `../bench/results.json` or `../CHANGELOG.md`) are rewritten in a temporary staging copy to `https://github.com/all3n2601/deskhand/{blob|tree}/main/<path>` so the built static site has no dangling `../` paths while `docs/*.md` stays valid for local and GitHub browsing. Plain `<a href="https://...">` links never fetch anything offline.
  - Rendered HTML files are then checked so every relative link, asset, and `#anchor` resolves to an existing file and rendered `id`/`name` inside the built site directory.

## Building and checking locally

No Node dependencies are required (Node 18 or later). Download the pinned `mdbook` v0.5.4 binary for your platform (checksums are pinned in `scripts/build-docs-site.mjs`), or install it from source with `cargo install mdbook --version 0.5.4 --locked`.

```sh
# 1. Check nav coverage and source Markdown links (no mdbook needed)
node scripts/check-docs-site.mjs

# 2. Build the site into dist/docs-site and run full HTML offline/link checks
node scripts/build-docs-site.mjs --mdbook /path/to/mdbook

# Optional: inspect the built site locally
open dist/docs-site/index.html
```

Running `mdbook build` directly at the repository root also works with `book.toml` (output goes to `dist/docs-site`), though it skips the staging rewrite for `../` repo links and the post-build HTML checker.

## Adding or excluding a doc

1. Add a new `docs/my-page.md` file.
2. Either add it to the right section of `docs/SUMMARY.md`, **or** add `{ "path": "my-page.md", "reason": "..." }` to `ci/docs-site-exclude.json`.
3. A published doc may still link to an excluded doc: the build drops that link (the label stays, followed by a plain-text pointer to the file in the repository), so nothing on the site links to it. Excluded docs are never copied into the site.
4. A non-Markdown file under `docs/` (image, data) is copied into the site as is, so it must either be linked from a published doc or be listed with a reason in `ci/docs-site-assets.json` (`*` matches within one path segment). Markdown must use the exact `.md` extension; `.MD` or `.markdown` files are rejected.
5. Run `node scripts/check-docs-site.mjs` (and `node --test scripts/test/docs-site.test.mjs`).

## CI job (`docs-site`)

`.github/workflows/ci.yml` includes a `docs-site` job that:

1. Downloads the pinned `mdbook` `v0.5.4` binary (`x86_64-unknown-linux-musl`) and verifies its SHA-256 checksum.
2. Runs `node scripts/build-docs-site.mjs --mdbook <path>` (nav check, source link check, staging build, offline asset check, and rendered HTML link/anchor check).
3. Uploads `dist/docs-site/` as the `docs-site` artifact (14-day retention).

`scripts/test/docs-site.test.mjs` runs automatically inside the existing `node-scripts` CI job on Node 18 and 22.

## How the owner can enable GitHub Pages later

The deployment workflow (`.github/workflows/docs-deploy.yml`) is intentionally separate from `ci.yml`, restricted to `workflow_dispatch`, and gated behind an explicit `confirm: deploy` input. It has **never been run** and requires **no repository secrets**.

To enable and deploy it later:

1. On GitHub, open **Settings → Pages**.
2. Under **Build and deployment → Source**, select **GitHub Actions**.
3. Open **Actions → docs-deploy → Run workflow**.
4. Select the branch (`main`), type `deploy` into the **confirm** input, and click **Run workflow**.
5. After the run succeeds, GitHub prints the Pages URL in the `deploy` job summary (typically `https://<owner>.github.io/<repo>/`).

To check the exact HTML that would be deployed before enabling Pages, download the `docs-site` artifact from any green CI run and open `index.html` locally.

Note: `book.toml` sets `edit-url-template` to `https://github.com/all3n2601/deskhand/edit/main/{path}`. If this repository is renamed or moved, update `git-repository-url`, `edit-url-template` in `book.toml`, and `REPO_URL` in `scripts/build-docs-site.mjs`.
