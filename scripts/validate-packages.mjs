#!/usr/bin/env node
// Validates the package definitions that are prepared but not published (roadmap R8.2 and R8.3): the Homebrew
// formula, the winget manifests and the npm launcher. Read-only: it publishes, submits and pushes nothing, needs no
// token, and downloads nothing (one exception, with `--only brew` or `--all`: see the brew step).
//
//   node scripts/validate-packages.mjs [--only STEP[,STEP...] | --all] [--checksums DIR] [--keep DIR]
//                                      [--skip-missing] [--online]
//
// Steps (default: gen, schema, npm; they need only Node and Ruby):
//   gen     generate the formula and the winget manifests from a release's checksums with --allow-unsigned (default
//           input: scripts/test/fixtures/dry-run-checksums, the shape of a dry run's output with made-up hashes) and run
//           the generator's own --check (Ruby syntax, YAML parse, required keys).
//   schema  check the three winget files against the Microsoft JSON schemas pinned in packaging/winget/schemas/
//           (hash-checked first) with scripts/lib/json-schema.mjs. This is the stand-in for `winget validate` on a
//           machine without winget; it is a stricter-than-nothing check, not the same program (docs/packaging-validation.md).
//   npm     `npm pack` the launcher, check the tarball's file list, install the tarball into a throwaway prefix
//           (DESKHAND_SKIP_DOWNLOAD=1, so no binary is downloaded) and run the installed `deskhand` launcher against
//           stand-in binaries: no binary (exit 127), node as the binary (`--version`, exit codes, stdin to stdout, a
//           missing file: exit 126).
//   brew    OPT-IN, needs Homebrew. Makes a throwaway local tap (`brew tap-new --no-git deskhand-ci/validate`, never a
//           git repository, never pushed), copies the generated formula in, runs `brew style` and
//           `brew audit --strict --formula`, then removes the tap. Installs no package, BUT it works inside your real Homebrew
//           prefix: `brew tap-new` creates the tap under it (removed at the end), and `brew style` may install rubocop gems into
//           Homebrew's own vendor folder (they stay). Only the trust list is kept in the temp folder. Prefer CI for this step. `--online` adds `--online` to
//           the audit (it fetches the URLs, which only works for a real signed release, not for fixtures).
//   winget  OPT-IN, needs winget.exe (Windows): `winget validate --manifest <generated folder>`.
//
// `--only brew` or `--only winget` on a machine without the tool FAILS (exit 1), so a CI job cannot go green by
// checking nothing; `--skip-missing` turns that into a loud SKIP for a developer machine. Exit 0 when every selected
// step passed or was skipped, 1 on any failure, 2 on bad arguments. No dependencies (Node 18+); `ruby` for gen/schema.
import { readFileSync, realpathSync, readdirSync, mkdtempSync, mkdirSync, rmSync, existsSync, cpSync, writeFileSync } from "node:fs";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { createHash } from "node:crypto";
import { parseYaml, rubyAvailable, DEFAULT_WINGET_ID } from "./gen-package-manifests.mjs";
import { validate } from "./lib/json-schema.mjs";
import { createRequire } from "node:module";

const { targetFor } = createRequire(import.meta.url)("../npm/lib/targets.js");

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
export const FIXTURE_CHECKSUMS = join(ROOT, "scripts/test/fixtures/dry-run-checksums");
export const SCHEMA_DIR = join(ROOT, "packaging/winget/schemas");
export const BREW_TAP = "deskhand-ci/validate";
const TAP_MARKER = ".deskhand-validate-packages";
const WIN = process.platform === "win32";

const STEPS = ["gen", "schema", "npm", "brew", "winget"];
const DEFAULT_STEPS = ["gen", "schema", "npm"];

