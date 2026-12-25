// Tests for scripts/validate-packages.mjs and scripts/lib/json-schema.mjs:  node --test scripts/test/validate-packages.test.mjs
//
// What runs here: the JSON-schema checker (unit tests on small schemas, then on the pinned winget schemas against the
// manifests generated from the fixture, with mutations that must each be caught), the schema pin, and the script
// itself in a child process (`--only npm` really packs and installs the launcher into a throwaway prefix). `brew` and
// `winget` are never run: the missing-tool tests start the script with a PATH that holds only node.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, writeFileSync, rmSync, cpSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import { validate } from "../lib/json-schema.mjs";
import { rubyAvailable } from "../gen-package-manifests.mjs";
import { pinnedSchemaProblems, wingetSchemaProblems, wingetDir, expectedPackFiles, FIXTURE_CHECKSUMS, SCHEMA_DIR, localizeFormula, localizeInstaller, realArtifact, isHashRefusal, WINGET_HASH_MISMATCH, WINGET_NO_PACKAGE_FOUND } from "../validate-packages.mjs";
import { createHash } from "node:crypto";
import { pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const script = join(root, "scripts/validate-packages.mjs");
const ruby = rubyAvailable();
if (!ruby && process.env.CI) test("ruby is available in CI (the YAML reading needs it)", () => assert.fail("ruby is not on PATH"));
const needRuby = ruby ? {} : { skip: "ruby is not installed (this check fails in CI instead of skipping)" };
const tmp = () => mkdtempSync(join(tmpdir(), "dh-valpkg-"));
const cli = (args, env = {}) => spawnSync(process.execPath, [script, ...args], { encoding: "utf8", env: { ...process.env, ...env }, timeout: 300_000 });
const generateWinget = (out) => {
  const r = spawnSync(process.execPath, [join(root, "scripts/gen-package-manifests.mjs"), "--checksums", FIXTURE_CHECKSUMS, "--out", out, "--allow-unsigned", "--only", "winget"], { encoding: "utf8" });
  assert.equal(r.status, 0, r.stderr);
  return wingetDir(out, "0.0.1");
};

// ---- the checker, on small schemas ----
test("json-schema: type, null, enum, const, pattern, length, items and required", () => {
  const s = { type: "object", required: ["a"], properties: { a: { type: "string", pattern: "^[A-Z]+$", maxLength: 3 }, b: { type: ["integer", "null"], minimum: 1 }, c: { enum: ["x", "y"] }, d: { const: "k" }, e: { type: "array", items: { type: "string" }, minItems: 1, uniqueItems: true } } };
  assert.deepEqual(validate(s, { a: "ABC", b: null, c: "x", d: "k", e: ["p"] }), []);
  const bad = validate(s, { b: 0, c: "z", d: "j", e: ["p", "p", 3] });
  for (const needle of ["missing required key a", "b: 0 is below 1", "c:", "d:", "e: items are not unique", "e[2]: expected string"]) assert.ok(bad.some((p) => p.includes(needle)), `${needle} in ${bad.join(" | ")}`);
  assert.ok(validate(s, { a: "abcd" }).length >= 2, "pattern and maxLength both reported");
  assert.ok(validate(s, { a: "A", extra: 1 }).some((p) => p.includes("unknown key extra")));
  assert.deepEqual(validate(s, { a: "A", extra: 1 }, { strictProperties: false }), []);
});

test("json-schema: $ref, oneOf and not", () => {
  const s = { definitions: { N: { type: "integer", not: { enum: [0] } } }, type: "object", properties: { n: { $ref: "#/definitions/N" }, m: { type: "object", oneOf: [{ properties: { p: { type: "string" } }, required: ["p"] }, { properties: { q: { type: "string" } }, required: ["q"] }] } } };
  assert.deepEqual(validate(s, { n: 5, m: { p: "x" } }), []);
  assert.ok(validate(s, { n: 0 }).some((p) => p.includes("not allowed")));
  assert.ok(validate(s, { m: {} }).some((p) => p.includes("exactly one alternative")));
  assert.ok(validate(s, { m: { p: "x", q: "y" } }).some((p) => p.includes("exactly one alternative")));
});

test("json-schema: a keyword it does not know throws instead of passing (fail closed)", () => {
  assert.throws(() => validate({ type: "object", additionalProperties: false }, {}), /unsupported keyword 'additionalProperties'/);
  assert.throws(() => validate({ type: "string", format: "email" }, "a@b"), /unsupported format/);
  assert.throws(() => validate({ $ref: "#/definitions/Nope" }, 1), /cannot resolve/);
});

// ---- the pinned schemas and the generated manifests ----
test("the pinned winget schemas match SHA256SUMS", () => assert.deepEqual(pinnedSchemaProblems(), []));

test("the pinned-schema check catches an edited schema, a missing one and an unlisted one", () => {
  const dir = tmp();
  try {
    cpSync(SCHEMA_DIR, dir, { recursive: true });
    assert.deepEqual(pinnedSchemaProblems(dir), []);
    writeFileSync(join(dir, "manifest.version.1.6.0.json"), `${readFileSync(join(dir, "manifest.version.1.6.0.json"), "utf8")} `);
    assert.ok(pinnedSchemaProblems(dir).some((p) => p.includes("manifest.version.1.6.0.json") && p.includes("does not match")));
    rmSync(join(dir, "manifest.installer.1.6.0.json"));
    assert.ok(pinnedSchemaProblems(dir).some((p) => p.includes("manifest.installer.1.6.0.json") && p.includes("missing")));
    writeFileSync(join(dir, "manifest.locale.1.6.0.json"), "{}");
    assert.ok(pinnedSchemaProblems(dir).some((p) => p.includes("manifest.locale.1.6.0.json") && p.includes("not listed")));
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test("the generated winget manifests validate against the pinned schemas", needRuby, () => {
  const out = tmp();
  try { assert.deepEqual(wingetSchemaProblems(generateWinget(out)), []); } finally { rmSync(out, { recursive: true, force: true }); }
});

// Each mutation edits one generated file; the schema check must report it (a check that never fails proves nothing).
const MUTATIONS = [
  ["installer sha256 with a non-hex digit", ".installer.yaml", (t) => t.replace(/InstallerSha256: [0-9A-F]/, "InstallerSha256: Z"), /InstallerSha256/],
  ["installer sha256 too short", ".installer.yaml", (t) => t.replace(/InstallerSha256: ([0-9A-F]{60})[0-9A-F]{4}/, "InstallerSha256: $1"), /InstallerSha256/],
  ["installer url not https", ".installer.yaml", (t) => t.replace("InstallerUrl: https://", "InstallerUrl: ftp://"), /InstallerUrl/],
  ["unknown installer type", ".installer.yaml", (t) => t.replace("InstallerType: zip", "InstallerType: tarball"), /InstallerType/],
  ["a misspelt key", ".installer.yaml", (t) => t.replace("InstallerLocale:", "InstallerLocal:"), /unknown key InstallerLocal/],
  ["no installers", ".installer.yaml", (t) => t.replace(/Installers:[\s\S]*?(?=ManifestType)/, ""), /Installers/],
  ["version with a colon (a character winget forbids)", ".yaml", (t) => t.replace("PackageVersion: 0.0.1", "PackageVersion: 0.0:1"), /PackageVersion/],
  ["no default locale", ".yaml", (t) => t.replace(/DefaultLocale: .*\n/, ""), /DefaultLocale/],
  ["no license", ".locale.en-US.yaml", (t) => t.replace(/License: .*\n/, ""), /License/],
  ["short description over 256", ".locale.en-US.yaml", (t) => t.replace(/ShortDescription: .*/, `ShortDescription: ${"x".repeat(300)}`), /ShortDescription/],
  ["tags that are not a list", ".locale.en-US.yaml", (t) => t.replace(/Tags:[\s\S]*?(?=ReleaseNotesUrl)/, "Tags: mcp\n"), /Tags/],
  ["manifest version that is not three numbers", ".locale.en-US.yaml", (t) => t.replace("ManifestVersion: 1.6.0", "ManifestVersion: '1.6'"), /ManifestVersion/],
];
for (const [name, suffix, edit, expect] of MUTATIONS) {
  test(`schema check catches: ${name}`, needRuby, () => {
    const out = tmp();
    try {
      const dir = generateWinget(out);
      const file = join(dir, readdirSync(dir).find((f) => f.endsWith(suffix) && (suffix !== ".yaml" || !/\.(installer|locale)/.test(f))));
      const before = readFileSync(file, "utf8");
      const after = edit(before);
      assert.notEqual(after, before, "the mutation changed nothing: the test is stale");
      writeFileSync(file, after);
      const problems = wingetSchemaProblems(dir);
      assert.ok(problems.some((p) => expect.test(p)), `expected ${expect}, got: ${problems.join(" | ") || "nothing"}`);
    } finally { rmSync(out, { recursive: true, force: true }); }
  });
}

// ---- the script ----
test("the npm tarball's expected file list is the package.json files plus package.json", () => {
  const files = expectedPackFiles(join(root, "npm"));
  assert.ok(files.includes("package.json") && files.includes("README.md") && files.includes("bin/deskhand.js") && files.includes("lib/launch.js"));
  assert.ok(!files.some((f) => f.startsWith("test/")), "tests are not packed");
});

test("--only npm packs, installs and runs the launcher in a throwaway prefix", () => {
  const r = cli(["--only", "npm"]);
  assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);
  assert.match(r.stdout, /\[PASS\] npm/);
  assert.match(r.stdout, /launcher without a binary exits 127/);
  assert.match(r.stdout, /a missing DESKHAND_BIN file exits 126/);
});

test("--only schema (no ruby needed for the pin, ruby for the YAML) passes on the fixture", needRuby, () => {
  const r = cli(["--only", "gen,schema"]);
  assert.equal(r.status, 0, `${r.stdout}\n${r.stderr}`);
  assert.match(r.stdout, /\[PASS\] gen/);
  assert.match(r.stdout, /\[PASS\] schema/);
});

test("--only brew and --only winget fail when the tool is missing, and only --skip-missing makes it a SKIP", () => {
  const env = { PATH: dirname(process.execPath) }; // node and nothing else: no brew, no winget
  for (const step of ["brew", "winget"]) {
    const hard = cli(["--only", step], env);
    assert.equal(hard.status, 1, `${step}: ${hard.stdout}`);
    assert.match(hard.stdout, new RegExp(`\\[FAIL\\] ${step}`));
    const soft = cli(["--only", step, "--skip-missing"], env);
    assert.equal(soft.status, 0, `${step}: ${soft.stdout}`);
    assert.match(soft.stdout, new RegExp(`\\[SKIP\\] ${step} \\(SKIPPED: the tool is missing, so nothing was checked\\)`));
  }
});

test("bad arguments exit 2", () => {
  for (const args of [["--nope"], ["--only"], ["--only", "gen,bogus"], ["--checksums"]]) assert.equal(cli(args).status, 2, args.join(" "));
});

test("a checksum folder the generator refuses makes gen fail (exit 1), not pass", needRuby, () => {
  const dir = tmp();
  try {
    const r = cli(["--only", "gen", "--checksums", dir]);
    assert.equal(r.status, 1, r.stdout);
    assert.match(r.stdout, /\[FAIL\] gen/);
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

// ---- the install steps' helpers (the steps themselves install packages and run only in CI: package-brew-install,
// package-winget-install) ----
const genOnly = (only) => {
  const out = tmp();
  const r = spawnSync(process.execPath, [join(root, "scripts/gen-package-manifests.mjs"), "--checksums", FIXTURE_CHECKSUMS, "--out", out, "--allow-unsigned", "--only", only], { encoding: "utf8" });
  assert.equal(r.status, 0, r.stderr);
  return out;
};

test("localizeFormula points every release URL at the local folder and changes nothing else", () => {
  const out = genOnly("brew");
  try {
    const text = readFileSync(join(out, "Formula/deskhand.rb"), "utf8");
    const local = localizeFormula(text, "0.0.1", "/tmp/build dir");
    assert.doesNotMatch(local, /https:\/\/github\.com\/[^"]*releases\/download/);
    const urls = [...local.matchAll(/^\s+url "([^"]+)"$/gm)].map((m) => m[1]);
    assert.ok(urls.length >= 2);
    for (const u of urls) assert.ok(u.startsWith(pathToFileURL("/tmp/build dir").href + "/deskhand-0.0.1-"), u);
    const strip = (t) => t.replace(/^\s+url "[^"]+"$/gm, "");
    assert.equal(strip(local), strip(text));
    assert.throws(() => localizeFormula(text, "9.9.9", "/tmp"), /no release URL/);
  } finally { rmSync(out, { recursive: true, force: true }); }
});

test("localizeInstaller points the one InstallerUrl at the local server and changes nothing else", () => {
  const out = genOnly("winget");
  try {
    const f = join(wingetDir(out, "0.0.1"), "all3n2601.deskhand.installer.yaml");
    const text = readFileSync(f, "utf8");
    const local = localizeInstaller(text, "0.0.1", "http://127.0.0.1:47123");
    assert.match(local, /InstallerUrl: http:\/\/127\.0\.0\.1:47123\/deskhand-0\.0\.1-windows-x86_64-unsigned\.zip$/m);
    assert.equal(local.replace(/InstallerUrl: .*/, ""), text.replace(/InstallerUrl: .*/, ""));
    assert.throws(() => localizeInstaller(text, "9.9.9", "http://127.0.0.1:1"), /found 0/);
  } finally { rmSync(out, { recursive: true, force: true }); }
});

test("realArtifact needs the file beside a .sha256 that matches it", () => {
  const dir = tmp();
  try {
    const re = /^deskhand-0\.0\.1-macos(-unsigned)?\.zip$/;
    assert.throws(() => realArtifact(dir, re), /found 0/);
    writeFileSync(join(dir, "deskhand-0.0.1-macos-unsigned.zip"), "zip bytes");
    assert.throws(() => realArtifact(dir, re), /no .*\.sha256/);
    const hex = createHash("sha256").update("zip bytes").digest("hex");
    writeFileSync(join(dir, "deskhand-0.0.1-macos-unsigned.zip.sha256"), `${"0".repeat(64)}  deskhand-0.0.1-macos-unsigned.zip\n`);
    assert.throws(() => realArtifact(dir, re), /the file is/);
    writeFileSync(join(dir, "deskhand-0.0.1-macos-unsigned.zip.sha256"), `${hex}  deskhand-0.0.1-macos-unsigned.zip\n`);
    assert.equal(realArtifact(dir, re).name, "deskhand-0.0.1-macos-unsigned.zip");
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test("the install steps run only when named (a missing tool is a loud SKIP) and --all leaves them out", () => {
  const env = { PATH: dirname(process.execPath) };
  for (const step of ["brew-install", "winget-install"]) {
    const r = cli(["--only", step, "--skip-missing"], env);
    assert.equal(r.status, 0, r.stdout); // the tool is missing: a loud SKIP
    assert.match(r.stdout, new RegExp(`\\[SKIP\\] ${step}`));
  }
  const all = cli(["--all", "--skip-missing"], env);
  assert.doesNotMatch(all.stdout, /== (brew|winget)-install/);
});

test("the winget hash refusal is judged by winget's own code or message, nothing else", () => {
  assert.equal(WINGET_HASH_MISMATCH, 2316632081); // the exit code CI saw with "Installer hash does not match"
  assert.equal(isHashRefusal(WINGET_HASH_MISMATCH, ""), true);
  assert.equal(isHashRefusal(1, "Installer hash does not match; this cannot be overridden when running as admin"), true);
  assert.equal(isHashRefusal(0, "Installer hash does not match"), false);
  assert.equal(isHashRefusal(WINGET_NO_PACKAGE_FOUND, "No installed package found matching input criteria."), false);
  assert.equal(isHashRefusal(1, "Download failed"), false);
});
