# Pinned winget manifest schemas (1.6.0)

The three JSON schemas the generated winget manifests are checked against (`scripts/validate-packages.mjs`),
copied byte for byte from <https://github.com/microsoft/winget-cli> (MIT licence), path
`schemas/JSON/manifests/v1.6.0/`, at commit `3cd30920bb9b603bf350f92ec8578a9be9d68543`:

- `manifest.version.1.6.0.json`
- `manifest.installer.1.6.0.json`
- `manifest.defaultLocale.1.6.0.json`

`SHA256SUMS` holds their hashes; a test fails if a file changes. They are used only as test data. To move to a
newer manifest version, fetch the three files for it at a pinned commit, replace these, update `SHA256SUMS` and
the `ManifestVersion` in `packaging/winget/*.template` and in `scripts/gen-package-manifests.mjs`.
