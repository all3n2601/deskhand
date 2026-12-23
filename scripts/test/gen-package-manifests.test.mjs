// Tests for scripts/gen-package-manifests.mjs:  node --test scripts/test/*.test.mjs
//
// The fixture, scripts/test/fixtures/dry-run-checksums, is what the release workflow's dry run leaves behind: one
// `.sha256` per file, named as scripts/release-macos.sh and scripts/release-unsigned.sh name them (a test below
// holds the fixture to that). Its hashes are made up (the sha256 of "fixture:<name>"): they belong to no real file.
//
// What validates the output here is a Ruby syntax check (`ruby -c`) for the formula and Ruby's YAML parser for the
// winget files, plus the required keys of the winget manifest schema written out in the generator. `brew audit` and
// `winget validate` are NOT run (neither exists on CI's Linux runner). Without `ruby` those tests are skipped on a
// developer machine and FAIL in CI (CI=true), so they cannot be skipped there by accident.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, readdirSync, rmSync, existsSync, cpSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import { parseChecksums, generate, render, loadTemplates, validateOutput, rubyAvailable, rubySyntaxProblem, parseYaml } from "../gen-package-manifests.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const script = resolve(here, "../gen-package-manifests.mjs");
const fixture = join(here, "fixtures/dry-run-checksums");
const V = "0.0.1";
const ruby = rubyAvailable();
if (!ruby && process.env.CI) test("ruby is available in CI (the YAML and Ruby checks need it)", () => assert.fail("ruby is not on PATH"));
const needRuby = ruby ? {} : { skip: "ruby is not installed (this check fails in CI instead of skipping)" };

const tmp = () => mkdtempSync(join(tmpdir(), "dh-genpkg-"));
const cleanup = (...dirs) => { for (const d of dirs) rmSync(d, { recursive: true, force: true }); };
const run = (args) => spawnSync(process.execPath, [script, ...args], { encoding: "utf8" });
const sumLine = (name, hex) => `${hex}  ${name}\n`;
const hex = (c) => c.repeat(64);

// A checksum folder from { name: hex }, plus any extra empty files (such as a .asc).
function sums(files, extra = []) {
  const dir = tmp();
  for (const [name, h] of Object.entries(files)) writeFileSync(join(dir, `${name}.sha256`), sumLine(name, h));
  for (const e of extra) writeFileSync(join(dir, e), "");
  return dir;
}
const signedSet = (v) => ({ [`deskhand-${v}-macos.zip`]: hex("a"), [`deskhand-${v}-linux-x86_64-unsigned.tar.gz`]: hex("b"), [`deskhand-${v}-windows-x86_64.zip`]: hex("c") });

test("the fixture has the file names and format the release scripts produce", () => {
  const macos = readFileSync(join(root, "scripts/release-macos.sh"), "utf8");
  const unsigned = readFileSync(join(root, "scripts/release-unsigned.sh"), "utf8");
  const names = readdirSync(fixture).sort();
  assert.deepEqual(names, [
    `deskhand-${V}-linux-amd64-unsigned.deb.sha256`, `deskhand-${V}-linux-x86_64-unsigned.tar.gz.sha256`,
    `deskhand-${V}-macos-unsigned.zip.sha256`, `deskhand-${V}-windows-x86_64-unsigned.zip.sha256`,
  ]);
  assert.ok(macos.includes('ZIP="dist/deskhand-$VERSION-macos-unsigned.zip"'));
  assert.ok(unsigned.includes('local name="deskhand-$VERSION-linux-x86_64-unsigned"') && unsigned.includes('local tgz="dist/$name.tar.gz"'));
  assert.ok(unsigned.includes('dist/deskhand-$VERSION-linux-amd64-unsigned.deb'));
  assert.ok(unsigned.includes('local name="deskhand-$VERSION-windows-x86_64-unsigned"'));
  for (const n of names) assert.match(readFileSync(join(fixture, n), "utf8"), new RegExp(`^[0-9a-f]{64}  ${n.replace(/\.sha256$/, "").replace(/\./g, "\\.")}\\n$`));
});

test("the templates are fixed text with known placeholders, and the formula template is valid Ruby as it stands", needRuby, () => {
  const t = loadTemplates();
  assert.equal(rubySyntaxProblem(t.formula), null);
  for (const text of Object.values(t)) for (const m of text.matchAll(/\{\{([A-Z0-9_]+)\}\}/g)) {
    assert.ok(["HEADER", "VERSION", "MACOS_URL", "MACOS_SHA256", "LINUX_URL", "LINUX_SHA256", "WINGET_ID", "WINDOWS_URL", "WINDOWS_SHA256", "WINDOWS_FOLDER"].includes(m[1]), m[1]);
  }
});

