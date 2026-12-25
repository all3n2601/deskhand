#!/usr/bin/env node
// Checks npm/server.json with the official MCP registry's own validation code (roadmap R8.3). Publishes nothing, logs
// in nowhere, and does not send server.json to the registry (`mcp-publisher validate` would: it posts the file to
// the live registry's /v0/validate endpoint).
//
//   node scripts/validate-mcp-registry.mjs [--online] [--mutations] [--server FILE] [--registry-dir DIR]
//
// It clones github.com/modelcontextprotocol/registry at REGISTRY_COMMIT (a shallow clone of REGISTRY_TAG, refused if
// the tag no longer points at that commit), copies packaging/mcp-registry/validate.go into it and runs it with `go run`
// (Go's `internal` packages can only be imported from inside their module). See that file for what it runs.
//
//   --online        also do the lookups the registry does at publish time: npm's metadata for the npm package and the
//                   OCI image's labels on ghcr.io (anonymous reads). A failed lookup is a warning, not a failure: it is
//                   what an unpublished package looks like (docs/packaging-validation.md says what each one means).
//   --mutations     then check that the validator refuses five broken copies of the entry, so a green run means it
//                   looked (each copy must exit 1).
//   --server FILE   the server.json to check (default npm/server.json).
//   --registry-dir  use (or create) this checkout instead of a temporary one; it must be at REGISTRY_COMMIT.
//
// Needs git and Go (any Go that can fetch the toolchain the registry's go.mod asks for: GOTOOLCHAIN=auto, the
// default) and the network for the clone and Go modules. Exit 0 if the entry passes (and every mutation was refused),
// 1 if not, 2 on bad arguments or a missing tool.
import { mkdtempSync, rmSync, existsSync, mkdirSync, copyFileSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
export const REGISTRY_REPO = "https://github.com/modelcontextprotocol/registry.git";
export const REGISTRY_TAG = "v1.8.42";
export const REGISTRY_COMMIT = "6f599ea7455aa7c86fdb1a6c8e63a1702722238e";
const HARNESS = join(ROOT, "packaging/mcp-registry/validate.go");

/**
 * Broken copies of a server.json that the registry must refuse: [name, mutate(server) -> void]. Each breaks one
 * rule the registry enforces and that the current entry follows.
 */
export const MUTATIONS = [
  ["an OCI package with registryBaseUrl", (s) => { oci(s).registryBaseUrl = "https://ghcr.io"; }],
  ["an OCI package with a version field", (s) => { oci(s).version = s.version; }],
  ["an npm package with another registry's base URL", (s) => { npm(s).registryBaseUrl = "https://pypi.org"; }],
  ["an npm package without a version", (s) => { delete npm(s).version; }],
  ["a name outside the reverse-DNS namespace form", (s) => { s.name = "deskhand"; }],
];

function oci(s) {
  const p = s.packages.find((x) => x.registryType === "oci");
  if (!p) throw new Error("server.json has no oci package to break");
  return p;
}
function npm(s) {
  const p = s.packages.find((x) => x.registryType === "npm");
  if (!p) throw new Error("server.json has no npm package to break");
  return p;
}

function sh(cmd, args, opts = {}) {
  const r = spawnSync(cmd, args, { encoding: "utf8", stdio: opts.capture ? "pipe" : "inherit", ...opts });
  if (r.error) throw r.error;
  return r;
}

function parseArgs(argv) {
  const o = { online: false, mutations: false, server: join(ROOT, "npm/server.json"), registryDir: null };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--online") o.online = true;
    else if (a === "--mutations") o.mutations = true;
    else if (a === "--server" && argv[i + 1]) o.server = resolve(argv[++i]);
    else if (a === "--registry-dir" && argv[i + 1]) o.registryDir = resolve(argv[++i]);
    else return null;
  }
  return o;
}

/** Clones the registry at the pinned commit into `dir` (or checks an existing clone) and puts the harness in. */
function prepare(dir) {
  if (!existsSync(join(dir, "go.mod"))) {
    const r = sh("git", ["-c", "advice.detachedHead=false", "clone", "--quiet", "--depth", "1", "--branch", REGISTRY_TAG, REGISTRY_REPO, dir]);
    if (r.status !== 0) throw new Error(`git clone of ${REGISTRY_REPO} at ${REGISTRY_TAG} failed`);
  }
  const head = sh("git", ["-C", dir, "rev-parse", "HEAD"], { capture: true }).stdout.trim();
  if (head !== REGISTRY_COMMIT) throw new Error(`${dir} is at ${head}, not the pinned ${REGISTRY_COMMIT} (${REGISTRY_TAG})`);
  mkdirSync(join(dir, "cmd/deskhand-validate"), { recursive: true });
  copyFileSync(HARNESS, join(dir, "cmd/deskhand-validate/main.go"));
  // build once; each run below is then quick
  const b = sh("go", ["build", "-o", join(dir, "deskhand-validate"), "./cmd/deskhand-validate"], { cwd: dir });
  if (b.status !== 0) throw new Error("building the validator failed");
  return join(dir, "deskhand-validate");
}

function main(argv) {
  const o = parseArgs(argv);
  if (!o) {
    console.error("usage: node scripts/validate-mcp-registry.mjs [--online] [--mutations] [--server FILE] [--registry-dir DIR]");
    return 2;
  }
  for (const tool of ["git", "go"]) {
    if (sh(tool, ["version"], { capture: true }).status !== 0) {
      console.error(`${tool} is needed`);
      return 2;
    }
  }
  const tmp = mkdtempSync(join(tmpdir(), "deskhand-mcp-registry-"));
  try {
    const bin = prepare(o.registryDir ?? join(tmp, "registry"));
    console.log(`== ${o.server} with the registry's validators at ${REGISTRY_TAG} (${REGISTRY_COMMIT.slice(0, 12)})${o.online ? ", with lookups" : ""}`);
    const main = sh(bin, [...(o.online ? ["--online"] : []), o.server]);
    let ok = main.status === 0;
    if (o.mutations) {
      const base = JSON.parse(readFileSync(o.server, "utf8"));
      for (const [name, mutate] of MUTATIONS) {
        const copy = structuredClone(base);
        mutate(copy);
        const f = join(tmp, "server.mutated.json");
        writeFileSync(f, JSON.stringify(copy, null, 2));
        const r = sh(bin, [f], { capture: true });
        if (r.status === 1) {
          const why = r.stdout.split("\n").find((l) => l.startsWith("FAIL")) ?? "";
          console.log(`ok    refused: ${name}\n        ${why}`);
        } else {
          console.log(`FAIL  not refused (exit ${r.status}): ${name}\n${r.stdout}${r.stderr}`);
          ok = false;
        }
      }
    }
    return ok ? 0 : 1;
  } catch (e) {
    console.error(`error: ${e.message}`);
    return 1;
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exit(main(process.argv.slice(2)));