/** Runs a program; on Windows .cmd shims (npm) need a shell, so every argument is quoted there. */
export function run(cmd, args, { cwd, env, input, timeout = 300_000 } = {}) {
  const base = { ...process.env };
  for (const k of Object.keys(base)) if (k.startsWith("DESKHAND_")) delete base[k];
  const opts = { cwd, env: { ...base, ...env }, input, encoding: "utf8", timeout };
  const r = WIN && /^(npm|npx)$/.test(cmd)
    ? spawnSync(`${cmd}.cmd`, args.map((a) => `"${a}"`), { ...opts, shell: true })
    : spawnSync(cmd, args, opts);
  return { status: r.status, signal: r.signal, stdout: r.stdout ?? "", stderr: r.stderr ?? "", error: r.error };
}

const tail = (s, n = 40) => s.trim().split("\n").slice(-n).join("\n");
const has = (cmd, args = ["--version"]) => { const r = run(cmd, args, { timeout: 60_000 }); return !r.error && r.status === 0; };
const sha256 = (file) => createHash("sha256").update(readFileSync(file)).digest("hex");

/** Writes the manifests for `only` ("brew", "winget" or null for both) into `out`. Returns { ok, log }. */
function generate(out, checksums, only) {
  const args = [join(ROOT, "scripts/gen-package-manifests.mjs"), "--checksums", checksums, "--out", out, "--allow-unsigned", "--check"];
  if (only) args.push("--only", only);
  const r = run(process.execPath, args);
  return { ok: r.status === 0, log: `${r.stdout}${r.stderr}`.trim() };
}

export function wingetDir(out, version, wingetId = DEFAULT_WINGET_ID) {
  const [publisher, ...rest] = wingetId.split(".");
  return join(out, "winget/manifests", publisher[0].toLowerCase(), publisher, ...rest, version);
}

// ---- step: gen ----
function stepGen(ctx) {
  if (!rubyAvailable()) return { status: "fail", lines: ["ruby is not on PATH (the generator's --check needs it for Ruby syntax and YAML parsing)"] };
  const g = generate(ctx.out, ctx.checksums, null);
  ctx.generated = g.ok;
  return { status: g.ok ? "pass" : "fail", lines: g.log.split("\n") };
}

// ---- step: schema ----
/** Hash-checks the pinned schemas against packaging/winget/schemas/SHA256SUMS. Returns problems. */
export function pinnedSchemaProblems(dir = SCHEMA_DIR) {
  const problems = [];
  const lines = readFileSync(join(dir, "SHA256SUMS"), "utf8").split("\n").filter(Boolean);
  const listed = new Set();
  for (const l of lines) {
    const m = /^([0-9a-f]{64})  (\S+)$/.exec(l);
    if (!m) { problems.push(`SHA256SUMS: bad line '${l}'`); continue; }
    listed.add(m[2]);
    if (!existsSync(join(dir, m[2]))) problems.push(`${m[2]}: listed in SHA256SUMS but missing`);
    else if (sha256(join(dir, m[2])) !== m[1]) problems.push(`${m[2]}: does not match SHA256SUMS (the pinned schema was edited)`);
  }
  for (const f of readdirSync(dir)) if (/^manifest\..*\.json$/.test(f) && !listed.has(f)) problems.push(`${f}: not listed in SHA256SUMS`);
  return problems;
}

/** Validates the three winget files in `dir` against the pinned schemas. Returns problems (empty: valid). */
export function wingetSchemaProblems(dir, schemaDir = SCHEMA_DIR) {
  const problems = [];
  const byType = { version: "manifest.version.1.6.0.json", installer: "manifest.installer.1.6.0.json", defaultLocale: "manifest.defaultLocale.1.6.0.json" };
  const seen = new Set();
  for (const name of readdirSync(dir).filter((n) => n.endsWith(".yaml")).sort()) {
    let doc;
    try { doc = parseYaml(readFileSync(join(dir, name), "utf8")); } catch (e) { problems.push(`${name}: ${e.message}`); continue; }
    const file = byType[doc?.ManifestType];
    if (!file) { problems.push(`${name}: ManifestType ${JSON.stringify(doc?.ManifestType)} has no pinned schema`); continue; }
    seen.add(doc.ManifestType);
    const schema = JSON.parse(readFileSync(join(schemaDir, file), "utf8"));
    for (const p of validate(schema, doc)) problems.push(`${name}: ${p}`);
  }
  for (const t of Object.keys(byType)) if (!seen.has(t)) problems.push(`no ${t} manifest in ${dir}`);
  return problems;
}