test("by default the generator refuses the dry run's unsigned files and writes nothing", () => {
  const out = tmp();
  try {
    const r = run(["--checksums", fixture, "--out", out, "--version", V]);
    assert.equal(r.status, 1);
    assert.match(r.stderr, /refusing to describe deskhand-0\.0\.1-macos-unsigned\.zip .* not signed/);
    assert.deepEqual(readdirSync(out), []);
    for (const only of ["brew", "winget"]) assert.equal(run(["--checksums", fixture, "--out", out, "--version", V, "--only", only]).status, 1, only);
  } finally { cleanup(out); }
});

test("--allow-unsigned on the fixture writes the formula and three winget files, marked not for publishing", needRuby, () => {
  const out = tmp();
  try {
    const r = run(["--checksums", fixture, "--out", out, "--version", V, "--allow-unsigned", "--check"]);
    assert.equal(r.status, 0, r.stderr + r.stdout);
    assert.match(r.stdout, /WARNING: generated from unsigned files/);
    assert.match(r.stdout, /brew audit and winget validate were not run/);
    const dir = join(out, "winget/manifests/a/all3n2601/deskhand", V);
    assert.deepEqual(readdirSync(dir).sort(), ["all3n2601.deskhand.installer.yaml", "all3n2601.deskhand.locale.en-US.yaml", "all3n2601.deskhand.yaml"]);
    const formula = readFileSync(join(out, "Formula/deskhand.rb"), "utf8");
    const mac = readFileSync(join(fixture, `deskhand-${V}-macos-unsigned.zip.sha256`), "utf8").slice(0, 64);
    const lin = readFileSync(join(fixture, `deskhand-${V}-linux-x86_64-unsigned.tar.gz.sha256`), "utf8").slice(0, 64);
    const win = readFileSync(join(fixture, `deskhand-${V}-windows-x86_64-unsigned.zip.sha256`), "utf8").slice(0, 64);
    const base = `https://github.com/all3n2601/deskhand/releases/download/v${V}`;
    assert.equal(formula.split("\n")[0], "# GENERATED FROM UNSIGNED FILES WITH --allow-unsigned: NOT FOR PUBLISHING OR SUBMITTING");
    assert.ok(formula.includes(`url "${base}/deskhand-${V}-macos-unsigned.zip"`));
    assert.equal(formula.split(`sha256 "${mac}"`).length - 1, 2, "both macOS arms name the universal zip");
    assert.ok(formula.includes(`url "${base}/deskhand-${V}-linux-x86_64-unsigned.tar.gz"`) && formula.includes(`sha256 "${lin}"`));
    assert.ok(formula.includes('bin.install "deskhand", "deskhand-browser-host"'));
    assert.ok(!/@if|@end|\{\{|^#:/m.test(formula));
    const inst = readFileSync(join(dir, "all3n2601.deskhand.installer.yaml"), "utf8");
    assert.ok(inst.includes(`InstallerSha256: ${win.toUpperCase()}`));
    assert.ok(inst.includes(`InstallerUrl: ${base}/deskhand-${V}-windows-x86_64-unsigned.zip`));
    assert.ok(inst.includes(`RelativeFilePath: deskhand-${V}-windows-x86_64-unsigned\\deskhand.exe`));
    for (const f of readdirSync(dir)) assert.ok(readFileSync(join(dir, f), "utf8").startsWith("# GENERATED FROM UNSIGNED FILES"), f);
    // the files really parse, and say what the checks above looked for
    const parsed = parseYaml(inst);
    assert.equal(parsed.Installers[0].InstallerSha256, win.toUpperCase());
    assert.deepEqual(validateOutput(out, { version: V }), []);
  } finally { cleanup(out); }
});

test("signed assets give manifests without the unsigned warning; the Linux file needs its .asc to be listed", needRuby, () => {
  const v = "0.1.0";
  const withAsc = sums(signedSet(v), [`deskhand-${v}-linux-x86_64-unsigned.tar.gz.asc`]);
  const without = sums(signedSet(v));
  const o1 = tmp(), o2 = tmp();
  try {
    let r = run(["--checksums", withAsc, "--out", o1, "--version", v, "--check"]);
    assert.equal(r.status, 0, r.stderr);
    assert.doesNotMatch(r.stdout, /WARNING|unsigned files/);
    const f1 = readFileSync(join(o1, "Formula/deskhand.rb"), "utf8");
    assert.match(f1.split("\n")[0], /^# Generated by scripts\/gen-package-manifests\.mjs for deskhand v0\.1\.0; read before submitting\.$/);
    assert.ok(f1.includes("on_linux do") && f1.includes("linux-x86_64-unsigned.tar.gz"));
    assert.ok(!f1.includes("depends_on :macos"));
    for (const f of readdirSync(join(o1, "winget/manifests/a/all3n2601/deskhand", v))) assert.ok(!readFileSync(join(o1, "winget/manifests/a/all3n2601/deskhand", v, f), "utf8").includes("UNSIGNED"), f);
    assert.ok(readFileSync(join(o1, "winget/manifests/a/all3n2601/deskhand", v, "all3n2601.deskhand.installer.yaml"), "utf8").includes("RelativeFilePath: deskhand-0.1.0-windows-x86_64\\deskhand.exe"));

    r = run(["--checksums", without, "--out", o2, "--version", v, "--check"]);
    assert.equal(r.status, 0, r.stderr);
    assert.match(r.stdout, /note: Linux left out of the formula: deskhand-0\.1\.0-linux-x86_64-unsigned\.tar\.gz has no detached signature/);
    const f2 = readFileSync(join(o2, "Formula/deskhand.rb"), "utf8");
    assert.ok(!f2.includes("on_linux") && f2.includes("depends_on :macos"));
  } finally { cleanup(withAsc, without, o1, o2); }
});

test("a signed file wins over an unsigned one for the same platform", () => {
  const d = sums({ ...signedSet("1.2.3"), "deskhand-1.2.3-macos-unsigned.zip": hex("d") });
  try {
    const a = parseChecksums(d, "1.2.3");
    assert.deepEqual([a.macos.name, a.macos.signed, a.macos.sha256], ["deskhand-1.2.3-macos.zip", true, hex("a")]);
  } finally { cleanup(d); }
});

test("bad input is refused, naming the file: other versions, unknown names, malformed lines, a checksum for another file", () => {
  const cases = [
    [{ "deskhand-9.9.9-macos.zip": hex("a") }, /not a release file of version 0\.1\.0/],
    [{ "deskhand-0.1.0-macos.zip.evil": hex("a") }, /not a release file/],
    [{ "notes.txt": hex("a") }, /not a release file/],
    [{ "deskhand-0.1.0-macos.zip": "xyz" }, /not a 'sha256sum' line/],
    [{ "deskhand-0.1.0-macos.zip": hex("a").slice(1) }, /not a 'sha256sum' line/],
  ];
  for (const [files, why] of cases) {
    const d = sums(files);
    try { assert.throws(() => parseChecksums(d, "0.1.0"), why, JSON.stringify(files)); } finally { cleanup(d); }
  }
  const d = tmp();
  try {
    writeFileSync(join(d, "deskhand-0.1.0-macos.zip.sha256"), sumLine("deskhand-0.1.0-windows-x86_64.zip", hex("a")));
    assert.throws(() => parseChecksums(d, "0.1.0"), /names a different file/);
    writeFileSync(join(d, "deskhand-0.1.0-macos.zip.sha256"), sumLine("deskhand-0.1.0-macos.zip", hex("a")) + sumLine("deskhand-0.1.0-macos.zip", hex("b")));
    assert.throws(() => parseChecksums(d, "0.1.0"), /expected one line/);
    assert.throws(() => parseChecksums(d, "0.1"), /not a plain version number/);
    assert.throws(() => parseChecksums(join(d, "nope"), "0.1.0"), /no such directory/);
  } finally { cleanup(d); }
  const empty = tmp();
  try { assert.throws(() => parseChecksums(empty, "0.1.0"), /no \.sha256 files/); } finally { cleanup(empty); }
});

test("a missing platform is an error for the manifest that needs it, and --only skips the other", () => {
  const d = sums({ "deskhand-0.1.0-macos.zip": hex("a") });
  const o = tmp();
  try {
    let r = run(["--checksums", d, "--out", o, "--version", "0.1.0"]);
    assert.equal(r.status, 1);
    assert.match(r.stderr, /the winget manifests need the Windows zip/);
    r = run(["--checksums", d, "--out", o, "--version", "0.1.0", "--only", "brew"]);
    assert.equal(r.status, 0, r.stderr);
    assert.ok(existsSync(join(o, "Formula/deskhand.rb")) && !existsSync(join(o, "winget")));
    const w = sums({ "deskhand-0.1.0-windows-x86_64.zip": hex("c") });
    try {
      r = run(["--checksums", w, "--out", o, "--version", "0.1.0", "--only", "brew"]);
      assert.match(r.stderr, /the formula needs the macOS zip/);
    } finally { cleanup(w); }
  } finally { cleanup(d, o); }
});

test("command-line mistakes exit 2, and --winget-id must look like Publisher.Package", () => {
  assert.equal(run([]).status, 2);
  assert.equal(run(["--checksums", fixture]).status, 2);
  assert.equal(run(["--checksums", fixture, "--out", "x", "--bogus"]).status, 2);
  assert.equal(run(["--checksums", fixture, "--out", "x", "--only", "both"]).status, 2);
  const o = tmp();
  try {
    const r = run(["--checksums", fixture, "--out", o, "--version", V, "--allow-unsigned", "--winget-id", "nodot"]);
    assert.equal(r.status, 1);
    assert.match(r.stderr, /not a winget PackageIdentifier/);
    const ok = run(["--checksums", fixture, "--out", o, "--version", V, "--allow-unsigned", "--winget-id", "Example.Deskhand"]);
    assert.equal(ok.status, 0, ok.stderr);
    assert.ok(existsSync(join(o, "winget/manifests/e/Example/Deskhand", V, "Example.Deskhand.installer.yaml")));
  } finally { cleanup(o); }
});

test("the validator catches a broken formula, broken YAML, a wrong hash, a wrong version and a missing file", needRuby, () => {
  const out = tmp();
  try {
    assert.equal(run(["--checksums", fixture, "--out", out, "--version", V, "--allow-unsigned"]).status, 0);
    assert.deepEqual(validateOutput(out, { version: V }), []);
    const dir = join(out, "winget/manifests/a/all3n2601/deskhand", V);
    const edit = (file, fn) => { const t = readFileSync(file, "utf8"); writeFileSync(file, fn(t)); return () => writeFileSync(file, t); };
    const problems = (opts = { version: V }) => validateOutput(out, opts).join("\n");

    let undo = edit(join(out, "Formula/deskhand.rb"), (t) => t.replace("def install", "def install(("));
    assert.match(problems(), /Formula\/deskhand\.rb: Ruby syntax/); undo();
    undo = edit(join(out, "Formula/deskhand.rb"), (t) => t.replace(/sha256 "[0-9a-f]{64}"/, 'sha256 "NOPE"'));
    assert.match(problems(), /sha256 is not 64 lowercase hex digits/); undo();
    undo = edit(join(dir, "all3n2601.deskhand.installer.yaml"), (t) => t.replace(/InstallerSha256: [A-F0-9]{64}/, "InstallerSha256: abc"));
    assert.match(problems(), /InstallerSha256 must be 64 hex digits, upper case/); undo();
    undo = edit(join(dir, "all3n2601.deskhand.installer.yaml"), (t) => t.replace("Installers:\n  - Architecture: x64", "Installers:\n  - Architecture: x64\n   bad: [unclosed"));
    assert.match(problems(), /not valid YAML/); undo();
    undo = edit(join(dir, "all3n2601.deskhand.locale.en-US.yaml"), (t) => t.replace("PackageVersion: 0.0.1", "PackageVersion: 0.0.2"));
    assert.match(problems(), /locale manifest: PackageVersion 0\.0\.2 is not 0\.0\.1/); undo();
    undo = edit(join(dir, "all3n2601.deskhand.yaml"), (t) => t.replace("DefaultLocale: en-US\n", ""));
    assert.match(problems(), /version manifest: missing DefaultLocale/); undo();
    undo = edit(join(dir, "all3n2601.deskhand.installer.yaml"), (t) => t.replace("PortableCommandAlias: deskhand", "PortableCommandAlias: other"));
    assert.match(problems(), /NestedInstallerFiles/); undo();
    rmSync(join(dir, "all3n2601.deskhand.locale.en-US.yaml"));
    assert.match(problems(), /expected exactly/);
    assert.deepEqual(validateOutput(out, { version: V, only: "brew" }), []);
  } finally { cleanup(out); }
});

test("render: directives drop their lines, notes vanish, and an unknown placeholder or flag is an error", () => {
  const t = "#: note\na {{X}}\n# @if f\nb\n# @end f\n# @ifnot f\nc\n# @end f\n";
  assert.equal(render(t, { X: "1" }, { f: true }), "a 1\nb\n");
  assert.equal(render(t, { X: "1" }, { f: false }), "a 1\nc\n");
  assert.throws(() => render("{{Y}}", {}, {}), /no value for \{\{Y\}\}/);
  assert.throws(() => render("# @if g\n# @end g\n", {}, { f: true }), /unknown flag g/);
  assert.throws(() => render("# @if f\nx\n", {}, { f: true }), /never closed/);
  assert.throws(() => render("x\n# @end f\n", {}, { f: true }), /without a matching @if/);
});

test("generate() is pure: the same input gives the same files", () => {
  const assets = parseChecksums(fixture, V);
  const a = generate({ version: V, assets, allowUnsigned: true, templates: loadTemplates() });
  const b = generate({ version: V, assets, allowUnsigned: true, templates: loadTemplates() });
  assert.deepEqual(a.files, b.files);
  assert.equal(a.files.length, 4);
  assert.equal(a.unsigned.length, 3);
});
