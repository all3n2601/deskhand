#!/usr/bin/env node
// Guards the extension's store-submission facts so they cannot drift unnoticed.
//
//   node scripts/check-extension-store.mjs [--root DIR]
//
// Checks (all read-only, no dependencies, Node 18 or later):
//   - both manifests: manifest 3, a name within the Chrome Web Store's 75 characters, a description (Chrome Web
//     Store: at most 132 characters, AMO summary: at most 250), a homepage, the same name and description limits;
//   - icons: every size declared exists as a real PNG of exactly that size (Chrome 16/32/48/128, Firefox 48/96);
//     the 128 px icon has the transparent padding the store asks for (a clear 16 px border, opaque artwork inside);
//   - Chrome: a pinned `key` (the id the native-host manifest names) and `minimum_chrome_version`; the `debugger`
//     permission is declared only with its reviewer justification present in extension/store/chrome-listing.md,
//     and every declared permission is justified in docs/extension-permissions.md;
//   - Firefox: a gecko id, and `data_collection_permissions` with a non-empty `required` list of known values;
//   - the listing drafts quote the manifests' descriptions word for word and the store assets exist with the sizes
//     the stores ask for (promo tile 440x280, listing graphic 1280x800, no alpha channel);
//   - every version statement agrees (scripts/check-versions.mjs).
//
// Exit 0 when everything holds, 1 on any problem (each is printed), 2 on bad arguments.
import { existsSync, readFileSync } from "node:fs";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { check as checkVersions } from "./check-versions.mjs";
import { decodePng } from "../extension/store/generate-assets.mjs";

export const CHROME_DESCRIPTION_MAX = 132;
export const CHROME_NAME_MAX = 75;
export const AMO_SUMMARY_MAX = 250;
const DATA_TYPES = ["none", "authenticationInfo", "bookmarksInfo", "browsingActivity", "financialAndPaymentInfo", "healthInfo", "locationInfo", "personalCommunications", "personallyIdentifyingInfo", "searchTerms", "websiteActivity", "websiteContent"];

const CHROME_ICON_SIZES = [16, 32, 48, 128];
const FIREFOX_ICON_SIZES = [48, 96];

function fenced(markdown, heading) {
  // The first ``` block after a "## heading" line.
  const at = markdown.indexOf(heading);
  if (at < 0) return null;
  const m = markdown.slice(at).match(/```[a-z]*\n([\s\S]*?)\n```/);
  return m ? m[1].trim() : null;
}

