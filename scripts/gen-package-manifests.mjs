#!/usr/bin/env node
// Generates the Homebrew formula and the winget manifests (roadmap R8.2) from a release's .sha256 files.
//
//   node scripts/gen-package-manifests.mjs --checksums DIR --out DIR [--version X.Y.Z] [--only brew|winget]
//                                          [--winget-id Publisher.Package] [--allow-unsigned] [--check]
//
//   --checksums DIR   the .sha256 files of one release (sha256sum format, `<hex>  <file name>`), as the release
//                     workflow's artifacts hold them. A `.asc` beside a Linux tarball's checksum marks it signed.
//   --out DIR         writes  Formula/deskhand.rb  and
//                     winget/manifests/<initial>/<Publisher>/<Package>/<version>/<id>{,.installer,.locale.en-US}.yaml
//   --version         default: the version in crates/cli/Cargo.toml. Every checksum file must be for it.
//   --allow-unsigned  accept the "-unsigned" files a dry run makes (and the Linux tarball without a signature).
//                     The output then says in its first line that it is NOT for publishing. Without this flag
//                     the script refuses to describe an unsigned file in a package manifest.
//   --check           validate what was written: Ruby syntax of the formula, YAML parse and the required keys of
//                     the three winget files. Needs `ruby`. (brew audit and winget validate are not run: see
//                     docs/releasing.md.)
//
// Templates: Formula/deskhand.rb.template and packaging/winget/*.template. Reads files, writes files; runs no
// build tooling and touches no network. Nothing here submits or publishes anything. No dependencies (Node 18+).
// Exit 0 on success, 1 on bad input or a failed check, 2 on bad arguments.
import { readFileSync, readdirSync, writeFileSync, mkdirSync, existsSync, mkdtempSync, rmSync } from "node:fs";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
export const REPO = "all3n2601/deskhand";
export const DEFAULT_WINGET_ID = "all3n2601.deskhand";
// The same pattern as scripts/check-versions.mjs, scripts/release-macos.sh and npm/lib/targets.js.
const VERSION_RE = /^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/;
// winget's PackageIdentifier: 2 to 8 dot-separated parts, no spaces or path characters.
const WINGET_ID_RE = /^[A-Za-z0-9_-]{1,32}(?:\.[A-Za-z0-9_-]{1,32}){1,7}$/;

class UserError extends Error {}
const fail = (m) => { throw new UserError(m); };
const esc = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** The release assets this script knows, by key. `signed` is what the file name says (Linux: see parseChecksums). */
function assetPatterns(v) {
  const e = esc(v);
  return [
    { key: "macos", signed: true, re: new RegExp(`^deskhand-${e}-macos\\.zip$`) },
    { key: "macos", signed: false, re: new RegExp(`^deskhand-${e}-macos-unsigned\\.zip$`) },
    // The Linux file is never renamed: a signature is a detached .asc beside it.
    { key: "linux", signed: null, re: new RegExp(`^deskhand-${e}-linux-x86_64-unsigned\\.tar\\.gz$`) },
    { key: "windows", signed: true, re: new RegExp(`^deskhand-${e}-windows-x86_64\\.zip$`) },
    { key: "windows", signed: false, re: new RegExp(`^deskhand-${e}-windows-x86_64-unsigned\\.zip$`) },
    // Known, not used here (a Debian package is not a Homebrew or winget input).
    { key: "ignored", signed: null, re: new RegExp(`^deskhand-${e}-linux-amd64-unsigned\\.deb$`) },
  ];
}

/**
 * Reads the .sha256 files in `dir` for `version`. Returns { macos, linux, windows } with each either undefined or
 * { name, sha256, signed }. Throws UserError on anything it does not understand: a file for another version, an
 * unknown name, a malformed line, a checksum file that names another file.
 */
