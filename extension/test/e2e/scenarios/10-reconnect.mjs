import { spawnSync } from "node:child_process";
export const title = "health check and reconnect: the daemon killed and started again mid-run, a quiet link, a stopped service worker";
export const rows = "R6.6, R6.3";
export async function run(c) {
  const { assert, check, tool, delay } = c;
  const until = async (ok, ms) => { const t0 = performance.now(); while (performance.now() - t0 < ms) { if (await ok()) return Math.round(performance.now() - t0); await delay(100); } return null; };
  const url = await c.open("/page");
  await check("the health check: doctor says the extension is attached and answers pings", async () => {
    const line = c.bridgeLine();
    assert(/\[ok\] browser bridge: attached: Chrome \(last heard from [\d.]+ s ago, answers pings\)/.test(line), line);
    return line.trim();
  });

  // ---- 1. the daemon is killed (no goodbye) and started again on the same sockets ----
  await check("the daemon is killed: a browser call fails at once and says what to do (not a hang), and doctor cannot reach the daemon", async () => {
    await c.killDaemon("SIGKILL");
    const r = await tool("browser_tabs", {}, 20_000);
    assert(r.error && /unavailable/.test(r.text) && /reconnects by itself/.test(r.text), r.text);
    assert(r.ms < 5000, `${r.ms} ms to fail`);
    assert(!/answers pings/.test(c.bridgeLine()), "doctor still says the browser answers");
    return `failed in ${r.ms} ms`;
  });
  await check("the daemon is started again (a stale socket file from the killed one is in the way): it comes up, and the extension attaches to it by itself", async () => {
    await c.startDaemon();
    const t = await until(() => /answers pings/.test(c.bridgeLine()), 90_000);
    assert(t !== null, `the extension never reattached: ${c.bridgeLine()}\ndaemon: ${c.daemonErr.slice(-500)}`);
    return `answering pings ${t} ms after the daemon was back; ${c.bridgeLine().trim()}`;
  });
  await check("the MCP process that was running through the kill works again without being restarted; the dead session's tab is gone and not listed as the agent's", async () => {
    const r = await tool("browser_tabs", {}, 30_000);
    assert(!r.error, r.text);
    assert(!/yours/.test(r.text) && !/127\.0\.0\.1/.test(r.text), `the old session's tab is still listed:\n${r.text}`);
    assert(!(await c.pages()).some((p) => p.startsWith(url)), `the tab of the dead session is still open: ${(await c.pages()).join(", ")}`);
    return r.text.split("\n")[0];
  });
  await check("a fresh `deskhand mcp` works too: a tab opens, the page is read and filled and the page holds it", async () => {
    c.stopMcp(); await c.startMcp();
    const page = await c.open("/page");
    const t = (await tool("read_tree")).text;
    assert(/TextField "Full name"/.test(t), t.slice(0, 400));
    const f = await tool("browser_fill", { id: c.refOf(t, "TextField", "Full name"), text: "after the restart" });
    assert(!f.error && (await c.inPage(page, `document.getElementById("name").value`)) === "after the restart", f.text);
  });
  await check("the audit log of the new daemon is intact and records the new session's actions", async () => {
    const log = c.audit();
    assert(log.split("\n").filter((l) => l.includes('"act"')).length >= 1, "no act line");
    const v = spawnSync(c.deskhand, ["audit", "--verify", "--audit", c.audit_path], { encoding: "utf8", env: c.env });
    assert(v.status === 0 || /intact|ok/i.test(v.stdout + v.stderr), `${v.stdout}${v.stderr}`);
    return (v.stdout + v.stderr).trim().split("\n").pop().slice(0, 160);
  });

  // ---- 2. a link that goes quiet with the port still open ----
  await check("a link that goes quiet (the native host is suspended): doctor calls it silent, calls fail at once saying it is reconnecting, the watchdog connects through a new host, the next call works", async () => {
    const pids = c.hostPids();
    assert(pids.length === 1, "expected one host process, found " + JSON.stringify(pids));
    c.cleanups.push(() => { try { process.kill(pids[0], "SIGKILL"); } catch {} });
    const t0 = performance.now();
    process.kill(pids[0], "SIGSTOP");
    const silentAt = await until(() => /not answering pings/.test(c.bridgeLine()), 30_000);
    assert(silentAt !== null, "never judged silent: " + c.bridgeLine());
    const said = c.bridgeLine().trim();
    const r = await tool("browser_tabs", {}, 20_000);
    assert(r.error && /reconnect/i.test(r.text) && r.ms < 1500, `${r.ms} ms: ${r.text}`);
    const back = await until(() => /answers pings/.test(c.bridgeLine()) && !c.hostPids().every((p) => p === pids[0]), 60_000);
    assert(back !== null, "the extension never reconnected: " + c.bridgeLine());
    const after = await tool("browser_tabs", {}, 20_000);
    assert(!after.error, after.text);
    try { process.kill(pids[0], "SIGKILL"); } catch {}
    return `judged silent ${silentAt} ms after the host stopped ("${said.slice(0, 120)}"); a call failed in ${r.ms} ms; through a new host ${Math.round(performance.now() - t0)} ms after the stop`;
  });

  // ---- 3. the browser stops the extension's service worker, as it does an idle one ----
  await check("a stopped service worker: the keepalive alarm brings it back by itself and the next call works", async () => {
    const worker = async () => (await c.cdp("Target.getTargets")).result.targetInfos.find((t) => t.type === "service_worker" && t.url === `chrome-extension://${c.extensionId}/background.js`);
    assert(await worker(), "no service worker target before the stop");
    // the page session that stops it is opened first and closed only at the end: closing a tab would wake the worker (tabs.onRemoved)
    const { result: { targetId: blank } } = await c.cdp("Target.createTarget", { url: "about:blank" });
    const { result: { sessionId } } = await c.cdp("Target.attachToTarget", { targetId: blank, flatten: true });
    await c.cdp("ServiceWorker.enable", {}, sessionId);
    await delay(3_000);
    const t0 = performance.now();
    const stopped = await c.cdp("ServiceWorker.stopAllWorkers", {}, sessionId);
    assert(!stopped.error, JSON.stringify(stopped.error));
    const gone = await until(() => !/attached: Chrome/.test(c.bridgeLine()), 10_000);
    assert(gone !== null, "the daemon never saw the browser go: " + c.bridgeLine());
    const back = await until(() => /answers pings/.test(c.bridgeLine()), 90_000);
    assert(back !== null, "it never came back: " + c.bridgeLine());
    const r = await tool("browser_tabs", {}, 20_000);
    assert(!r.error, r.text);
    const page = await c.open("/page");
    assert(/TextField "Full name"/.test((await tool("read_tree")).text), "the page was not read after the worker came back");
    await c.cdp("Target.detachFromTarget", { sessionId });
    await c.cdp("Target.closeTarget", { targetId: blank });
    return `the daemon saw it go ${gone} ms after the stop; answering again ${Math.round(performance.now() - t0)} ms after`;
  });
}
