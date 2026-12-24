// The browser features, end to end through the real chain (R6.2, R6.3, R6.7 to R6.12): headless Chrome for Testing with a throwaway profile and
// the extension loaded, the native host the browser starts, the daemon, and `deskhand mcp` as a stdio MCP client, driven against local 127.0.0.1
// fixture pages; every result is checked in the real page. One command, headless, no window, nothing takes the front:
//
//   cargo build -p deskhand-cli && node extension/test/e2e/run.mjs
//   node extension/test/e2e/run.mjs --only dropdowns,keys      (a few scenarios; --list names them)
//   DESKHAND_CHROME=<Chrome for Testing binary> DESKHAND_BIN=<deskhand> node extension/test/e2e/run.mjs
//
// Chrome for Testing comes from Playwright's cache (`npx playwright install chromium`); branded Chrome 137+ ignores --load-extension and is not used.
// Logs, a transcript of every tool call, the audit log and screenshots go to extension/test/e2e/out/deskhand-e2e-out/ (or the same name inside
// DESKHAND_E2E_ARTIFACTS): a folder the run owns, marked, and the only one it ever empties.
// Exit 0 all passed, 1 something failed, 77 skipped (not macOS or Linux, no Chrome for Testing, no build, no Node WebSocket).
// DESKHAND_REQUIRE_E2E=1 turns a skip into a failure (CI sets it).
import { existsSync, readFileSync, writeFileSync, mkdirSync, rmSync, readdirSync } from "node:fs";
import { join, dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createStack, unsupported, SKIP, delay, e2eDir, repoRoot } from "./lib/stack.mjs";
import { fixtureServer } from "./lib/fixtures.mjs";

const args = process.argv.slice(2);
const flag = (n) => { const i = args.indexOf(n); return i >= 0 ? args[i + 1] : undefined; };
const only = flag("--only")?.split(",").filter(Boolean);
const scenarioFiles = readdirSync(join(e2eDir, "scenarios")).filter((f) => f.endsWith(".mjs")).sort();
const names = scenarioFiles.map((f) => f.replace(/\.mjs$/, "").replace(/^\d+-/, ""));
if (args.includes("--list")) { console.log(names.join("\n")); process.exit(0); }

const why = unsupported();
if (why) {
  console.log(`skipped: ${why}`);
  process.exit(process.env.DESKHAND_REQUIRE_E2E === "1" ? 1 : SKIP);
}

// Output goes to a folder this run owns, `deskhand-e2e-out` inside DESKHAND_E2E_ARTIFACTS (default extension/test/e2e/out). The folder
// carries a marker file; a folder of that name WITHOUT the marker is never touched (the run stops instead), and only a marked one is
// emptied, so naming a real directory (a Desktop, a home) in DESKHAND_E2E_ARTIFACTS cannot cost anyone a file.
const MARKER = ".deskhand-e2e-output";
const artifacts = join(resolve(process.env.DESKHAND_E2E_ARTIFACTS || join(e2eDir, "out")), "deskhand-e2e-out");
if (existsSync(artifacts)) {
  if (!existsSync(join(artifacts, MARKER))) {
    console.error(`${artifacts} exists and was not made by this harness (no ${MARKER} in it): not touching it. Remove it yourself or name another DESKHAND_E2E_ARTIFACTS.`);
    process.exit(1);
  }
  for (const f of readdirSync(artifacts)) if (f !== MARKER) rmSync(join(artifacts, f), { recursive: true, force: true });
}
mkdirSync(artifacts, { recursive: true });
writeFileSync(join(artifacts, MARKER), "written by extension/test/e2e/run.mjs; a run empties this folder and nothing else\n");
const t0 = Date.now();
const out = [];
const say = (s) => { console.log(s); out.push(s); };

