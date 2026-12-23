#!/usr/bin/env node
// Checks that every place that states deskhand's version states the same one.
//
//   node scripts/check-versions.mjs [--root DIR] [--tag vX.Y.Z]
//
// The workspace version is the version the crates share (they are released together, docs/versioning.md):
// `[workspace.package] version` in the root Cargo.toml when a crate inherits it with `version.workspace =
// true`, otherwise the crate's own `version`. Every workspace member must resolve to the same value, and so
// must the two browser extension manifests and the npm launcher (package.json, server.json and each of its
// packages, of which there must be at least one; an OCI package states its version as its image tag). With --tag, the tag must be `v` followed by that version (what the release workflow checks
// before it builds anything).
//
// Exit 0 when everything agrees, 1 on any mismatch or unreadable file, 2 on bad arguments.
// Reads files only; runs no build tooling. No dependencies (Node 18 or later).
import { readFileSync } from "node:fs";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";

// X.Y.Z with an optional pre-release (1.2.3-rc.1, 1.2.3-rc-1); no build metadata, nothing else. The same
// pattern as scripts/release-macos.sh and npm/lib/targets.js.
const VERSION = /^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/;

// The lines of one [section] of a TOML file (enough TOML for Cargo manifests: no inline tables spanning lines).
function section(text, name) {
  const out = [];
  let inside = false;
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.replace(/\s+#.*$/, "").trim();
    const header = line.match(/^\[([^\]]+)\]$/);
    if (header) { inside = header[1].trim() === name; continue; }
    if (inside && line) out.push(line);
  }
  return out;
}

function stringKey(lines, key) {
  for (const l of lines) {
    const m = l.match(new RegExp(`^${key.replace(".", "\\.")}\\s*=\\s*"([^"]*)"$`));
    if (m) return m[1];
  }
  return null;
}

function members(rootToml) {
  const ws = section(rootToml, "workspace").join(" ");
  const m = ws.match(/members\s*=\s*\[([^\]]*)\]/);
  if (!m) throw new Error("root Cargo.toml has no [workspace] members list");
  return [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]);
}

// The tag of an OCI image reference ("host[:port]/path/name:tag"), or null when there is none or it is a digest.
// The colon after the last slash is the tag's; one before it belongs to a registry port.
function ociTag(identifier) {
  if (typeof identifier !== "string" || identifier.includes("@")) return null;
  const name = identifier.slice(identifier.lastIndexOf("/") + 1);
  const i = name.lastIndexOf(":");
  return i < 0 ? null : name.slice(i + 1) || null;
}

/** Every version statement in the tree at `root`, as [{ where, version }], plus the workspace version and any
 * structural problem found on the way (a registry entry with no packages). */
export function collect(root) {
  const read = (p) => readFileSync(join(root, p), "utf8");
  const rootToml = read("Cargo.toml");
  const wsVersion = stringKey(section(rootToml, "workspace.package"), "version");
  const found = [];
  const problems = [];
  for (const m of members(rootToml)) {
    const pkg = section(read(join(m, "Cargo.toml")), "package");
    const own = stringKey(pkg, "version");
    const inherits = pkg.some((l) => /^version\.workspace\s*=\s*true$/.test(l) || /^version\s*=\s*\{\s*workspace\s*=\s*true\s*\}$/.test(l));
    if (inherits && wsVersion === null) throw new Error(`${m}/Cargo.toml inherits the workspace version, but the root Cargo.toml has no [workspace.package] version`);
    found.push({ where: `${m}/Cargo.toml`, version: inherits ? wsVersion : own });
  }
  for (const f of ["extension/manifest.chrome.json", "extension/manifest.firefox.json"]) {
    found.push({ where: f, version: JSON.parse(read(f)).version ?? null });
  }
  const pkg = JSON.parse(read("npm/package.json"));
  found.push({ where: "npm/package.json", version: pkg.version ?? null });
  const server = JSON.parse(read("npm/server.json"));
  found.push({ where: "npm/server.json", version: server.version ?? null });
  const packages = Array.isArray(server.packages) ? server.packages : [];
  if (packages.length === 0) problems.push("npm/server.json: no packages (expected at least the npm package, with its version)");
  // An OCI package has no version field of its own: the version is the tag in its identifier
  // (ghcr.io/owner/image:1.2.3), and a digest or a missing tag gives null, which is reported as "no version".
  packages.forEach((p, i) => found.push({ where: `npm/server.json packages[${i}]`, version: p?.registryType === "oci" ? ociTag(p.identifier) : p?.version ?? null }));
  return { workspace: wsVersion, found, problems };
}

/** The problems with `collect(root)`, and the version everything should say. */
export function check(root, tag = null) {
  const { workspace, found, problems } = collect(root);
  const crates = found.filter((f) => f.where.endsWith("Cargo.toml"));
  const expected = workspace ?? crates.find((c) => c.version !== null)?.version ?? null;
  if (expected === null) problems.push("no workspace version: neither [workspace.package] version nor a crate version was found");
  else if (!VERSION.test(expected)) problems.push(`the workspace version '${expected}' is not a plain version number`);
  for (const f of found) {
    if (f.version === null) problems.push(`${f.where}: no version`);
    else if (f.version !== expected) problems.push(`${f.where}: ${f.version} (expected ${expected})`);
  }
  if (tag !== null && tag !== `v${expected}`) problems.push(`tag ${tag} does not match the workspace version (expected v${expected})`);
  return { expected, found, problems };
}

function main(argv) {
  let root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
  let tag = null;
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--root" && argv[i + 1]) root = resolve(argv[++i]);
    else if (argv[i] === "--tag" && argv[i + 1]) tag = argv[++i];
    else { console.error("usage: node scripts/check-versions.mjs [--root DIR] [--tag vX.Y.Z]"); return 2; }
  }
  let result;
  try { result = check(root, tag); } catch (e) { console.error(`version check failed: ${e.message}`); return 1; }
  for (const f of result.found) console.log(`${f.version === result.expected ? "ok  " : "FAIL"} ${f.where}: ${f.version}`);
  if (tag !== null) console.log(`${tag === `v${result.expected}` ? "ok  " : "FAIL"} tag ${tag}`);
  if (result.problems.length) {
    console.error(`\nversions disagree (workspace version ${result.expected}):`);
    for (const p of result.problems) console.error(`  - ${p}`);
    return 1;
  }
  console.log(`\nall versions are ${result.expected}`);
  return 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exit(main(process.argv.slice(2)));
