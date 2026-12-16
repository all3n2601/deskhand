// The Chrome extension id is derived from the public `key` in the manifest. Check that the id
// hard-coded in crates/browser/src/install.rs is the one that key produces.
import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const manifest = JSON.parse(readFileSync(resolve(here, "../manifest.chrome.json"), "utf8"));
const der = Buffer.from(manifest.key, "base64");
const hex = createHash("sha256").update(der).digest("hex").slice(0, 32);
const derived = [...hex].map((c) => String.fromCharCode(97 + parseInt(c, 16))).join("");
const src = readFileSync(resolve(here, "../../crates/browser/src/install.rs"), "utf8");
const declared = src.match(/CHROME_EXTENSION_ID: &str = "([a-p]{32})"/)?.[1];
const ff = JSON.parse(readFileSync(resolve(here, "../manifest.firefox.json"), "utf8")).browser_specific_settings.gecko.id;
const ffDeclared = src.match(/FIREFOX_EXTENSION_ID: &str = "([^"]+)"/)?.[1];
let bad = 0;
const check = (n, ok) => { console.log(`${ok ? "ok  " : "FAIL"} ${n}`); if (!ok) bad++; };
check(`chrome id from manifest key (${derived}) matches install.rs (${declared})`, derived === declared);
check(`firefox id from manifest (${ff}) matches install.rs (${ffDeclared})`, ff === ffDeclared);
process.exit(bad ? 1 : 0);
