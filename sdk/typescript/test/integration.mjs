// Integration test against a real daemon on the *fake* backend (an in-memory TextEdit). Skipped unless
// `target/debug/deskhand` exists (build it with `cargo build -p deskhand-cli` at the repo root, or point
// DESKHAND_BIN at a binary). It starts `deskhand daemon --fake` on a temp socket and never touches a real app.
// Run: `npm run test:integration` from sdk/typescript.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  Client, EventKind, LockedError, NotFoundError, PolicyBlockedError, find, findById, imagePng,
} from "../dist/index.js";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..", "..");
const bin = process.env.DESKHAND_BIN || path.join(root, "target", "debug", "deskhand");
const skip = fs.existsSync(bin) ? false : `${bin} not built (cargo build -p deskhand-cli)`;

async function daemon(t) {
  const dir = fs.mkdtempSync("/tmp/dhi");
  const sock = path.join(dir, "d.sock");
  const proc = spawn(bin, ["daemon", "--fake", "--socket", sock, "--audit", path.join(dir, "audit.log"), "--clipboard", "both"], { stdio: ["ignore", "ignore", "pipe"] });
  let stderr = "";
  proc.stderr.on("data", (d) => { stderr += d; });
  t.after(() => { proc.kill(); fs.rmSync(dir, { recursive: true, force: true }); });
  for (let i = 0; i < 200 && !fs.existsSync(sock); i++) await new Promise((r) => setTimeout(r, 50));
  assert.ok(fs.existsSync(sock), `daemon did not start: ${stderr}`);
  return sock;
}

test("round trip on the fake backend", { skip }, async (t) => {
  const socketPath = await daemon(t);
  const dh = await Client.connect({ socketPath, name: "it" });
  t.after(() => dh.close());
  assert.equal(dh.server.server, "deskhand");
  assert.deepEqual(await dh.apps(), ["TextEdit"]);
  const area = find(await dh.tree("TextEdit", { menus: false }), { role: "AXTextArea" });
  assert.ok(area);
  const sub = await dh.subscribe("TextEdit", { kinds: [EventKind.ValueChanged] });
  const out = await dh.appendText("TextEdit", area.id, "hello");
  assert.equal(out.verified, true);
  assert.equal(out.after, "hello");
  const ev = await sub.next(5000);
  assert.equal(ev?.kind, EventKind.ValueChanged);
  assert.equal(ev?.value, "hello");
  await sub.close();
  assert.equal((await dh.setValue("TextEdit", area.id, "reset")).verified, true);
  assert.equal((await dh.typeText("TextEdit", "!")).verified, true);
  assert.equal(findById(await dh.tree("TextEdit"), area.id).value, "reset!");
  assert.equal((await dh.pressKey("TextEdit", "return")).verified, false);
  assert.equal((await dh.launch("TextEdit")).verified, true);
  assert.equal((await dh.activate("TextEdit")).verified, true);
  assert.equal((await dh.perform("TextEdit", area.id, "focus")).delivery, "ax");
  assert.equal(imagePng(await dh.screenshot("TextEdit")).subarray(1, 4).toString(), "PNG");
  await dh.clipboardWrite("copied");
  assert.equal(await dh.clipboardRead(), "copied");
  assert.ok((await dh.metrics()).actions >= 5);
  assert.ok((await dh.diagnostics()).length > 0);
});

test("errors, policy and locking", { skip }, async (t) => {
  const socketPath = await daemon(t);
  const a = await Client.connect({ socketPath, name: "a" });
  const narrow = await Client.connect({ socketPath, name: "narrow", allow: ["Notes"] });
  t.after(async () => { await a.close(); await narrow.close(); });
  await assert.rejects(narrow.tree("TextEdit"), PolicyBlockedError);
  await assert.rejects(a.tree("NoSuchApp"), NotFoundError);
  assert.deepEqual(await narrow.apps(), []);
  await a.lease("TextEdit");
  const b = await Client.connect({ socketPath, name: "b" });
  await assert.rejects(b.activate("TextEdit"), LockedError);
  await b.close();
  await a.release("TextEdit");
  const c = await Client.connect({ socketPath, name: "c" });
  assert.equal((await c.activate("TextEdit")).verified, true);
  await c.close();
});

test("reconnect after the connection is lost", { skip }, async (t) => {
  const socketPath = await daemon(t);
  const dh = await Client.connect({ socketPath, name: "rc" });
  t.after(() => dh.close());
  await dh.tree("TextEdit");
  dh.conn.close(); // the same as the daemon going away
  await new Promise((r) => setTimeout(r, 100));
  const area = find(await dh.tree("TextEdit"), { role: "AXTextArea" });
  assert.equal((await dh.appendText("TextEdit", area.id, "x")).verified, true);
});