function stepSchema(ctx) {
  const lines = [];
  const pin = pinnedSchemaProblems();
  if (pin.length) return { status: "fail", lines: pin };
  lines.push("pinned schemas match packaging/winget/schemas/SHA256SUMS");
  if (!ctx.generated) {
    if (!rubyAvailable()) return { status: "fail", lines: [...lines, "ruby is not on PATH (needed to read the YAML)"] };
    const g = generate(ctx.out, ctx.checksums, null);
    if (!g.ok) return { status: "fail", lines: [...lines, "the generator failed:", g.log] };
    ctx.generated = true;
  }
  const dir = wingetDir(ctx.out, ctx.version);
  const problems = wingetSchemaProblems(dir);
  if (problems.length) return { status: "fail", lines: [...lines, ...problems] };
  lines.push(`the three winget manifests in ${dir} validate against the 1.6.0 version, installer and defaultLocale schemas`);
  return { status: "pass", lines };
}

// ---- step: npm ----
/** The files the npm launcher's tarball must hold, from npm/package.json's "files" plus package.json itself. */
export function expectedPackFiles(npmDir) {
  const out = ["package.json", "README.md"];
  for (const dir of ["bin", "lib"]) for (const f of readdirSync(join(npmDir, dir))) out.push(`${dir}/${f}`);
  return out.sort();
}

