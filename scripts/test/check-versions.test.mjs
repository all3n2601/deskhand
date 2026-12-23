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

// crates: path -> a TOML version value ('"1.2.3"'), "inherit" (version.workspace = true), "inherit-table"
// (version = { workspace = true }) or null (no version line). serverPkgs: the packages' versions in server.json
// (an entry of MISSING has no version field); null leaves the packages key out. MISSING for chrome, firefox, npm
// or server leaves that file's version field out. ociIdentifiers: OCI packages (no version field) added after them.
function fakeRepo({ ws = null, crates = { "crates/a": '"1.2.3"', "crates/b": '"1.2.3"' }, chrome = "1.2.3", firefox = "1.2.3", npm = "1.2.3", server = "1.2.3", serverPkg = "1.2.3", serverPkgs = [serverPkg], ociIdentifiers = [] } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "dh-versions-"));
  const write = (p, s) => { mkdirSync(dirname(join(dir, p)), { recursive: true }); writeFileSync(join(dir, p), s); };
  const list = Object.keys(crates).map((c) => `  "${c}",`).join("\n");
  write("Cargo.toml", `[workspace]\nresolver = "2"\nmembers = [\n${list}\n]\n${ws ? `\n[workspace.package]\nversion = "${ws}"\n` : ""}\n[profile.release]\nlto = "thin"\n`);
  for (const [c, v] of Object.entries(crates)) {
    const line = v === "inherit" ? "version.workspace = true\n" : v === "inherit-table" ? "version = { workspace = true }\n" : v === null ? "" : `version = ${v}\n`;
    write(`${c}/Cargo.toml`, `[package]\nname = "${c.split("/").pop()}"\n${line}edition = "2021"\n\n[dependencies]\nserde = { version = "9.9.9" }\n`);
  }
  write("extension/manifest.chrome.json", JSON.stringify({ manifest_version: 3, ...versionField(chrome) }));
  write("extension/manifest.firefox.json", JSON.stringify({ manifest_version: 3, ...versionField(firefox) }));
  write("npm/package.json", JSON.stringify({ name: "x", ...versionField(npm) }));
  const packages = serverPkgs === null ? undefined : serverPkgs.map((v, i) => ({ identifier: `x${i}`, ...versionField(v) }));
  // OCI packages carry no version field: the image tag is their version.
  const oci = ociIdentifiers.map((identifier) => ({ registryType: "oci", identifier }));
  write("npm/server.json", JSON.stringify({ name: "x", ...versionField(server), packages: packages === undefined ? undefined : [...packages, ...oci] }));
  return dir;
}

// Marks a version field that is left out of the file altogether.
const MISSING = Symbol("missing");
const versionField = (v) => (v === MISSING ? {} : { version: v });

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

test("a version with a pre-release passes, and --tag must carry the same pre-release", () => {
  const all = (v) => ({ crates: { "crates/a": `"${v}"`, "crates/b": `"${v}"` }, chrome: v, firefox: v, npm: v, server: v, serverPkg: v });
  for (const v of ["1.2.3-rc.1", "1.2.3-rc-1", "0.1.0-alpha.2.beta-3", "0.0.1"]) {
    withRepo(all(v), (dir) => {
      assert.deepEqual(check(dir).problems, [], v);
      assert.deepEqual(check(dir, `v${v}`).problems, [], v);
    });
  }
  withRepo(all("1.2.3-rc.1"), (dir) => {
    assert.deepEqual(check(dir, "v1.2.3").problems, ["tag v1.2.3 does not match the workspace version (expected v1.2.3-rc.1)"]);
    assert.equal(spawnSync(process.execPath, [script, "--root", dir, "--tag", "v1.2.3-rc.1"]).status, 0);
    assert.equal(spawnSync(process.execPath, [script, "--root", dir, "--tag", "v1.2.3-rc.2"]).status, 1);
  });
});