export function parseChecksums(dir, version) {
  if (!VERSION_RE.test(version)) fail(`'${version}' is not a plain version number`);
  if (!existsSync(dir)) fail(`no such directory: ${dir}`);
  const names = readdirSync(dir);
  const sums = names.filter((n) => n.endsWith(".sha256")).sort();
  if (sums.length === 0) fail(`no .sha256 files in ${dir}`);
  const patterns = assetPatterns(version);
  const found = {};
  for (const file of sums) {
    const lines = readFileSync(join(dir, file), "utf8").split(/\r?\n/).filter((l) => l.trim() !== "");
    if (lines.length !== 1) fail(`${file}: expected one line, found ${lines.length}`);
    const m = /^([0-9a-fA-F]{64}) [ *]([A-Za-z0-9._-]+)$/.exec(lines[0]);
    if (!m) fail(`${file}: not a 'sha256sum' line (<64 hex digits>  <file name>)`);
    const [, hash, name] = m;
    if (`${name}.sha256` !== file) fail(`${file}: names a different file (${name})`);
    const p = patterns.find((x) => x.re.test(name));
    if (!p) fail(`${file}: not a release file of version ${version} that this script knows (a file of another version, or an unexpected name)`);
    if (p.key === "ignored") continue;
    const signed = p.key === "linux" ? names.includes(`${name}.asc`) : p.signed;
    const entry = { name, sha256: hash.toLowerCase(), signed };
    const have = found[p.key];
    // Both a signed and an unsigned file for one platform: the signed one is what a package should describe.
    if (!have || (!have.signed && signed)) found[p.key] = entry;
  }
  return found;
}

/** Fills a template: `{{KEY}}` from `vars` (an unknown or unfilled key is an error) and the `# @if`/`@ifnot`/`@end` blocks; `#:` lines are notes and dropped. */
export function render(template, vars, flags) {
  const out = [];
  const stack = [];
  for (const line of template.split("\n")) {
    if (line.trimStart().startsWith("#:")) continue; // a note for the template, not for the output
    const d = /^\s*#\s*@(if|ifnot|end)\s+([a-z-]+)\s*$/.exec(line);
    if (d) {
      if (d[1] === "end") {
        const top = stack.pop();
        if (!top || top.name !== d[2]) fail(`template: @end ${d[2]} without a matching @if`);
      } else {
        if (!(d[2] in flags)) fail(`template: unknown flag ${d[2]}`);
        stack.push({ name: d[2], on: d[1] === "if" ? !!flags[d[2]] : !flags[d[2]] });
      }
      continue;
    }
    if (stack.every((s) => s.on)) out.push(line.replace(/\{\{([A-Z0-9_]+)\}\}/g, (_, k) => { if (!(k in vars)) fail(`template: no value for {{${k}}}`); return vars[k]; }));
  }
  if (stack.length) fail(`template: @if ${stack.at(-1).name} is never closed`);
  const text = out.join("\n");
  if (text.includes("{{")) fail("template: an unfilled {{ remains");
  return text;
}

const url = (version, name) => `https://github.com/${REPO}/releases/download/v${version}/${name}`;

/**
 * The files to write, as { path (relative to the output folder), text }, for the given assets.
 * `only` is "brew", "winget" or null (both). Throws UserError if a needed asset is missing or not signed.
 */