let stack, finishing = false;
const finish = async (code) => {
  if (finishing) return new Promise(() => {});
  finishing = true;
  try { writeFileSync(join(artifacts, "run.log"), out.join("\n") + "\n"); } catch {}
  try { await stack?.stop(code); } catch {}
  process.exit(code);
};
for (const sig of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(sig, () => finish(130));
process.on("uncaughtException", (e) => { say("uncaught: " + (e?.stack ?? e)); finish(1); });
process.on("unhandledRejection", (e) => { say("unhandled rejection: " + (e?.stack ?? e)); finish(1); });
setTimeout(() => { say("timed out after 12 minutes"); finish(1); }, 12 * 60_000).unref();

try {
  stack = await createStack({ artifacts, log: say, fixtures: fixtureServer(), register: (s) => { stack = s; } });
} catch (e) {
  say("could not start the stack: " + (e?.stack ?? e));
  await finish(1); // createStack has already stopped what it had started
}
say(`stack up in ${stack.upMs} ms: ${stack.version}; extension ${stack.extensionId}; fixtures on 127.0.0.1:${stack.port}; artifacts in ${artifacts}`);

const results = [];
const assert = (c, m) => { if (!c) throw new Error(typeof m === "function" ? m() : m); };
/** A refusal, not just any failure: the call failed and the error is the one code expected (the text starts `error: <code>:`). */
const refused = (r, code, what = "") => assert(r.error && r.text.startsWith(`error: ${code}:`), () => `${what ? what + ": " : ""}wanted error: ${code}, got ${r.error ? "" : "an answer: "}${String(r.text).slice(0, 300)}`);
/** The id a lookup found: a refusal check on an id that was never found would pass on the missing argument alone. */
const found = (ref, what) => { assert(typeof ref === "string" && /^e\d+$/.test(ref), `no id found for ${what}`); return ref; };
const idIn = (text, pattern) => {
  const line = text.split("\n").find((l) => pattern.test(l) && !l.includes("StaticText"));
  return line && /\b(e\d+)\b/.exec(line)?.[1];
};
/** The `eN` a read_tree line gives a control of this role and name. */
const refOf = (tree, role, label) => tree.split("\n").map((l) => l.match(/^\s*(e\d+)\s+(\S+)\s+"([^"]*)"/)).find((m) => m && m[2] === role && m[3] === label)?.[1];
const tidy = (s) => String(s).replace(/\s+/g, " ").slice(0, 220);

for (let i = 0; i < scenarioFiles.length; i++) {
  const name = names[i];
  if (only && !only.includes(name)) continue;
  const mod = await import(join(e2eDir, "scenarios", scenarioFiles[i]));
  say(`\n== ${name}: ${mod.title} [${mod.rows}]`);
  // a scenario starts with no tab of the agent's open: two tabs at one address would make "the page" ambiguous when it is looked at
  for (const l of (await stack.tool("browser_tabs")).text.split("\n")) {
    const m = /^tab (\d+) .*\[yours/.exec(l);
    if (m) await stack.tool("browser_close_tab", { tab: Number(m[1]) });
  }
  const sc = { name, started: Date.now() };
  const ctx = Object.assign(Object.create(stack), {
    assert, refused, found, idIn, refOf, delay, repoRoot, e2eDir,
    /** One check: a name and an async function that throws to fail; what it returns is printed. */
    async check(title, fn) {
      const t = Date.now();
      try { const note = await fn(); results.push({ scenario: name, title, ok: true, ms: Date.now() - t }); say(`PASS ${title}${note ? `  (${tidy(note)})` : ""}`); }
      catch (e) {
        results.push({ scenario: name, title, ok: false, ms: Date.now() - t, error: String(e.message ?? e) });
        say(`FAIL ${title}\n  ${String(e.message ?? e).split("\n").join("\n  ")}`);
        await stack.screenshot("http", `${name}-failed-${results.length}`);
      }
    },
    /** Open a fixture in a tab (a fresh one) and wait until its document is complete. */
    async open(path) {
      const url = stack.url(path);
      const r = await stack.tool("browser_open_tab", { url });
      assert(!r.error, () => `cannot open ${path}: ${r.text}`);
      await ctx.ready(url);
      return url;
    },
    async navigate(path, extra = {}) {
      const url = stack.url(path);
      const r = await stack.tool("browser_navigate", { url, ...extra });
      assert(!r.error, () => `cannot navigate to ${path}: ${r.text}`);
      await ctx.ready(url);
      return url;
    },
    async ready(url) {
      for (let i = 0; i < 60; i++) { try { if ((await stack.inPage(url, "document.readyState")) === "complete") { await delay(250); return; } } catch {} await delay(250); }
      throw new Error(`${url} never became ready`);
    },
  });
  try { await mod.run(ctx); } catch (e) { results.push({ scenario: name, title: "(scenario setup)", ok: false, error: String(e.stack ?? e) }); say(`FAIL ${name}: ${e.stack ?? e}`); }
  await stack.screenshot("http", `${name}-end`);
}

const failed = results.filter((r) => !r.ok);
say(`\n${results.length - failed.length} of ${results.length} checks passed on ${stack.version}, ${stack.calls} tool calls, ${Math.round((Date.now() - t0) / 1000)} s`);
for (const f of failed) say(`  FAILED ${f.scenario}: ${f.title}`);
try {
  writeFileSync(join(artifacts, "results.json"), JSON.stringify({ browser: stack.version, platform: process.platform, node: process.version, tool_calls: stack.calls, seconds: Math.round((Date.now() - t0) / 1000), results }, null, 2));
} catch {}
await finish(failed.length || !results.length ? 1 : 0);
