// Tests for scripts/check-versions.mjs:  node --test scripts/test/*.test.mjs
// Each test writes a small fake repository to a temporary directory; the real tree is checked once at the end.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import { check } from "../check-versions.mjs";

const script = resolve(dirname(fileURLToPath(import.meta.url)), "../check-versions.mjs");
const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

function fakeRepo({ ws = null, crates = { "crates/a": '"1.2.3"', "crates/b": '"1.2.3"' }, chrome = "1.2.3", firefox = "1.2.3", npm = "1.2.3", server = "1.2.3", serverPkg = "1.2.3" } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "dh-versions-"));
  const write = (p, s) => { mkdirSync(dirname(join(dir, p)), { recursive: true }); writeFileSync(join(dir, p), s); };
  const list = Object.keys(crates).map((c) => `  "${c}",`).join("\n");
  write("Cargo.toml", `[workspace]\nresolver = "2"\nmembers = [\n${list}\n]\n${ws ? `\n[workspace.package]\nversion = "${ws}"\n` : ""}\n[profile.release]\nlto = "thin"\n`);
  for (const [c, v] of Object.entries(crates)) {
    const line = v === "inherit" ? "version.workspace = true" : `version = ${v}`;
    write(`${c}/Cargo.toml`, `[package]\nname = "${c.split("/").pop()}"\n${line}\nedition = "2021"\n\n[dependencies]\nserde = { version = "9.9.9" }\n`);
  }
  write("extension/manifest.chrome.json", JSON.stringify({ manifest_version: 3, version: chrome }));
  write("extension/manifest.firefox.json", JSON.stringify({ manifest_version: 3, version: firefox }));
  write("npm/package.json", JSON.stringify({ name: "x", version: npm }));
  write("npm/server.json", JSON.stringify({ name: "x", version: server, packages: [{ identifier: "x", version: serverPkg }] }));
  return dir;
}

const withRepo = (opts, fn) => { const dir = fakeRepo(opts); try { return fn(dir); } finally { rmSync(dir, { recursive: true, force: true }); } };

test("everything at one version passes, and dependency versions are not mistaken for the crate's", () => {
  withRepo({}, (dir) => {
    const r = check(dir);
    assert.equal(r.expected, "1.2.3");
    assert.deepEqual(r.problems, []);
    assert.equal(r.found.length, 2 + 2 + 3);
  });
});

test("an extension manifest at another version fails and names the file", () => {
  withRepo({ chrome: "0.1.0" }, (dir) => {
    const r = check(dir);
    assert.deepEqual(r.problems, ["extension/manifest.chrome.json: 0.1.0 (expected 1.2.3)"]);
  });
});

test("the firefox manifest, the npm package and the registry entry are each checked", () => {
  withRepo({ firefox: "1.2.4" }, (dir) => assert.match(check(dir).problems.join("\n"), /manifest\.firefox\.json: 1\.2\.4/));
  withRepo({ npm: "1.2.4" }, (dir) => assert.match(check(dir).problems.join("\n"), /npm\/package\.json: 1\.2\.4/));
  withRepo({ server: "1.2.4" }, (dir) => assert.match(check(dir).problems.join("\n"), /npm\/server\.json: 1\.2\.4/));
  withRepo({ serverPkg: "1.2.4" }, (dir) => assert.match(check(dir).problems.join("\n"), /packages\[0\]: 1\.2\.4/));
});

test("crates that disagree with each other fail", () => {
  withRepo({ crates: { "crates/a": '"1.2.3"', "crates/b": '"1.3.0"' } }, (dir) => {
    assert.deepEqual(check(dir).problems, ["crates/b/Cargo.toml: 1.3.0 (expected 1.2.3)"]);
  });
});

test("[workspace.package] version is the reference when crates inherit it", () => {
  withRepo({ ws: "1.2.3", crates: { "crates/a": "inherit", "crates/b": "inherit" } }, (dir) => assert.deepEqual(check(dir).problems, []));
  withRepo({ ws: "2.0.0", crates: { "crates/a": "inherit", "crates/b": '"1.2.3"' } }, (dir) => {
    const p = check(dir).problems;
    assert.ok(p.includes("crates/b/Cargo.toml: 1.2.3 (expected 2.0.0)"), p.join("\n"));
    assert.ok(p.includes("extension/manifest.chrome.json: 1.2.3 (expected 2.0.0)"), p.join("\n"));
  });
});

test("a crate that inherits a workspace version that does not exist is an error", () => {
  withRepo({ crates: { "crates/a": "inherit" } }, (dir) => assert.throws(() => check(dir), /no \[workspace\.package\] version/));
});

test("a version that is not a plain version number fails", () => {
  withRepo({ crates: { "crates/a": '"1.2.3; rm -rf /"' }, chrome: "1.2.3; rm -rf /", firefox: "1.2.3; rm -rf /", npm: "1.2.3; rm -rf /", server: "1.2.3; rm -rf /", serverPkg: "1.2.3; rm -rf /" }, (dir) => {
    assert.match(check(dir).problems.join("\n"), /not a plain version number/);
  });
});

test("--tag must be v plus the workspace version", () => {
  withRepo({}, (dir) => {
    assert.deepEqual(check(dir, "v1.2.3").problems, []);
    assert.deepEqual(check(dir, "v1.2.4").problems, ["tag v1.2.4 does not match the workspace version (expected v1.2.3)"]);
    assert.equal(check(dir, "1.2.3").problems.length, 1);
  });
});

test("the command line exits 0 when versions agree, 1 when they do not, 2 on bad arguments", () => {
  withRepo({}, (dir) => {
    assert.equal(spawnSync(process.execPath, [script, "--root", dir]).status, 0);
    assert.equal(spawnSync(process.execPath, [script, "--root", dir, "--tag", "v9.9.9"]).status, 1);
  });
  withRepo({ firefox: "0.1.0" }, (dir) => {
    const r = spawnSync(process.execPath, [script, "--root", dir], { encoding: "utf8" });
    assert.equal(r.status, 1);
    assert.match(r.stdout, /FAIL extension\/manifest\.firefox\.json: 0\.1\.0/);
    assert.match(r.stderr, /versions disagree/);
  });
  assert.equal(spawnSync(process.execPath, [script, "--bogus"]).status, 2);
  assert.equal(spawnSync(process.execPath, [script, "--root", join(tmpdir(), "dh-versions-does-not-exist")]).status, 1);
});

test("the real tree agrees with itself", () => {
  const r = check(repoRoot);
  assert.deepEqual(r.problems, [], r.problems.join("\n"));
});
