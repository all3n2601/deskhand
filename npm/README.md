# deskhand (npm launcher, unpublished scaffold)

**This package is not published.** It is a skeleton for `npx deskhand mcp`, kept here so the download-and-verify logic is reviewed and tested before anything ships. `package.json` is `"private": true`. See [docs/releasing.md](../docs/releasing.md) for what the owner must do to publish it.

- `lib/postinstall.js` downloads the release zip and its `.sha256` for this version from GitHub Releases, **verifies the SHA-256, and refuses on mismatch**, then unpacks the binary to `vendor/`.
- `bin/deskhand.js` runs that binary with your arguments (`DESKHAND_BIN` overrides which binary).
- No runtime dependencies; tests: `npm test` (Node 18+, no network).
- `server.json` is the MCP registry entry for this package.

Until it is published, build from source: see [docs/quickstart.md](../docs/quickstart.md).
