// An in-process fake of the daemon's wire protocol: a unix socket server speaking newline-delimited
// JSON-RPC 2.0 that records every request and lets a test script the replies.
import net from "node:net";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export class Rpc extends Error {
  constructor(code = -32000, message = "boom", data = undefined) { super(message); this.rpcCode = code; this.data = data; }
}
export const appError = (code, message = code) => new Rpc(-32000, message, { code });
/** Return from a handler to write these chunks verbatim: `raw((id) => [Buffer|string, ...])`. */
export const raw = (chunksFor) => ({ __raw: chunksFor });
export const HANG = { __hang: true };

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export async function waitFor(pred, timeoutMs = 3000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) { if (pred()) return true; await sleep(5); }
  return false;
}

export class MockDaemon {
  constructor(serverVersion = "0.12.0") {
    this.serverVersion = serverVersion;
    this.dir = fs.mkdtempSync(path.join("/tmp", "dh"));
    this.path = path.join(this.dir, "s.sock");
    this.requests = []; // [connIndex, request]
    this.conns = [];
    this.handlers = new Map();
    this.sessions = 0;
    this.subs = 0;
    this.server = net.createServer((sock) => this.accept(sock));
  }
  async start() { await new Promise((r) => this.server.listen(this.path, r)); return this; }
  on(method, fn) { this.handlers.set(method, fn); }
  methods(conn) { return this.requests.filter(([i]) => conn === undefined || i === conn).map(([, r]) => r.method); }
  params(method, nth = 0) { return this.requests.filter(([, r]) => r.method === method).map(([, r]) => r.params)[nth]; }
  count(method) { return this.methods().filter((m) => m === method).length; }

  defaults(method, params, conn) {
    switch (method) {
      case "hello": return { protocol_version: this.serverVersion, server: "deskhand", version: "test" };
      case "session.open": conn.session = `s${++this.sessions}`; return { session: conn.session };
      case "lease.acquire": return { ttl_ms: params?.ttl_ms || 30000 };
      case "lease.release": case "unsubscribe": return {};
      case "subscribe": return { subscription: `sub-${++this.subs}` };
      case "apps": return ["TextEdit"];
      case "act": return { summary: "ok", verified: true };
      default: throw new Rpc(-32601, `unknown method ${method}`);
    }
  }

  accept(sock) {
    const conn = {
      index: this.conns.length, sock, session: undefined, lines: [],
      sendRaw: (data) => { if (!sock.destroyed) sock.write(data); },
      sendEvent: (subscription, event) => conn.sendRaw(JSON.stringify({ jsonrpc: "2.0", method: "event", params: { subscription, event } }) + "\n"),
      drop: () => sock.destroy(),
    };
    this.conns.push(conn);
    sock.setEncoding("utf8");
    sock.on("error", () => {});
    let buf = "";
    sock.on("data", (chunk) => {
      buf += chunk;
      let nl;
      while ((nl = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, nl); buf = buf.slice(nl + 1);
        if (line.trim()) { conn.lines.push(line); void this.handle(conn, line); }
      }
    });
  }

  async handle(conn, line) {
    const req = JSON.parse(line);
    this.requests.push([conn.index, req]);
    const { id, method, params } = req;
    let result;
    try {
      const h = this.handlers.get(method);
      result = h ? await h(method, params, conn) : this.defaults(method, params, conn);
    } catch (e) {
      if (!(e instanceof Rpc)) throw e;
      const error = { code: e.rpcCode, message: e.message };
      if (e.data !== undefined) error.data = e.data;
      conn.sendRaw(JSON.stringify({ jsonrpc: "2.0", id, error }) + "\n");
      return;
    }
    if (result === HANG) return;
    if (result && result.__raw) {
      for (const chunk of result.__raw(id)) { conn.sendRaw(chunk); await sleep(2); }
      return;
    }
    if (id === undefined) return;
    conn.sendRaw(JSON.stringify({ jsonrpc: "2.0", id, result }) + "\n");
  }

  async close() {
    for (const c of this.conns) c.drop();
    await new Promise((r) => this.server.close(r));
    fs.rmSync(this.dir, { recursive: true, force: true });
  }
}
