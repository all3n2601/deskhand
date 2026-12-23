// Tests for scripts/check-extension-store.mjs and extension/store/generate-assets.mjs:
//   node --test scripts/test/*.test.mjs
// Each mutation test copies the files the check reads into a temporary directory, breaks one thing and expects the
// check to name it; the real tree is checked once.
import { test } from "node:test";
import assert from "node:assert/strict";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { check, CHROME_DESCRIPTION_MAX } from "../check-extension-store.mjs";
import { decodePng, encodePng, generate } from "../../extension/store/generate-assets.mjs";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

function copyRepo() {
  const dir = mkdtempSync(join(tmpdir(), "dh-ext-store-"));
  const copy = (rel) => { mkdirSync(dirname(join(dir, rel)), { recursive: true }); cpSync(join(repoRoot, rel), join(dir, rel), { recursive: true }); };
  for (const rel of ["Cargo.toml", "npm/package.json", "npm/server.json", "docs/extension-permissions.md", "extension/manifest.chrome.json", "extension/manifest.firefox.json", "extension/background.js", "extension/options.html", "extension/icons", "extension/store/chrome-listing.md", "extension/store/firefox-listing.md", "extension/store/assets"]) copy(rel);
  const members = readFileSync(join(repoRoot, "Cargo.toml"), "utf8").match(/members\s*=\s*\[([^\]]*)\]/)[1].matchAll(/"([^"]+)"/g);
  for (const [, m] of members) copy(join(m, "Cargo.toml"));
  return dir;
}
const withCopy = (fn) => { const dir = copyRepo(); try { return fn(dir); } finally { rmSync(dir, { recursive: true, force: true }); } };
const edit = (dir, rel, fn) => { const p = join(dir, rel); writeFileSync(p, fn(readFileSync(p, "utf8"))); };
const editManifest = (dir, target, fn) => edit(dir, `extension/manifest.${target}.json`, (s) => { const m = JSON.parse(s); fn(m); return JSON.stringify(m, null, 2); });
const problems = (dir) => check(dir).join("\n");

test("the real tree passes", () => assert.deepEqual(check(repoRoot), []));

test("a Chrome description over the store limit is reported", () => withCopy((dir) => {
  editManifest(dir, "chrome", (m) => { m.description = "x".repeat(CHROME_DESCRIPTION_MAX + 1); });
  assert.match(problems(dir), /description is 133 characters, the limit is 132/);
}));

test("a missing, mis-sized or deleted icon is reported", () => withCopy((dir) => {
  editManifest(dir, "chrome", (m) => { delete m.icons["128"]; });
  assert.match(problems(dir), /icons has no 128 entry/);
}));
test("an icon file of the wrong size is reported", () => withCopy((dir) => {
  writeFileSync(join(dir, "extension/icons/icon-48.png"), encodePng(16, 16, 4, new Uint8Array(16 * 16 * 4).fill(255)));
  assert.match(problems(dir), /icon-48\.png: is 16x16, declared as 48/);
}));
test("an icon that is not a PNG is reported", () => withCopy((dir) => {
  writeFileSync(join(dir, "extension/icons/icon-32.png"), "not a png");
  assert.match(problems(dir), /icon-32\.png: not a PNG/);
}));
test("a 128 px icon without the transparent padding is reported", () => withCopy((dir) => {
  writeFileSync(join(dir, "extension/icons/icon-128.png"), encodePng(128, 128, 4, new Uint8Array(128 * 128 * 4).fill(255)));
  assert.match(problems(dir), /16 px border must be transparent/);
}));

test("the Firefox data collection declaration is required and validated", () => withCopy((dir) => {
  editManifest(dir, "firefox", (m) => { delete m.browser_specific_settings.gecko.data_collection_permissions; });
  assert.match(problems(dir), /data_collection_permissions\.required is missing/);
  editManifest(dir, "firefox", (m) => { m.browser_specific_settings.gecko.data_collection_permissions = { required: ["bogus"] }; });
  assert.match(problems(dir), /unknown data_collection_permissions type bogus/);
  editManifest(dir, "firefox", (m) => { m.browser_specific_settings.gecko.data_collection_permissions = { required: ["none", "websiteContent"] }; });
  assert.match(problems(dir), /mixes none with other types/);
}));

