// The pages the end-to-end run serves, all from 127.0.0.1: the existing fixtures of extension/test (page, dropdowns, masked dates, batch fill,
// stable ids, shadow DOM, the CAPTCHA pages) and the ones written for this run (extension/test/e2e/fixtures).
import { existsSync, readFileSync } from "node:fs";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { pages as xframePages } from "../../xframes-fixtures.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const test = resolve(here, "../..");
const own = resolve(here, "../fixtures");
const shared = { page: "page.html", dropdowns: "dropdowns.html", masked: "masked.html", "batch-fill": "batch-fill.html", "batch-fill-extra": "batch-fill-extra.html", "stable-ids": "stable-ids.html", shadow: "shadow.html" };

export function fixtureServer() {
  return (req, res, port, u) => {
    const path = u.pathname;
    const html = (body) => { res.setHeader("content-type", "text/html; charset=utf-8"); res.end(body); return true; };
    const key = path.replace(/^\/+/, "");
    if (shared[key]) return html(readFileSync(join(test, shared[key]), "utf8"));
    let m = /^\/captcha\/([a-z0-9-]+)\.html$/.exec(path);
    if (m && existsSync(join(test, "fixtures/captcha", `${m[1]}.html`))) return html(readFileSync(join(test, "fixtures/captcha", `${m[1]}.html`), "utf8"));
    m = /^\/e2e\/([a-z0-9-]+)\.html$/.exec(path);
    if (m && existsSync(join(own, `${m[1]}.html`))) return html(readFileSync(join(own, `${m[1]}.html`), "utf8"));
    // the cross-origin frame pages (localhost is the top page, 127.0.0.1 an allowed third party, [::1] a refused one)
    const table = xframePages({ third: "127.0.0.1", denied: "[::1]" });
    if (table[path]) return html(table[path](port));
    if (path === "/api/missing") { res.statusCode = 404; res.setHeader("content-type", "application/json"); res.end("{}"); return true; }
    if (path === "/api/ok") { res.setHeader("content-type", "application/json"); res.end("{}"); return true; }
    return false;
  };
}