export function generate({ version, assets, allowUnsigned = false, only = null, wingetId = DEFAULT_WINGET_ID, templates }) {
  if (!WINGET_ID_RE.test(wingetId)) fail(`'${wingetId}' is not a winget PackageIdentifier (Publisher.Package)`);
  const notes = [];
  const needSigned = (a, what) => {
    if (!a.signed && !allowUnsigned) fail(`refusing to describe ${a.name} in ${what}: it is not signed (a dry run or unsigned-draft file). Use the signed release's checksums, or --allow-unsigned for a check that is not for publishing.`);
  };
  const files = [];
  const anyUnsigned = [];
  const header = () => (anyUnsigned.length
    ? "GENERATED FROM UNSIGNED FILES WITH --allow-unsigned: NOT FOR PUBLISHING OR SUBMITTING"
    : `Generated by scripts/gen-package-manifests.mjs for deskhand v${version}; read before submitting.`);

  if (only !== "winget") {
    const mac = assets.macos ?? fail("the formula needs the macOS zip: no deskhand-<version>-macos[-unsigned].zip.sha256");
    needSigned(mac, "the Homebrew formula");
    if (!mac.signed) anyUnsigned.push(mac.name);
    let lin = assets.linux;
    if (lin && !lin.signed && !allowUnsigned) { notes.push(`Linux left out of the formula: ${lin.name} has no detached signature (.asc) beside its checksum`); lin = undefined; }
    if (lin && !lin.signed) anyUnsigned.push(lin.name);
    const vars = { HEADER: "", VERSION: version, MACOS_URL: url(version, mac.name), MACOS_SHA256: mac.sha256, LINUX_URL: lin ? url(version, lin.name) : "", LINUX_SHA256: lin?.sha256 ?? "" };
    files.push({ path: "Formula/deskhand.rb", vars, template: templates.formula, flags: { linux: !!lin } });
  }
  if (only !== "brew") {
    const win = assets.windows ?? fail("the winget manifests need the Windows zip: no deskhand-<version>-windows-x86_64[-unsigned].zip.sha256");
    needSigned(win, "the winget manifests");
    if (!win.signed) anyUnsigned.push(win.name);
    const vars = { HEADER: "", VERSION: version, WINGET_ID: wingetId, WINDOWS_URL: url(version, win.name), WINDOWS_SHA256: win.sha256.toUpperCase(), WINDOWS_FOLDER: win.name.replace(/\.zip$/, "") };
    const [publisher, ...rest] = wingetId.split(".");
    const dir = `winget/manifests/${publisher[0].toLowerCase()}/${publisher}/${rest.join("/")}/${version}`;
    for (const [suffix, tpl] of [["", templates.wingetVersion], [".installer", templates.wingetInstaller], [".locale.en-US", templates.wingetLocale]]) {
      files.push({ path: `${dir}/${wingetId}${suffix}.yaml`, vars, template: tpl, flags: {} });
    }
  }
  const h = header();
  return { files: files.map((f) => ({ path: f.path, text: render(f.template, { ...f.vars, HEADER: h }, f.flags).replace(/^\n+/, "").replace(/\n*$/, "\n") })), notes, unsigned: anyUnsigned };
}

export function loadTemplates(root = ROOT) {
  const read = (p) => readFileSync(join(root, p), "utf8");
  return {
    formula: read("Formula/deskhand.rb.template"),
    wingetVersion: read("packaging/winget/deskhand.yaml.template"),
    wingetInstaller: read("packaging/winget/deskhand.installer.yaml.template"),
    wingetLocale: read("packaging/winget/deskhand.locale.en-US.yaml.template"),
  };
}

// ---- validation: what can be checked without brew or winget ----

export const rubyAvailable = () => spawnSync("ruby", ["-e", "require 'yaml'; require 'json'"], { encoding: "utf8" }).status === 0;

/** `ruby -c` on a Ruby source. Returns the problem text, or null when the syntax is fine. */
export function rubySyntaxProblem(text) {
  const r = spawnSync("ruby", ["-c"], { input: text, encoding: "utf8" });
  return r.status === 0 ? null : `${r.stdout}${r.stderr}`.trim() || "ruby -c failed";
}

/** Parses YAML with Ruby's Psych (safe_load) and returns the data, or throws a UserError with the parser's message. */
export function parseYaml(text) {
  const r = spawnSync("ruby", ["-ryaml", "-rjson", "-e", "puts JSON.generate(YAML.safe_load($stdin.read))"], { input: text, encoding: "utf8" });
  if (r.status !== 0) fail(`not valid YAML: ${r.stderr.trim()}`);
  return JSON.parse(r.stdout);
}

const SHA_UPPER = /^[A-F0-9]{64}$/;
const WINGET_PUBLISHER_FILE = /^(?<id>.+?)(?<kind>\.installer|\.locale\.en-US)?\.yaml$/;

