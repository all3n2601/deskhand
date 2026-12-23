// Runs extension/content.js CAPTCHA and bot-wall detection against static fixture pages in a real headless Chromium.
//   node extension/test/captcha.mjs        -> exit 0 pass, 1 fail, 77 skipped (no Chromium/Node support)
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { readFileSync, existsSync, readdirSync, mkdtempSync, rmSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const fixturesDir = join(here, "fixtures/captcha");
const contentJs = readFileSync(resolve(here, "../content.js"), "utf8");
const SKIP = 77;

function findChromium() {
  if (process.env.DESKHAND_CHROMIUM && existsSync(process.env.DESKHAND_CHROMIUM)) return process.env.DESKHAND_CHROMIUM;
  const root = join(homedir(), "Library/Caches/ms-playwright");
  if (!existsSync(root)) return null;
  for (const d of readdirSync(root).filter((d) => d.startsWith("chromium_headless_shell"))) {
    for (const sub of readdirSync(join(root, d))) {
      const p = join(root, d, sub, "chrome-headless-shell");
      if (existsSync(p)) return p;
    }
  }
  return null;
}

const bin = findChromium();
if (!bin || typeof WebSocket === "undefined") {
  console.log("skipped: needs Node with a global WebSocket and a Chromium (set DESKHAND_CHROMIUM)");
  process.exit(SKIP);
}

const server = createServer((req, res) => {
  const name = (req.url || "/").replace(/^\/+/, "").split("?")[0];
  if (!/^[a-z0-9-]+\.html$/.test(name)) { res.writeHead(404); res.end("not found"); return; }
  const p = join(fixturesDir, name);
  if (!existsSync(p)) { res.writeHead(404); res.end("not found"); return; }
  res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
  res.end(readFileSync(p, "utf8"));
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const port = server.address().port;
const baseUrl = `http://127.0.0.1:${port}`;

const profile = mkdtempSync(join(tmpdir(), "dh-captcha-"));
const child = spawn(bin, ["--headless", "--no-sandbox", "--disable-gpu", `--user-data-dir=${profile}`, "--remote-debugging-port=0", "about:blank"], { stdio: ["ignore", "ignore", "pipe"] });
const cleanup = () => { child.kill(); try { server.close(); } catch {} try { rmSync(profile, { recursive: true, force: true }); } catch {} };
process.on("exit", cleanup);

const wsUrl = await new Promise((res, rej) => {
  let buf = "";
  const t = setTimeout(() => rej(new Error("chromium did not start")), 15000);
  child.stderr.on("data", (d) => {
    buf += d;
    const m = buf.match(/DevTools listening on (ws:\/\/\S+)/);
    if (m) { clearTimeout(t); res(m[1]); }
  });
});

const ws = new WebSocket(wsUrl);
await new Promise((r) => (ws.onopen = r));
let n = 0; const waiting = new Map();
// every CDP event seen so far, and whoever is waiting for one: a wait looks back as well as forward, so an event that
// arrives before the wait starts is not missed
const events = []; const watchers = new Set();
ws.onmessage = (m) => {
  const d = JSON.parse(m.data);
  if (d.id && waiting.has(d.id)) { waiting.get(d.id)(d); waiting.delete(d.id); }
  else if (d.method) { events.push(d); for (const w of [...watchers]) w(); }
};
const seen = (pred, what, ms = 20000) => new Promise((res, rej) => {
  const check = () => { if (events.some(pred)) { clearTimeout(t); watchers.delete(check); res(); } };
  const t = setTimeout(() => { watchers.delete(check); rej(new Error(`timed out waiting for ${what}`)); }, ms);
  watchers.add(check); check();
});
const cdp = (method, params = {}, sessionId) => new Promise((res) => { const id = ++n; waiting.set(id, res); ws.send(JSON.stringify({ id, method, params, sessionId })); });

const { result: { targetId } } = await cdp("Target.createTarget", { url: "about:blank" });
const { result: { sessionId } } = await cdp("Target.attachToTarget", { targetId, flatten: true });
await cdp("Page.enable", {}, sessionId);
await cdp("Page.setLifecycleEventsEnabled", { enabled: true }, sessionId);
await cdp("Runtime.enable", {}, sessionId);

const evaluate = async (expression) => {
  const r = await cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId);
  if (r.result?.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails.exception?.description ?? r.result.exceptionDetails));
  return r.result.result.value;
};

// Ready means this navigation's `load` has fired for the page's main frame. That event waits for every iframe in the
// page to commit and finish loading, so a cross-origin frame (or the error page that replaces one the fixture's CSP
// blocks) is no longer the initial about:blank by then. A fixed sleep was not a readiness signal: on a slow runner the
// frame was still about:blank and `frames` reported it as an enterable same-origin frame.
async function openFixture(file) {
  const nav = (await cdp("Page.navigate", { url: `${baseUrl}/${file}` }, sessionId)).result;
  if (nav.errorText || !nav.loaderId) throw new Error(`could not open ${file}: ${nav.errorText ?? "no navigation"}`);
  await seen((e) => e.method === "Page.lifecycleEvent" && e.params.name === "load" && e.params.frameId === nav.frameId && e.params.loaderId === nav.loaderId, `the load of ${file}`);
  await evaluate(contentJs);
}

const run = (cmd) => evaluate(`Promise.resolve(__deskhand.run(${JSON.stringify(cmd)})).then(JSON.stringify)`).then(JSON.parse);

let failed = 0;
const check = (name, ok, extra = "") => { console.log(`${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : "  " + extra}`); if (!ok) failed++; };

// 1. reCAPTCHA v2 visible
await openFixture("recaptcha-v2.html");
let txt = (await run({ cmd: "text" })).ok;
let frm = (await run({ cmd: "form" })).ok;
let frs = (await run({ cmd: "frames" })).ok;
check("recaptcha-v2 detected in text before form", txt.challenges.length === 1 && txt.challenges[0].kind === "recaptcha_v2" && txt.challenges[0].visibility === "visible" && txt.challenges[0].confidence === "high" && typeof txt.challenges[0].id === "string" && txt.challenges[0].frame === 1 && !txt.challenges[0].at_submit, JSON.stringify(txt.challenges));
check("recaptcha-v2 detected in form with matching node id", JSON.stringify(frm.challenges) === JSON.stringify(txt.challenges), JSON.stringify(frm.challenges));
check("recaptcha-v2 frame marked in frames without entering cross-origin frame", frs.frames.length === 1 && frs.frames[0].supported === false && frs.frames[0].challenge?.kind === "recaptcha_v2" && frs.frames[0].challenge?.visibility === "visible", JSON.stringify(frs.frames));

// 2. reCAPTCHA v3 BambooHR-style (loaded, invisible, warning at submit)
await openFixture("recaptcha-v3-bamboohr.html");
txt = (await run({ cmd: "text" })).ok;
frm = (await run({ cmd: "form" })).ok;
frs = (await run({ cmd: "frames" })).ok;
check("recaptcha-v3 BambooHR detected as loaded at_submit in text", txt.challenges.length === 1 && txt.challenges[0].kind === "recaptcha_v3" && txt.challenges[0].visibility === "loaded" && txt.challenges[0].confidence === "high" && txt.challenges[0].at_submit === true && typeof txt.challenges[0].id === "string", JSON.stringify(txt.challenges));
check("recaptcha-v3 BambooHR detected in form with form node id", frm.challenges.length === 1 && frm.challenges[0].at_submit === true && frm.challenges[0].id === txt.challenges[0].id, JSON.stringify(frm.challenges));
check("recaptcha-v3 invisible badge frame marked loaded in frames", frs.frames.length === 1 && frs.frames[0].challenge?.kind === "recaptcha_v3" && frs.frames[0].challenge?.visibility === "loaded", JSON.stringify(frs.frames));

// 3. reCAPTCHA v2 invisible button
await openFixture("recaptcha-v2-invisible.html");
frm = (await run({ cmd: "form" })).ok;
check("recaptcha-v2 invisible button detected as loaded at_submit", frm.challenges.length === 1 && frm.challenges[0].kind === "recaptcha_v2" && frm.challenges[0].visibility === "loaded" && frm.challenges[0].confidence === "high" && frm.challenges[0].at_submit === true && typeof frm.challenges[0].id === "string", JSON.stringify(frm.challenges));

// 4. hCaptcha
await openFixture("hcaptcha.html");
txt = (await run({ cmd: "text" })).ok;
frm = (await run({ cmd: "form" })).ok;
frs = (await run({ cmd: "frames" })).ok;
check("hcaptcha detected in form and text", frm.challenges.length === 1 && frm.challenges[0].kind === "hcaptcha" && frm.challenges[0].visibility === "visible" && frm.challenges[0].confidence === "high" && frm.challenges[0].frame === 1 && txt.challenges[0].kind === "hcaptcha", JSON.stringify(frm.challenges));
check("hcaptcha frame marked in frames", frs.frames.length === 1 && frs.frames[0].challenge?.kind === "hcaptcha" && frs.frames[0].supported === false, JSON.stringify(frs.frames));

// 5. Cloudflare Turnstile visible
await openFixture("turnstile.html");
frm = (await run({ cmd: "form" })).ok;
frs = (await run({ cmd: "frames" })).ok;
check("turnstile visible detected in form", frm.challenges.length === 1 && frm.challenges[0].kind === "turnstile" && frm.challenges[0].visibility === "visible" && frm.challenges[0].confidence === "high" && frm.challenges[0].frame === 1, JSON.stringify(frm.challenges));
check("turnstile frame marked in frames", frs.frames.length === 1 && frs.frames[0].challenge?.kind === "turnstile", JSON.stringify(frs.frames));

// 6. Cloudflare Turnstile invisible at submit
await openFixture("turnstile-invisible.html");
frm = (await run({ cmd: "form" })).ok;
check("turnstile invisible detected as loaded at_submit", frm.challenges.length === 1 && frm.challenges[0].kind === "turnstile" && frm.challenges[0].visibility === "loaded" && frm.challenges[0].confidence === "high" && frm.challenges[0].at_submit === true && typeof frm.challenges[0].id === "string", JSON.stringify(frm.challenges));

// 7. Cloudflare 'checking your browser' interstitial
await openFixture("cloudflare-interstitial.html");
txt = (await run({ cmd: "text" })).ok;
frm = (await run({ cmd: "form" })).ok;
frs = (await run({ cmd: "frames" })).ok;
check("cloudflare interstitial detected in text and form", txt.challenges.some((c) => c.kind === "cloudflare_interstitial" && c.visibility === "visible" && c.confidence === "high") && frm.challenges.some((c) => c.kind === "cloudflare_interstitial"), JSON.stringify(frm.challenges));
check("cloudflare interstitial frame marked in frames", frs.frames.length === 1 && frs.frames[0].challenge?.kind === "cloudflare_interstitial", JSON.stringify(frs.frames));

// 8. Arkose / FunCaptcha
await openFixture("arkose.html");
frm = (await run({ cmd: "form" })).ok;
frs = (await run({ cmd: "frames" })).ok;
check("arkose detected in form", frm.challenges.length === 1 && frm.challenges[0].kind === "arkose" && frm.challenges[0].visibility === "visible" && frm.challenges[0].confidence === "high" && frm.challenges[0].frame === 1, JSON.stringify(frm.challenges));
check("arkose frame marked in frames", frs.frames.length === 1 && frs.frames[0].challenge?.kind === "arkose", JSON.stringify(frs.frames));

// 9. Generic 'verify you are human' (low confidence)
await openFixture("generic-human.html");
txt = (await run({ cmd: "text" })).ok;
frm = (await run({ cmd: "form" })).ok;
check("generic verify-you-are-human detected with low confidence", frm.challenges.length === 1 && frm.challenges[0].kind === "generic" && frm.challenges[0].visibility === "visible" && frm.challenges[0].confidence === "low" && txt.challenges[0].kind === "generic", JSON.stringify(frm.challenges));

// 10. Negative fixture: prose mentioning CAPTCHAs must NOT trigger false alarms
await openFixture("negative-prose.html");
txt = (await run({ cmd: "text" })).ok;
frm = (await run({ cmd: "form" })).ok;
frs = (await run({ cmd: "frames" })).ok;
check("prose mentioning captchas produces zero challenges in text, form, and frames", txt.challenges.length === 0 && frm.challenges.length === 0 && frs.frames.every((f) => !f.challenge), JSON.stringify({ text: txt.challenges, form: frm.challenges }));

// 10b. Prose that merely names a challenge (a help page's "Are you a robot?" heading, a blog's "Security check:" heading) is not one
for (const file of ["n1-help.html", "n3-blog-nonarticle.html"]) {
  await openFixture(file);
  txt = (await run({ cmd: "text" })).ok;
  frm = (await run({ cmd: "form" })).ok;
  check(`${file}: a heading or list item naming a check produces zero challenges`, txt.challenges.length === 0 && frm.challenges.length === 0, JSON.stringify({ text: txt.challenges, form: frm.challenges }));
}

// 10c. A generic prompt counts inside a dialog, and on a near-empty bot wall that has a control
await openFixture("generic-dialog.html");
frm = (await run({ cmd: "form" })).ok;
check("generic prompt inside role=dialog detected with low confidence", frm.challenges.length === 1 && frm.challenges[0].kind === "generic" && frm.challenges[0].confidence === "low", JSON.stringify(frm.challenges));
await openFixture("generic-press-hold.html");
txt = (await run({ cmd: "text" })).ok;
check("near-empty press-and-hold wall with a control detected with low confidence", txt.challenges.length === 1 && txt.challenges[0].kind === "generic" && txt.challenges[0].confidence === "low", JSON.stringify(txt.challenges));

// 10d. A widget in an OPEN shadow root is found (read-only); a closed root stays unsupported and is never reached into
await openFixture("shadow-recaptcha.html");
frm = (await run({ cmd: "form" })).ok;
check("recaptcha in an open shadow root detected, closed root not reached", frm.challenges.length === 1 && frm.challenges[0].kind === "recaptcha_v2" && frm.challenges[0].visibility === "visible" && frm.challenges[0].confidence === "high", JSON.stringify(frm.challenges));
const leftovers = await evaluate(`[document, ...[...document.querySelectorAll("*")].map((e) => e.shadowRoot).filter(Boolean)].some((r) => [...r.querySelectorAll("*")].some((e) => Object.keys(e).some((k) => k.startsWith("__dh"))))`);
check("detection leaves no expando on the page's elements", leftovers === false, String(leftovers));

// 10e. reCAPTCHA's own script served from gstatic.com is a loaded reCAPTCHA
await evaluate(`document.body.innerHTML = '<p>Landing page</p>'; const g = document.createElement('script'); g.src = 'https://www.gstatic.com/recaptcha/releases/abc/recaptcha__en.js'; document.head.appendChild(g); true`);
frm = (await run({ cmd: "form" })).ok;
check("gstatic.com/recaptcha script reported as a loaded reCAPTCHA", frm.challenges.length === 1 && frm.challenges[0].kind === "recaptcha" && frm.challenges[0].visibility === "loaded", JSON.stringify(frm.challenges));

// 11. Script-only invisible reCAPTCHA/Turnstile near a submit form (without badge or widget element) + no-form script
await evaluate(`document.body.innerHTML = '<form id="f"><input type="text" aria-label="Name"><button type="submit">Send</button></form>'; const s = document.createElement('script'); s.src = 'https://www.google.com/recaptcha/api.js?render=6LcScriptOnly'; document.head.appendChild(s); true`);
frm = (await run({ cmd: "form" })).ok;
check("script-only recaptcha v3 with submit form warns at_submit with form node id", frm.challenges.length === 1 && frm.challenges[0].kind === "recaptcha_v3" && frm.challenges[0].visibility === "loaded" && frm.challenges[0].at_submit === true && typeof frm.challenges[0].id === "string", JSON.stringify(frm.challenges));
await evaluate(`document.body.innerHTML = '<p>Landing page</p>'; true`);
frm = (await run({ cmd: "form" })).ok;
check("script-only recaptcha v3 without form reports loaded without at_submit", frm.challenges.length === 1 && frm.challenges[0].kind === "recaptcha_v3" && frm.challenges[0].visibility === "loaded" && !frm.challenges[0].at_submit && frm.challenges[0].id === undefined, JSON.stringify(frm.challenges));

// 12. Bare [data-sitekey] -> medium confidence, and entered same-origin frame with challenge
// the srcdoc frame's own load event says its document is in; the listener is added in the same task that inserts it,
// so the event cannot come first
await evaluate(`(async () => { document.head.querySelectorAll('script').forEach(s => s.remove()); document.body.innerHTML = '<div data-sitekey="abc123"></div><iframe title="Inner" srcdoc="&lt;div class=&quot;h-captcha&quot; data-sitekey=&quot;xyz&quot;&gt;&lt;/div&gt;"></iframe>'; const f = document.querySelector('iframe'); await new Promise((r) => f.addEventListener('load', r, { once: true })); return true; })()`);
frm = (await run({ cmd: "form" })).ok;
frs = (await run({ cmd: "frames" })).ok;
check("bare data-sitekey detected with medium confidence", frm.challenges.some((c) => c.kind === "recaptcha" && c.confidence === "medium"), JSON.stringify(frm.challenges));
check("same-origin entered frame challenge surfaced in form and frames", frm.challenges.some((c) => c.kind === "hcaptcha" && c.frame === 1 && typeof c.id === "string") && frs.frames[0].supported === true && frs.frames[0].challenge?.kind === "hcaptcha", JSON.stringify({ form: frm.challenges, frames: frs.frames }));

// 13. text() before snapshot() does not break subsequent actions, and text() after snapshot() keeps existing ids
await openFixture("recaptcha-v2.html");
const snap = (await run({ cmd: "snapshot" })).ok;
const textRes = (await run({ cmd: "text" })).ok;
const userId = snap.children.find((c) => c.role === "AXGroup")?.children.find((c) => c.role === "AXTextField")?.id;
const appendRes = await run({ cmd: "append", el: userId, text: "ada" });
check("text() preserves existing snapshot element ids", textRes.challenges.length === 1 && appendRes.ok?.verified === true, JSON.stringify({ textRes: textRes.challenges, appendRes }));

console.log(failed === 0 ? "\nall captcha checks passed" : `\n${failed} captcha check(s) failed`);
process.exit(failed === 0 ? 0 : 1);
