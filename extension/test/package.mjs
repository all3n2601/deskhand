// Verify extension packaging reproducibility and version consistency:
// 1. All workspace crates share one version and both extension manifests match it.
// 2. Two consecutive runs of extension/build.sh (across different temp dirs and a >2s gap)
//    produce identical zip SHA-256 hashes and sorted entry lists.
//
//   node extension/test/package.mjs   -> exit 0 pass, 1 fail, 77 skipped (no sh/zip)
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const SKIP = 77;
const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const buildScript = resolve(here, "../build.sh");

function hasCmd(cmd) {
  const r = spawnSync("sh", ["-c", `command -v ${cmd} >/dev/null 2>&1`], { encoding: "utf8" });
  return r.status === 0;
}

if (process.platform === "win32" || !hasCmd("zip") || !hasCmd("unzip")) {
  console.log("skipped: needs POSIX sh, zip, and unzip");
  process.exit(SKIP);
}

let failed = 0;
const check = (name, ok, extra = "") => {
  console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : "  " + extra}`);
  if (!ok) failed++;
};

// 1. Check workspace crate versions match and align with manifest.*.json.
const crateDirs = readdirSync(join(root, "crates"), { withFileTypes: true })
  .filter((d) => d.isDirectory())
  .map((d) => d.name)
  .sort();
const crateVersions = new Map();
for (const c of crateDirs) {
  const tomlPath = join(root, "crates", c, "Cargo.toml");
  if (!existsSync(tomlPath)) continue; // a folder that is not a crate
  const toml = readFileSync(tomlPath, "utf8");
  const m = toml.match(/^version\s*=\s*"([^"]+)"/m);
  if (m) crateVersions.set(c, m[1]);
}
const uniqueVersions = [...new Set(crateVersions.values())];
check("all workspace crates share one version", uniqueVersions.length === 1 && uniqueVersions[0].length > 0, JSON.stringify([...crateVersions]));
const workspaceVersion = uniqueVersions[0] ?? "";

const TARGETS = ["chrome", "chrome-store", "firefox"];
const manifestOf = (target) => JSON.parse(readFileSync(resolve(here, `../manifest.${target === "chrome-store" ? "chrome" : target}.json`), "utf8"));
for (const target of ["chrome", "firefox"]) {
  const manifest = manifestOf(target);
  check(`${target} manifest version (${manifest.version}) matches workspace version (${workspaceVersion})`, manifest.version === workspaceVersion);
}

// 2. Build twice in separate temp dirs with >2s between passes (DOS zip mtimes have 2s granularity).
const work = mkdtempSync(join(tmpdir(), "dh-ext-pkg-"));
const sha256 = (p) => createHash("sha256").update(readFileSync(p)).digest("hex");
const chromeFiles = ["background.js", "content.js", "icons/icon-128.png", "icons/icon-16.png", "icons/icon-32.png", "icons/icon-48.png", "manifest.json", "options.html", "options.js", "prompt.html", "prompt.js"];
const expectedFiles = {
  chrome: chromeFiles,
  "chrome-store": chromeFiles,
  firefox: ["background.js", "content.js", "icons/icon-48.png", "icons/icon-96.png", "manifest.json", "prompt.html", "prompt.js"],
};

try {
  const pass1 = {};
  for (const target of TARGETS) {
    const out = join(work, `run1-${target}`);
    const r = spawnSync("sh", [buildScript, target, out], { encoding: "utf8" });
    check(`build 1 (${target}) exits 0`, r.status === 0, r.stderr || r.stdout);
    pass1[target] = { out, zip: `${out}.zip`, hash: sha256(`${out}.zip`) };
  }

  await new Promise((r) => setTimeout(r, 2100));

  for (const target of TARGETS) {
    const out = join(work, `run2-${target}`);
    const r = spawnSync("sh", [buildScript, target, out], { encoding: "utf8" });
    check(`build 2 (${target}) exits 0`, r.status === 0, r.stderr || r.stdout);
    const zip2 = `${out}.zip`;
    const hash2 = sha256(zip2);
    check(
      `${target} consecutive builds produce identical SHA-256 (${pass1[target].hash})`,
      pass1[target].hash === hash2,
      `run1=${pass1[target].hash} run2=${hash2}`,
    );

    const listed = spawnSync("unzip", ["-Z1", zip2], { encoding: "utf8" });
    const entries = listed.status === 0 ? listed.stdout.trim().split("\n").filter(Boolean) : [];
    const sorted = [...entries].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    check(`${target} zip entries are sorted`, JSON.stringify(entries) === JSON.stringify(sorted), JSON.stringify(entries));
    check(`${target} zip contains expected files only`, JSON.stringify(entries) === JSON.stringify(expectedFiles[target]), JSON.stringify(entries));

    const builtManifest = JSON.parse(readFileSync(join(out, "manifest.json"), "utf8"));
    check(`${target} built manifest.json matches workspace version`, builtManifest.version === workspaceVersion);
    check(`${target} manifest has ${target === "chrome" ? "" : "no "}pinned key`, ("key" in builtManifest) === (target === "chrome"));
    if (target === "chrome-store") {
      const { key: _key, ...rest } = manifestOf("chrome");
      check("chrome-store manifest is the chrome manifest minus key", JSON.stringify(builtManifest) === JSON.stringify(rest));
    }
    // Every file the manifest points at is in the zip, and nothing is in the zip that the manifest does not need.
    const referenced = new Set(["manifest.json", "content.js", "prompt.html", "prompt.js"]);
    for (const f of Object.values(builtManifest.icons ?? {})) referenced.add(f);
    if (builtManifest.background?.service_worker) referenced.add(builtManifest.background.service_worker);
    for (const f of builtManifest.background?.scripts ?? []) referenced.add(f);
    if (builtManifest.options_ui?.page) { referenced.add(builtManifest.options_ui.page); referenced.add("options.js"); }
    const need = [...referenced].sort();
    check(`${target} zip holds exactly what the manifest references`, JSON.stringify(need) === JSON.stringify(entries), JSON.stringify([need, entries]));
  }
} finally {
  rmSync(work, { recursive: true, force: true });
}

process.exit(failed ? 1 : 0);