test("dropping required manifest keys is reported", () => withCopy((dir) => {
  editManifest(dir, "chrome", (m) => { delete m.key; delete m.minimum_chrome_version; delete m.homepage_url; });
  const out = problems(dir);
  assert.match(out, /pinned `key` is missing/);
  assert.match(out, /minimum_chrome_version is missing/);
  assert.match(out, /homepage_url must be an https URL/);
}));

test("version drift in an extension manifest is reported", () => withCopy((dir) => {
  editManifest(dir, "firefox", (m) => { m.version = "9.9.9"; });
  assert.match(problems(dir), /manifest\.firefox\.json: 9\.9\.9 \(expected /);
}));

test("a new permission without a justification is reported", () => withCopy((dir) => {
  editManifest(dir, "chrome", (m) => { m.permissions.push("cookies"); });
  assert.match(problems(dir), /does not justify cookies/);
}));

test("the debugger justification is required and must say what a reviewer looks for", () => withCopy((dir) => {
  edit(dir, "extension/store/chrome-listing.md", (s) => s.replace("### `debugger`", "### `dbg`"));
  assert.match(problems(dir), /no reviewer justification block/);
}));
test("a debugger justification that drops the optional_permissions point is reported", () => withCopy((dir) => {
  edit(dir, "extension/store/chrome-listing.md", (s) => s.replaceAll("optional_permissions", "something else"));
  assert.match(problems(dir), /must say "optional_permissions"/);
}));

test("listing text that drifts from the manifest description is reported", () => withCopy((dir) => {
  editManifest(dir, "chrome", (m) => { m.description = "A different, shorter description."; });
  assert.match(problems(dir), /Short Description block differs/);
  editManifest(dir, "firefox", (m) => { m.description = "Another one."; });
  assert.match(problems(dir), /Summary block differs/);
}));

test("a missing or wrongly sized listing graphic is reported", () => withCopy((dir) => {
  rmSync(join(dir, "extension/store/assets/promo-small-440x280.png"));
  writeFileSync(join(dir, "extension/store/assets/how-it-works-1280x800.png"), encodePng(10, 10, 4, new Uint8Array(400)));
  const out = problems(dir);
  assert.match(out, /promo-small-440x280\.png is missing/);
  assert.match(out, /is 10x10, the store wants 1280x800/);
  assert.match(out, /must have no alpha channel/);
}));

test("the committed icons and graphics are what the generator draws (compared by pixels, not bytes)", () => {
  const fresh = generate();
  assert.ok(Object.keys(fresh).length >= 7);
  for (const [rel, bytes] of Object.entries(fresh)) {
    assert.ok(existsSync(join(repoRoot, rel)), `${rel} is missing: run node extension/store/generate-assets.mjs`);
    const a = decodePng(bytes), b = decodePng(readFileSync(join(repoRoot, rel)));
    assert.equal(`${a.width}x${a.height}x${a.channels}`, `${b.width}x${b.height}x${b.channels}`, rel);
    assert.ok(Buffer.from(a.pixels).equals(Buffer.from(b.pixels)), `${rel} differs from the generator's output: run node extension/store/generate-assets.mjs`);
  }
});

test("the generator is deterministic", () => {
  const one = generate(), two = generate();
  for (const rel of Object.keys(one)) assert.ok(Buffer.from(decodePng(one[rel]).pixels).equals(Buffer.from(decodePng(two[rel]).pixels)), rel);
});

test("every file in extension/icons is declared by a manifest (nothing unshipped lingers)", () => {
  const declared = new Set();
  for (const t of ["chrome", "firefox"]) for (const f of Object.values(JSON.parse(readFileSync(join(repoRoot, `extension/manifest.${t}.json`), "utf8")).icons)) declared.add(f.replace(/^icons\//, ""));
  for (const f of readdirSync(join(repoRoot, "extension/icons"))) assert.ok(declared.has(f), `extension/icons/${f} is declared by no manifest`);
});