function stepNpm(ctx) {
  const lines = [];
  const npmDir = join(ROOT, "npm");
  const pkg = JSON.parse(readFileSync(join(npmDir, "package.json"), "utf8"));
  const work = join(ctx.work, "npm");
  const packDir = join(work, "pack");
  const prefix = join(work, "prefix");
  mkdirSync(packDir, { recursive: true });
  mkdirSync(prefix, { recursive: true });
  const npmEnv = { npm_config_cache: join(work, "cache"), npm_config_update_notifier: "false", npm_config_audit: "false", npm_config_fund: "false" };

  const pack = run("npm", ["pack", "--json", "--ignore-scripts", "--pack-destination", packDir], { cwd: npmDir, env: npmEnv });
  if (pack.status !== 0) return { status: "fail", lines: ["npm pack failed:", tail(pack.stderr || pack.stdout)] };
  let meta;
  try { meta = JSON.parse(pack.stdout)[0]; } catch { return { status: "fail", lines: ["npm pack --json printed something else:", tail(pack.stdout)] }; }
  const got = meta.files.map((f) => f.path.replace(/\\/g, "/")).sort();
  const want = expectedPackFiles(npmDir);
  if (JSON.stringify(got) !== JSON.stringify(want)) return { status: "fail", lines: [`tarball files differ from package.json "files"`, `  want: ${want.join(", ")}`, `  got:  ${got.join(", ")}`] };
  lines.push(`npm pack: ${meta.filename}, ${got.length} files (${got.join(", ")})`);

  const tarball = join(packDir, meta.filename);
  // npm 11.x blocks a dependency's install scripts unless the project's package.json lists it in "allowScripts"; a
  // tarball is keyed by its resolved `file:` spec, not by name (older npm ignores the field). Without the approval the
  // launcher's postinstall never runs (docs/packaging-validation.md, "npm 11 and install scripts").
  // The key is the spec exactly as npm resolves the path given on the command line (not its realpath: on a Mac the temp
  // folder sits behind a /var -> /private/var link and only the unresolved spelling matches); the other spellings cost nothing.
  const real = realpathSync(tarball);
  const keys = new Set([tarball, real].flatMap((t) => [`file:${t}`, `file:${t.replace(/\\/g, "/")}`]));
  const allowScripts = Object.fromEntries([...keys].map((k) => [k, true]));
  writeFileSync(join(prefix, "package.json"), JSON.stringify({ name: "deskhand-validate-prefix", private: true, allowScripts }));
  const inst = run("npm", ["install", "--offline", "--foreground-scripts", "--prefix", prefix, "--no-package-lock", tarball], { env: { ...npmEnv, DESKHAND_SKIP_DOWNLOAD: "1" } });
  if (inst.status !== 0) return { status: "fail", lines: [...lines, "npm install of the tarball failed:", tail(inst.stderr || inst.stdout)] };
  const installLog = `${inst.stdout}${inst.stderr}`;
  if (!installLog.includes("DESKHAND_SKIP_DOWNLOAD is set, not downloading")) return { status: "fail", lines: [...lines, "the postinstall hook did not run (its DESKHAND_SKIP_DOWNLOAD message is missing):", tail(installLog)] };
  lines.push("npm install <tarball> into a throwaway prefix: ok, postinstall ran and skipped the download");

  const pkgDir = join(prefix, "node_modules", pkg.name);
  const installed = JSON.parse(readFileSync(join(pkgDir, "package.json"), "utf8"));
  if (installed.version !== pkg.version) return { status: "fail", lines: [...lines, `installed version ${installed.version} is not ${pkg.version}`] };
  const shim = join(prefix, "node_modules/.bin", WIN ? "deskhand.cmd" : "deskhand");
  if (!existsSync(shim)) return { status: "fail", lines: [...lines, `npm did not link the bin: ${shim} does not exist`] };
  // POSIX: run the symlink npm made (this proves the #! line and the executable bit). Windows: run the script with node.
  const launcher = (args, opts = {}) => (WIN ? run(process.execPath, [join(pkgDir, "bin/deskhand.js"), ...args], opts) : run(shim, args, opts));

  const fails = [];
  const expect = (label, r, { code, stdout, stderr }) => {
    const prob = [];
    if (r.error) prob.push(`could not run: ${r.error.message}`);
    if (r.status !== code) prob.push(`exit ${r.status}${r.signal ? ` (${r.signal})` : ""}, want ${code}`);
    if (stdout !== undefined && r.stdout.replace(/\r\n/g, "\n") !== stdout) prob.push(`stdout ${JSON.stringify(r.stdout)}, want ${JSON.stringify(stdout)}`);
    for (const s of [].concat(stderr ?? [])) if (!r.stderr.includes(s)) prob.push(`stderr lacks ${JSON.stringify(s)}: ${JSON.stringify(tail(r.stderr, 5))}`);
    if (prob.length) fails.push(`${label}: ${prob.join("; ")}`);
    else lines.push(`launcher ${label}: ok`);
  };
  // 1. No binary downloaded and no DESKHAND_BIN: the launcher says so and exits 127, printing nothing on stdout. Only macOS
  // has a release binary (npm/lib/targets.js): there the text names the missing file and `npm rebuild deskhand`, on any
  // other platform it says there is no prebuilt binary and points at the source build.
  const supported = (() => { try { targetFor(process.platform, process.arch); return true; } catch { return false; } })();
  expect(`without a binary exits 127 and says what to do (${supported ? "a supported platform" : `no release binary for ${process.platform}/${process.arch}`})`, launcher(["--version"]),
    { code: 127, stdout: "", stderr: supported ? ["deskhand: no deskhand binary at", "npm rebuild deskhand", "DESKHAND_BIN"] : ["deskhand: no prebuilt deskhand for", "cargo build --release -p deskhand-cli"] });
  // 2-4. node stands in for the binary (the launcher only has to start it with the same arguments, stdio and exit code).
  const asNode = { env: { DESKHAND_BIN: process.execPath } };
  expect("`--version` reaches the binary (stdout and exit 0)", launcher(["--version"], asNode), { code: 0, stdout: `${process.version}\n` });
  expect("an exit code of 7 comes back as 7", launcher(["-e", "process.exit(7)"], asNode), { code: 7 });
  expect("stdin reaches the binary and its stdout comes back", launcher(["-e", "process.stdin.pipe(process.stdout)"], { ...asNode, input: "ping\n" }), { code: 0, stdout: "ping\n" });
  // 5. DESKHAND_BIN names a file that is not there: 126 and a message.
  expect("a missing DESKHAND_BIN file exits 126", launcher(["--version"], { env: { DESKHAND_BIN: join(work, "no-such-binary") } }), { code: 126, stderr: ["cannot run"] });
  if (fails.length) return { status: "fail", lines: [...lines, ...fails] };
  return { status: "pass", lines };
}