/** Problems with a generated output folder, as an array of strings (empty: fine as far as this can tell). Needs ruby. */
export function validateOutput(out, { version, wingetId = DEFAULT_WINGET_ID, only = null } = {}) {
  const problems = [];
  const p = (m) => problems.push(m);
  if (only !== "winget") {
    const f = join(out, "Formula/deskhand.rb");
    if (!existsSync(f)) p("Formula/deskhand.rb was not written");
    else {
      const text = readFileSync(f, "utf8");
      const bad = rubySyntaxProblem(text);
      if (bad) p(`Formula/deskhand.rb: Ruby syntax: ${bad}`);
      if (!/^class Deskhand < Formula$/m.test(text)) p("Formula/deskhand.rb: no `class Deskhand < Formula`");
      const urls = [...text.matchAll(/^\s+url "([^"]+)"$/gm)].map((m) => m[1]);
      const shas = [...text.matchAll(/^\s+sha256 "([^"]+)"$/gm)].map((m) => m[1]);
      if (urls.length < 2 || urls.length !== shas.length) p(`Formula/deskhand.rb: ${urls.length} url lines and ${shas.length} sha256 lines`);
      for (const u of urls) if (!u.startsWith(`https://github.com/${REPO}/releases/download/v${version}/deskhand-${version}-`)) p(`Formula/deskhand.rb: unexpected url ${u}`);
      for (const s of shas) if (!/^[a-f0-9]{64}$/.test(s)) p(`Formula/deskhand.rb: sha256 is not 64 lowercase hex digits: ${s}`);
      for (const need of ["desc ", "homepage ", "license ", "def install", "test do"]) if (!text.includes(need)) p(`Formula/deskhand.rb: missing ${need.trim()}`);
      if (text.includes("{{") || /^\s*#\s*@/m.test(text)) p("Formula/deskhand.rb: an unfilled placeholder or a directive remains");
    }
  }
  if (only !== "brew") {
    const [publisher, ...rest] = wingetId.split(".");
    const dir = join(out, "winget/manifests", publisher[0].toLowerCase(), publisher, ...rest, version);
    const want = [`${wingetId}.yaml`, `${wingetId}.installer.yaml`, `${wingetId}.locale.en-US.yaml`];
    const have = existsSync(dir) ? readdirSync(dir).sort() : [];
    if (JSON.stringify(have) !== JSON.stringify([...want].sort())) p(`winget: expected exactly ${want.join(", ")} in ${dir}; found ${have.join(", ") || "nothing"}`);
    else {
      const docs = {};
      for (const name of want) {
        const text = readFileSync(join(dir, name), "utf8");
        if (text.includes("{{") || /^\s*#\s*@/m.test(text)) p(`${name}: an unfilled placeholder or a directive remains`);
        try { docs[WINGET_PUBLISHER_FILE.exec(name).groups.kind ?? ""] = parseYaml(text); } catch (e) { p(`${name}: ${e.message}`); }
      }
      const [ver, inst, loc] = [docs[""], docs[".installer"], docs[".locale.en-US"]];
      if (ver && inst && loc) {
        const req = (doc, label, keys) => { for (const k of keys) if (doc[k] === undefined || doc[k] === null || doc[k] === "") p(`${label}: missing ${k}`); };
        req(ver, "version manifest", ["PackageIdentifier", "PackageVersion", "DefaultLocale", "ManifestType", "ManifestVersion"]);
        req(inst, "installer manifest", ["PackageIdentifier", "PackageVersion", "Installers", "ManifestType", "ManifestVersion"]);
        req(loc, "locale manifest", ["PackageIdentifier", "PackageVersion", "PackageLocale", "Publisher", "PackageName", "License", "ShortDescription", "ManifestType", "ManifestVersion"]);
        if (ver.ManifestType !== "version") p(`version manifest: ManifestType is ${ver.ManifestType}`);
        if (inst.ManifestType !== "installer") p(`installer manifest: ManifestType is ${inst.ManifestType}`);
        if (loc.ManifestType !== "defaultLocale") p(`locale manifest: ManifestType is ${loc.ManifestType}`);
        if (ver.DefaultLocale !== loc.PackageLocale) p("DefaultLocale and PackageLocale differ");
        for (const [label, d] of [["version", ver], ["installer", inst], ["locale", loc]]) {
          if (d.PackageIdentifier !== wingetId) p(`${label} manifest: PackageIdentifier ${d.PackageIdentifier} is not ${wingetId}`);
          if (String(d.PackageVersion) !== version) p(`${label} manifest: PackageVersion ${d.PackageVersion} is not ${version}`);
          if (String(d.ManifestVersion) !== "1.6.0") p(`${label} manifest: ManifestVersion ${d.ManifestVersion}`);
        }
        if (!Array.isArray(inst.Installers) || inst.Installers.length === 0) p("installer manifest: Installers is empty");
        else for (const i of inst.Installers) {
          if (!["x86", "x64", "arm", "arm64", "neutral"].includes(i.Architecture)) p(`installer: Architecture ${i.Architecture}`);
          if (!/^https:\/\/github\.com\//.test(i.InstallerUrl ?? "")) p(`installer: InstallerUrl ${i.InstallerUrl}`);
          if (!SHA_UPPER.test(i.InstallerSha256 ?? "")) p(`installer: InstallerSha256 must be 64 hex digits, upper case: ${i.InstallerSha256}`);
          if ((i.InstallerType ?? inst.InstallerType) !== "zip") p("installer: InstallerType is not zip");
        }
        if (inst.NestedInstallerType !== "portable") p("installer manifest: NestedInstallerType is not portable");
        const nested = inst.NestedInstallerFiles ?? [];
        if (nested.length !== 1 || !/^deskhand-[^\\/]+\\deskhand\.exe$/.test(nested[0].RelativeFilePath ?? "") || nested[0].PortableCommandAlias !== "deskhand") p(`installer manifest: NestedInstallerFiles ${JSON.stringify(nested)}`);
        else if (inst.Installers?.[0] && !(inst.Installers[0].InstallerUrl ?? "").endsWith(`${nested[0].RelativeFilePath.split("\\")[0]}.zip`)) p("installer manifest: the nested folder is not the zip's name");
        if ((loc.ShortDescription ?? "").length > 256) p("locale manifest: ShortDescription is over 256 characters");
        if (!/^[a-z0-9][a-z0-9._-]*$/.test(String(loc.Moniker ?? "x"))) p("locale manifest: Moniker");
        if (!(loc.Tags ?? []).every((t) => /^[a-z0-9-]+$/.test(t))) p("locale manifest: Tags must be lower case words");
      }
    }
  }
  return problems;
}

function usage() {
  console.error("usage: node scripts/gen-package-manifests.mjs --checksums DIR --out DIR [--version X.Y.Z] [--only brew|winget] [--winget-id Publisher.Package] [--allow-unsigned] [--check]");
  return 2;
}

function cargoVersion() {
  const m = /^version = "(.*)"$/m.exec(readFileSync(join(ROOT, "crates/cli/Cargo.toml"), "utf8"));
  if (!m) fail("cannot read the version from crates/cli/Cargo.toml: pass --version");
  return m[1];
}

function main(argv) {
  const o = { allowUnsigned: false, check: false, only: null, wingetId: DEFAULT_WINGET_ID };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const val = () => (i + 1 < argv.length ? argv[++i] : null);
    if (a === "--checksums") o.checksums = val();
    else if (a === "--out") o.out = val();
    else if (a === "--version") o.version = val();
    else if (a === "--only") o.only = val();
    else if (a === "--winget-id") o.wingetId = val();
    else if (a === "--allow-unsigned") o.allowUnsigned = true;
    else if (a === "--check") o.check = true;
    else return usage();
  }
  if (!o.checksums || !o.out || (o.only !== null && o.only !== "brew" && o.only !== "winget") || !o.wingetId) return usage();
  try {
    const version = o.version ?? cargoVersion();
    const assets = parseChecksums(resolve(o.checksums), version);
    const { files, notes, unsigned } = generate({ version, assets, allowUnsigned: o.allowUnsigned, only: o.only, wingetId: o.wingetId, templates: loadTemplates() });
    const out = resolve(o.out);
    for (const f of files) {
      const target = join(out, f.path);
      mkdirSync(dirname(target), { recursive: true });
      writeFileSync(target, f.text);
      console.log(`wrote ${f.path}`);
    }
    for (const n of notes) console.log(`note: ${n}`);
    if (unsigned.length) console.log(`WARNING: generated from unsigned files (${unsigned.join(", ")}); not for publishing.`);
    if (o.check) {
      if (!rubyAvailable()) fail("--check needs ruby (for `ruby -c` and a YAML parser) and it is not on PATH");
      const problems = validateOutput(out, { version, wingetId: o.wingetId, only: o.only });
      if (problems.length) { for (const p of problems) console.error(`check failed: ${p}`); return 1; }
      console.log("checked: the formula parses as Ruby; the winget files parse as YAML and have their required keys. (brew audit and winget validate were not run.)");
    }
    return 0;
  } catch (e) {
    if (!(e instanceof UserError)) throw e;
    console.error(`error: ${e.message}`);
    return 1;
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exit(main(process.argv.slice(2)));
