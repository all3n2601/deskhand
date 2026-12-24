// Two safety properties of the end-to-end harness, proved against the real run.mjs (needs the same Chrome for Testing and built deskhand):
//   1. a start that fails half way leaves nothing behind: no browser, daemon or native host still running, and no work directory (which holds
//      the bridge secret) left in the temp folder. The failure is forced with DESKHAND_E2E_FAIL_AFTER_START=1, after the daemon and the
//      browser are up, in a temp folder of its own so nothing else on the machine can be mistaken for a leftover;
//   2. the output folder is only ever one the harness made: a folder of its name without the marker is not touched and the run stops,
//      and what sits next to the harness's folder in DESKHAND_E2E_ARTIFACTS is never removed.
// Run: node extension/test/e2e/cleanup-check.mjs      (exit 0 passed, 1 failed, 77 skipped)
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, mkdirSync, readdirSync, writeFileSync, rmSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { e2eDir, unsupported, SKIP, delay } from "./lib/stack.mjs";

const why = unsupported();
if (why) { console.log(`skipped: ${why}`); process.exit(process.env.DESKHAND_REQUIRE_E2E === "1" ? 1 : SKIP); }

let bad = 0;
const check = (title, ok, note = "") => { console.log(`${ok ? "PASS" : "FAIL"} ${title}${ok ? "" : "  " + note}`); if (!ok) bad++; };
const run = (env) => spawnSync(process.execPath, [join(e2eDir, "run.mjs"), "--only", "read-search"], { encoding: "utf8", env: { ...process.env, ...env }, timeout: 120_000 });
const alive = (needle) => (spawnSync("pgrep", ["-f", needle], { encoding: "utf8" }).stdout || "").split("\n").filter(Boolean).filter((p) => Number(p) !== process.pid);

// 1. a failed start cleans up
{
  const tmp = mkdtempSync("/tmp/dhe2e-chk-");
  const arts = mkdtempSync("/tmp/dhe2e-arts-");
  const r = run({ TMPDIR: tmp, DESKHAND_E2E_ARTIFACTS: arts, DESKHAND_E2E_FAIL_AFTER_START: "1", DESKHAND_E2E_KEEP: "" });
  check("a start that fails after the daemon and the browser are up exits 1 and says why", r.status === 1 && /failing on purpose/.test(r.stdout + r.stderr), `status ${r.status}\n${(r.stdout + r.stderr).slice(-600)}`);
  await delay(800);
  // only the run's own work directories (dhe2e-*): other tools put their scratch folders in a temp folder too (Chromium: org.chromium.Chromium.*)
  const mine = readdirSync(tmp).filter((f) => f.startsWith("dhe2e-"));
  check("no work directory of the run (dhe2e-*) is left in the temp folder", mine.length === 0, mine.join(", "));
  const left = alive(tmp);
  check("no process started from it is still running (browser, daemon, native host)", left.length === 0, `pids ${left.join(",")}`);
  for (const p of left) { try { process.kill(Number(p), "SIGKILL"); } catch {} }
  rmSync(tmp, { recursive: true, force: true }); rmSync(arts, { recursive: true, force: true });
}

// 2. the output folder is the harness's own
{
  const arts = mkdtempSync("/tmp/dhe2e-arts-");
  writeFileSync(join(arts, "mine.txt"), "keep\n");
  mkdirSync(join(arts, "upload")); writeFileSync(join(arts, "upload/a.txt"), "keep\n");
  mkdirSync(join(arts, "deskhand-e2e-out")); writeFileSync(join(arts, "deskhand-e2e-out/notmine.txt"), "keep\n");
  let r = run({ DESKHAND_E2E_ARTIFACTS: arts });
  check("a folder of the harness's name without its marker stops the run", r.status === 1 && /not touching it/.test(r.stdout + r.stderr), `status ${r.status}\n${(r.stdout + r.stderr).slice(-300)}`);
  check("and nothing in it, or beside it, is removed", ["mine.txt", "upload/a.txt", "deskhand-e2e-out/notmine.txt"].every((f) => existsSync(join(arts, f))));
  rmSync(join(arts, "deskhand-e2e-out"), { recursive: true });
  r = run({ DESKHAND_E2E_ARTIFACTS: arts, DESKHAND_E2E_FAIL_AFTER_START: "1" }); // a marked folder is made, then emptied by the next run
  const marked = existsSync(join(arts, "deskhand-e2e-out/.deskhand-e2e-output"));
  writeFileSync(join(arts, "deskhand-e2e-out/stale.log"), "old\n");
  r = run({ DESKHAND_E2E_ARTIFACTS: arts, DESKHAND_E2E_FAIL_AFTER_START: "1" });
  check("the harness's own marked folder is created, and emptied by the next run", marked && !existsSync(join(arts, "deskhand-e2e-out/stale.log")) && existsSync(join(arts, "deskhand-e2e-out/run.log")));
  check("files of the person's next to it survive both runs", existsSync(join(arts, "mine.txt")) && existsSync(join(arts, "upload/a.txt")));
  rmSync(arts, { recursive: true, force: true });
}
console.log(bad ? `${bad} check(s) failed` : "all checks passed");
process.exit(bad ? 1 : 0);