test("malformed version numbers fail, even when every file agrees on them", () => {
  const all = (v) => ({ crates: { "crates/a": `"${v}"`, "crates/b": `"${v}"` }, chrome: v, firefox: v, npm: v, server: v, serverPkg: v });
  for (const v of ["1.2", "1.2.3.4", "1.2.3-", "1.2.3-rc..1", "1.2.3-rc.", "1.2.3+build.5", "v1.2.3", "1.2.x", " 1.2.3", "1.2.3-rc_1", "1.2.3-rc/../x", ""]) {
    withRepo(all(v), (dir) => assert.match(check(dir).problems.join("\n"), /not a plain version number/, JSON.stringify(v)));
  }
});

test("missing version fields are each reported, and the first crate that has one sets the expected version", () => {
  withRepo({ crates: { "crates/a": null, "crates/b": '"1.2.3"' } }, (dir) => {
    const r = check(dir);
    assert.equal(r.expected, "1.2.3");
    assert.deepEqual(r.problems, ["crates/a/Cargo.toml: no version"]);
  });
  withRepo({ chrome: MISSING, npm: MISSING, server: MISSING, serverPkgs: [MISSING] }, (dir) => {
    assert.deepEqual(check(dir).problems, [
      "extension/manifest.chrome.json: no version",
      "npm/package.json: no version",
      "npm/server.json: no version",
      "npm/server.json packages[0]: no version",
    ]);
  });
  withRepo({ crates: { "crates/a": null, "crates/b": null } }, (dir) => {
    assert.match(check(dir).problems.join("\n"), /no workspace version/);
  });
});

test("version = { workspace = true } inherits the workspace version like version.workspace = true", () => {
  withRepo({ ws: "1.2.3", crates: { "crates/a": "inherit-table", "crates/b": "inherit" } }, (dir) => {
    const r = check(dir);
    assert.deepEqual(r.problems, []);
    assert.deepEqual(r.found.slice(0, 2).map((f) => f.version), ["1.2.3", "1.2.3"]);
  });
  withRepo({ ws: "1.3.0", crates: { "crates/a": "inherit-table", "crates/b": '"1.2.3"' } }, (dir) => {
    assert.ok(check(dir).problems.includes("crates/b/Cargo.toml: 1.2.3 (expected 1.3.0)"));
  });
});

test("every package in server.json is checked, and server.json without packages fails", () => {
  withRepo({ serverPkgs: ["1.2.3", "1.2.3", "1.2.3"] }, (dir) => {
    const r = check(dir);
    assert.deepEqual(r.problems, []);
    assert.equal(r.found.filter((f) => f.where.includes("packages[")).length, 3);
  });
  withRepo({ serverPkgs: ["1.2.3", "1.2.4", "1.2.3"] }, (dir) => {
    assert.deepEqual(check(dir).problems, ["npm/server.json packages[1]: 1.2.4 (expected 1.2.3)"]);
  });
  for (const serverPkgs of [[], null]) {
    withRepo({ serverPkgs }, (dir) => {
      assert.deepEqual(check(dir).problems, ["npm/server.json: no packages (expected at least the npm package, with its version)"]);
      assert.equal(spawnSync(process.execPath, [script, "--root", dir]).status, 1);
    });
  }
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

test("an OCI package's version is its image tag, and a wrong, missing or digest tag fails", () => {
  withRepo({ ociIdentifiers: ["ghcr.io/o/img:1.2.3"] }, (dir) => {
    const r = check(dir);
    assert.deepEqual(r.problems, []);
    assert.equal(r.found.at(-1).version, "1.2.3");
  });
  // a registry port is not a tag
  withRepo({ ociIdentifiers: ["localhost:5000/o/img:1.2.3"] }, (dir) => assert.deepEqual(check(dir).problems, []));
  withRepo({ ociIdentifiers: ["ghcr.io/o/img:1.2.4"] }, (dir) => assert.deepEqual(check(dir).problems, ["npm/server.json packages[1]: 1.2.4 (expected 1.2.3)"]));
  for (const id of ["ghcr.io/o/img", "localhost:5000/o/img", "ghcr.io/o/img:", "ghcr.io/o/img@sha256:" + "a".repeat(64)]) {
    withRepo({ ociIdentifiers: [id] }, (dir) => assert.deepEqual(check(dir).problems, ["npm/server.json packages[1]: no version"], id));
  }
});
