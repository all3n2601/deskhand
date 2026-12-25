// Tests for scripts/validate-mcp-registry.mjs that need no network and no Go:  node --test scripts/test/*.test.mjs
// The script itself (a clone of the registry, `go build`, the lookups) runs in CI's mcp-registry job.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { MUTATIONS, REGISTRY_COMMIT, REGISTRY_TAG } from "../validate-mcp-registry.mjs";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const server = JSON.parse(readFileSync(join(repoRoot, "npm/server.json"), "utf8"));

test("the registry is pinned to a tag and a full commit", () => {
  assert.match(REGISTRY_TAG, /^v[0-9]+\.[0-9]+\.[0-9]+$/);
  assert.match(REGISTRY_COMMIT, /^[0-9a-f]{40}$/);
});

test("every mutation applies to the real server.json and changes it", () => {
  assert.ok(MUTATIONS.length >= 5);
  for (const [name, mutate] of MUTATIONS) {
    const copy = structuredClone(server);
    mutate(copy);
    assert.notDeepEqual(copy, server, `${name} changed nothing`);
  }
});

test("the harness is the file the script copies, and it is a Go main package", () => {
  const go = readFileSync(join(repoRoot, "packaging/mcp-registry/validate.go"), "utf8");
  assert.match(go, /^package main$/m);
  assert.match(go, /validators\.ValidateSubmission\(/);
  assert.match(go, /validators\.ValidateWriteRequest\(/);
  assert.match(go, /validators\.ValidatePackage\(/);
});