/** The problems found under `root`: an array of strings, empty when everything holds. */
export function check(root) {
  const problems = [];
  const read = (p) => readFileSync(join(root, p), "utf8");
  const json = (p) => {
    try { return JSON.parse(read(p)); } catch (e) { problems.push(`${p}: ${e.message}`); return null; }
  };
  const chrome = json("extension/manifest.chrome.json");
  const firefox = json("extension/manifest.firefox.json");
  if (!chrome || !firefox) return problems;

  for (const [target, m] of [["chrome", chrome], ["firefox", firefox]]) {
    const p = `extension/manifest.${target}.json`;
    if (m.manifest_version !== 3) problems.push(`${p}: manifest_version must be 3`);
    if (typeof m.name !== "string" || m.name.length === 0 || m.name.length > CHROME_NAME_MAX) problems.push(`${p}: name must be 1-${CHROME_NAME_MAX} characters`);
    if (typeof m.description !== "string" || m.description.length === 0) problems.push(`${p}: description is required`);
    else {
      const max = target === "chrome" ? CHROME_DESCRIPTION_MAX : AMO_SUMMARY_MAX;
      if (m.description.length > max) problems.push(`${p}: description is ${m.description.length} characters, the limit is ${max}`);
    }
    if (typeof m.homepage_url !== "string" || !/^https:\/\//.test(m.homepage_url)) problems.push(`${p}: homepage_url must be an https URL`);
    if (!Array.isArray(m.permissions) || m.permissions.length === 0) problems.push(`${p}: no permissions list`);
    if (!Array.isArray(m.host_permissions)) problems.push(`${p}: no host_permissions list`);
  }
  if (chrome.name !== firefox.name) problems.push(`the manifests name the extension differently (${chrome.name} / ${firefox.name})`);

  // Icons.
  const icons = (m, p, sizes) => {
    const declared = m.icons ?? {};
    for (const size of sizes) {
      const rel = declared[String(size)];
      if (typeof rel !== "string") { problems.push(`${p}: icons has no ${size} entry`); continue; }
      const file = join("extension", rel);
      if (!existsSync(join(root, file))) { problems.push(`${p}: icons.${size} points at ${rel}, which does not exist`); continue; }
      let png;
      try { png = decodePng(readFileSync(join(root, file))); } catch (e) { problems.push(`${file}: ${e.message}`); continue; }
      if (png.width !== size || png.height !== size) problems.push(`${file}: is ${png.width}x${png.height}, declared as ${size}`);
      if (png.channels !== 4) problems.push(`${file}: icons need an alpha channel (RGBA)`);
      else if (!png.pixels.some((v, i) => i % 4 === 3 && v > 0)) problems.push(`${file}: fully transparent`);
      else if (size === 128 && p.includes("chrome")) {
        // The store icon: 96 px of artwork with 16 px of transparent padding per side.
        const alpha = (x, y) => png.pixels[(y * size + x) * 4 + 3];
        let borderOpaque = false, centreClear = false;
        for (let y = 0; y < size; y++) for (let x = 0; x < size; x++) {
          if ((x < 16 || y < 16 || x >= size - 16 || y >= size - 16) && alpha(x, y) > 0) borderOpaque = true;
        }
        if (alpha(64, 64) === 0) centreClear = true;
        if (borderOpaque) problems.push(`${file}: the 16 px border must be transparent (96 px artwork inside a 128 px canvas)`);
        if (centreClear) problems.push(`${file}: the artwork centre is transparent`);
      }
    }
    for (const rel of Object.values(declared)) if (!existsSync(join(root, "extension", rel))) problems.push(`${p}: icon ${rel} does not exist`);
  };
  icons(chrome, "extension/manifest.chrome.json", CHROME_ICON_SIZES);
  icons(firefox, "extension/manifest.firefox.json", FIREFOX_ICON_SIZES);

  // Chrome specifics.
  if (typeof chrome.key !== "string" || chrome.key.length < 100) problems.push("extension/manifest.chrome.json: the pinned `key` is missing (the native-host manifest names the id it fixes)");
  if (!/^\d+$/.test(String(chrome.minimum_chrome_version ?? ""))) problems.push("extension/manifest.chrome.json: minimum_chrome_version is missing");
  if (typeof chrome.background?.service_worker !== "string") problems.push("extension/manifest.chrome.json: background.service_worker is missing");
  for (const [file, where] of [[chrome.background?.service_worker, "background.service_worker"], [chrome.options_ui?.page, "options_ui.page"]]) {
    if (file && !existsSync(join(root, "extension", file))) problems.push(`extension/manifest.chrome.json: ${where} ${file} does not exist`);
  }
  for (const f of firefox.background?.scripts ?? []) if (!existsSync(join(root, "extension", f))) problems.push(`extension/manifest.firefox.json: background script ${f} does not exist`);

  // Firefox specifics.
  const gecko = firefox.browser_specific_settings?.gecko;
  if (typeof gecko?.id !== "string" || !gecko.id.includes("@")) problems.push("extension/manifest.firefox.json: browser_specific_settings.gecko.id is missing");
  const dcp = gecko?.data_collection_permissions;
  if (!dcp || !Array.isArray(dcp.required) || dcp.required.length === 0) problems.push("extension/manifest.firefox.json: browser_specific_settings.gecko.data_collection_permissions.required is missing (AMO rejects new submissions without it)");
  else {
    for (const t of dcp.required) if (!DATA_TYPES.includes(t)) problems.push(`extension/manifest.firefox.json: unknown data_collection_permissions type ${t}`);
    if (dcp.required.includes("none") && dcp.required.length > 1) problems.push("extension/manifest.firefox.json: data_collection_permissions.required mixes none with other types");
  }

  // Documentation that reviewers read must cover what the manifests declare.
  const permsDoc = existsSync(join(root, "docs/extension-permissions.md")) ? read("docs/extension-permissions.md") : "";
  const chromeListing = existsSync(join(root, "extension/store/chrome-listing.md")) ? read("extension/store/chrome-listing.md") : "";
  const firefoxListing = existsSync(join(root, "extension/store/firefox-listing.md")) ? read("extension/store/firefox-listing.md") : "";
  if (!permsDoc) problems.push("docs/extension-permissions.md is missing");
  if (!chromeListing) problems.push("extension/store/chrome-listing.md is missing");
  if (!firefoxListing) problems.push("extension/store/firefox-listing.md is missing");
  for (const [target, m] of [["chrome", chrome], ["firefox", firefox]]) {
    for (const perm of [...(m.permissions ?? []), ...(m.host_permissions ?? [])]) {
      if (!permsDoc.includes(`\`${perm}\``)) problems.push(`docs/extension-permissions.md does not justify ${perm} (declared in the ${target} manifest)`);
    }
  }
  if ((chrome.permissions ?? []).includes("debugger")) {
    const j = fenced(chromeListing, "### `debugger`");
    if (!j) problems.push("extension/store/chrome-listing.md: no reviewer justification block under a `### `debugger`` heading");
    else if (j.length < 200) problems.push("extension/store/chrome-listing.md: the debugger justification is too short to answer a reviewer");
    else for (const must of ["off by default", "optional_permissions"]) {
      if (!j.includes(must)) problems.push(`extension/store/chrome-listing.md: the debugger justification must say "${must}"`);
    }
  }
  if (firefoxListing && gecko?.data_collection_permissions && !firefoxListing.includes("data_collection_permissions")) problems.push("extension/store/firefox-listing.md does not explain the data_collection_permissions declaration");

  // The listing drafts quote the manifest text, so a changed description must change the draft in the same PR.
  const shortChrome = fenced(chromeListing, "## Short Description");
  if (shortChrome !== null && shortChrome !== chrome.description) problems.push("extension/store/chrome-listing.md: the Short Description block differs from the Chrome manifest description");
  if (shortChrome === null && chromeListing) problems.push("extension/store/chrome-listing.md: no Short Description block");
  const summaryFirefox = fenced(firefoxListing, "## Summary");
  if (summaryFirefox !== null && summaryFirefox !== firefox.description) problems.push("extension/store/firefox-listing.md: the Summary block differs from the Firefox manifest description");
  if (summaryFirefox === null && firefoxListing) problems.push("extension/store/firefox-listing.md: no Summary block");

  // Listing graphics.
  for (const [rel, w, h] of [["extension/store/assets/promo-small-440x280.png", 440, 280], ["extension/store/assets/how-it-works-1280x800.png", 1280, 800]]) {
    if (!existsSync(join(root, rel))) { problems.push(`${rel} is missing (node extension/store/generate-assets.mjs writes it)`); continue; }
    try {
      const png = decodePng(readFileSync(join(root, rel)));
      if (png.width !== w || png.height !== h) problems.push(`${rel}: is ${png.width}x${png.height}, the store wants ${w}x${h}`);
      if (png.channels !== 3) problems.push(`${rel}: must have no alpha channel`);
    } catch (e) { problems.push(`${rel}: ${e.message}`); }
  }

  // Versions.
  try { problems.push(...checkVersions(root).problems); } catch (e) { problems.push(`versions: ${e.message}`); }
  return problems;
}

function main(argv) {
  let root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--root" && argv[i + 1]) root = resolve(argv[++i]);
    else { console.error("usage: node scripts/check-extension-store.mjs [--root DIR]"); return 2; }
  }
  const problems = check(root);
  if (problems.length) {
    console.error("extension store checks failed:");
    for (const p of problems) console.error(`  - ${p}`);
    return 1;
  }
  console.log("extension store checks passed (manifests, icons, listing text, assets, versions)");
  return 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exit(main(process.argv.slice(2)));