// ---- step: brew ----
function brewEnv() {
  return { HOMEBREW_NO_AUTO_UPDATE: "1", HOMEBREW_NO_ANALYTICS: "1", HOMEBREW_NO_ENV_HINTS: "1", HOMEBREW_NO_INSTALL_CLEANUP: "1" };
}

function stepBrew(ctx) {
  const lines = [];
  if (!has("brew")) return { status: "missing", lines: ["`brew` is not on PATH"] };
  const out = join(ctx.work, "brew-out");
  const g = generate(out, ctx.checksums, "brew");
  if (!g.ok) return { status: "fail", lines: ["the generator failed:", g.log] };
  // Homebrew refuses to load a formula from a tap it has not been told to trust (`brew trust`). The trust list is a file in
  // $XDG_CONFIG_HOME/homebrew, so it is pointed at the work folder: the real ~/.homebrew/trust.json is never written.
  const env = { ...brewEnv(), XDG_CONFIG_HOME: join(ctx.work, "brew-config") };
  const repo = (tap) => run("brew", ["--repository", tap], { env });
  const tapDir = repo(BREW_TAP).stdout.trim();
  if (tapDir && existsSync(tapDir)) {
    if (!existsSync(join(tapDir, TAP_MARKER))) return { status: "fail", lines: [`the tap ${BREW_TAP} already exists at ${tapDir} and was not made by this script (or an earlier run stopped before it could mark it): not touching it. If it is a leftover of this script, run \`brew untap ${BREW_TAP}\` and try again`] };
    run("brew", ["untap", BREW_TAP], { env }); // left over from an earlier run of this script
  }
  const mk = run("brew", ["tap-new", "--no-git", BREW_TAP], { env });
  if (mk.status !== 0) return { status: "fail", lines: ["brew tap-new failed:", tail(mk.stderr || mk.stdout)] };
  const dir = repo(BREW_TAP).stdout.trim();
  let status = "pass";
  try {
    writeFileSync(join(dir, TAP_MARKER), "made by scripts/validate-packages.mjs; safe to delete\n");
    mkdirSync(join(dir, "Formula"), { recursive: true });
    cpSync(join(out, "Formula/deskhand.rb"), join(dir, "Formula/deskhand.rb"));
    lines.push(`local tap ${BREW_TAP} at ${dir} (no git, never pushed); formula copied in`);
    const formula = `${BREW_TAP}/deskhand`;
    const trust = run("brew", ["trust", "--formula", formula], { env });
    lines.push(`$ brew trust --formula ${formula}  (trust list kept in the work folder)  ->  exit ${trust.status}`);
    if (trust.status !== 0) { status = "fail"; lines.push(tail(`${trust.stdout}${trust.stderr}`)); return { status, lines }; }
    const style = run("brew", ["style", formula], { env });
    lines.push(`$ brew style ${formula}  ->  exit ${style.status}`, style.status === 0 ? "(output left out: brew style installs rubocop gems first, and prints no offenses)" : tail(`${style.stdout}${style.stderr}`, 60));
    if (style.status !== 0) status = "fail";
    const auditArgs = ["audit", "--strict", ...(ctx.online ? ["--online"] : []), "--formula", formula];
    const audit = run("brew", auditArgs, { env });
    lines.push(`$ brew ${auditArgs.join(" ")}  ->  exit ${audit.status}`, tail(`${audit.stdout}${audit.stderr}`));
    if (audit.status !== 0) status = "fail";
    if (status === "pass") {
      // Mutation check: formulae broken on purpose must be REFUSED by the same audit, or a green audit proves nothing. In
      // a third-party tap Homebrew skips some core-only checks (CI showed that a missing `license` line is NOT refused), so
      // several breakages are tried and the result of each is printed. Every one but the license must be refused; the
      // generator's own --check (step gen) is what holds the license line.
      const f = join(dir, "Formula/deskhand.rb");
      const good = readFileSync(f, "utf8");
      const MUTANTS = [
        ["no license line", (t) => t.split("\n").filter((l) => !/^\s*license /.test(l)).join("\n"), false],
        ["no desc line", (t) => t.split("\n").filter((l) => !/^\s*desc /.test(l)).join("\n")],
        ["description that starts with an article and ends with a full stop", (t) => t.replace(/desc "([^"]*)"/, 'desc "A $1."')],
        ["download URL over plain http", (t) => t.replace(/url "https:/, 'url "http:')],
        ["sha256 that is too short", (t) => t.replace(/sha256 "([a-f0-9]{60})[a-f0-9]{4}"/, 'sha256 "$1"')],
        ["no test block", (t) => t.replace(/\n  test do[\s\S]*?\n  end\n/, "\n")],
        ["class name that does not match the file", (t) => t.replace("class Deskhand < Formula", "class Deskhandx < Formula")],
      ];
      for (const [name, edit, mustRefuse = true] of MUTANTS) {
        const bad = edit(good);
        if (bad === good) { status = "fail"; lines.push(`mutation check '${name}' changed nothing: the check is stale`); continue; }
        writeFileSync(f, bad);
        const r = run("brew", ["audit", "--strict", "--formula", formula], { env });
        lines.push(`mutation check, ${name}  ->  brew audit exit ${r.status}${r.status === 0 ? (mustRefuse ? " (NOT refused: FAIL)" : " (not refused: a known blind spot of the offline audit in a third-party tap)") : " (refused)"}`);
        if (r.status === 0 && mustRefuse) status = "fail";
      }
      writeFileSync(f, good);
    }
  } finally {
    const un = run("brew", ["untap", BREW_TAP], { env });
    if (un.status !== 0 && existsSync(dir) && existsSync(join(dir, TAP_MARKER))) rmSync(dir, { recursive: true, force: true });
    lines.push(`removed the local tap ${BREW_TAP}`);
  }
  return { status, lines };
}

// ---- step: winget ----
function stepWinget(ctx) {
  if (!has("winget")) return { status: "missing", lines: ["`winget` is not on PATH (it ships with Windows 10 and 11; GitHub's Windows Server runners may not have it)"] };
  const v = run("winget", ["--version"]);
  if (!ctx.generated) {
    const g = generate(ctx.out, ctx.checksums, null);
    if (!g.ok) return { status: "fail", lines: ["the generator failed:", g.log] };
    ctx.generated = true;
  }
  const dir = wingetDir(ctx.out, ctx.version);
  const r = run("winget", ["validate", "--manifest", dir]);
  const lines = [`winget ${v.stdout.trim()}`, `$ winget validate --manifest ${dir}  ->  exit ${r.status}`, tail(`${r.stdout}${r.stderr}`)];
  if (r.status !== 0) return { status: "fail", lines };
  // Mutation check: a copy with the installer's URL and hash removed must be REFUSED, or `winget validate` here proves nothing.
  const broken = join(ctx.work, "winget-broken");
  cpSync(dir, broken, { recursive: true });
  const inst = join(broken, `${DEFAULT_WINGET_ID}.installer.yaml`);
  writeFileSync(inst, readFileSync(inst, "utf8").split("\n").filter((l) => !/InstallerUrl:|InstallerSha256:/.test(l)).join("\n"));
  const b = run("winget", ["validate", "--manifest", broken]);
  lines.push(`mutation check: the same folder without InstallerUrl and InstallerSha256  ->  exit ${b.status} (must not be 0)`);
  if (b.status === 0) return { status: "fail", lines: [...lines, "winget validate accepted a manifest with no installer URL or hash: its answer cannot be trusted"] };
  return { status: "pass", lines };
}

const RUNNERS = { gen: stepGen, schema: stepSchema, npm: stepNpm, brew: stepBrew, winget: stepWinget };

function usage() {
  console.error("usage: node scripts/validate-packages.mjs [--only gen,schema,npm,brew,winget | --all] [--checksums DIR] [--keep DIR] [--skip-missing] [--online]");
  return 2;
}

function cargoVersion() {
  const m = /^version = "(.*)"$/m.exec(readFileSync(join(ROOT, "crates/cli/Cargo.toml"), "utf8"));
  return m?.[1];
}

export function main(argv) {
  const o = { steps: DEFAULT_STEPS, checksums: FIXTURE_CHECKSUMS, keep: null, skipMissing: false, online: false };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const val = () => (i + 1 < argv.length ? argv[++i] : null);
    if (a === "--only") { const v = val(); if (!v) return usage(); o.steps = v.split(","); }
    else if (a === "--all") o.steps = STEPS;
    else if (a === "--checksums") { o.checksums = val(); if (!o.checksums) return usage(); }
    else if (a === "--keep") { o.keep = val(); if (!o.keep) return usage(); }
    else if (a === "--skip-missing") o.skipMissing = true;
    else if (a === "--online") o.online = true;
    else return usage();
  }
  if (o.steps.some((s) => !STEPS.includes(s))) return usage();
  const version = cargoVersion();
  if (!version) { console.error("cannot read the version from crates/cli/Cargo.toml"); return 1; }

  const work = o.keep ? resolve(o.keep) : mkdtempSync(join(tmpdir(), "dh-validate-pkgs-"));
  if (o.keep) {
    if (existsSync(work) && readdirSync(work).length) { console.error(`--keep ${work}: the folder is not empty`); return 2; }
    mkdirSync(work, { recursive: true });
  }
  const ctx = { work, out: join(work, "out"), checksums: resolve(o.checksums), version, online: o.online, generated: false };
  console.log(`validate-packages: version ${version}, checksums ${ctx.checksums}, work folder ${work}`);
  let failed = 0;
  const summary = [];
  for (const step of STEPS.filter((s) => o.steps.includes(s))) {
    console.log(`\n== ${step}`);
    let r;
    try { r = RUNNERS[step](ctx); } catch (e) { r = { status: "fail", lines: [`threw: ${e.stack ?? e}`] }; }
    let status = r.status;
    if (status === "missing") status = o.skipMissing ? "skip" : "fail";
    for (const l of r.lines) console.log(`   ${l}`);
    console.log(`[${status.toUpperCase()}] ${step}${r.status === "missing" && status === "skip" ? " (SKIPPED: the tool is missing, so nothing was checked)" : ""}`);
    summary.push(`${status.toUpperCase().padEnd(4)} ${step}`);
    if (status === "fail") failed++;
  }
  if (!o.keep) rmSync(work, { recursive: true, force: true });
  console.log(`\nsummary:\n  ${summary.join("\n  ")}`);
  return failed ? 1 : 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exit(main(process.argv.slice(2)));
