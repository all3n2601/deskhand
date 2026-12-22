// Unit tests against an in-process mock daemon. No real daemon, no real apps.
import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  Client, ErrorCode, EventKind, MAX_LINE, PROTOCOL_VERSION, DeskhandError, ProtocolError, ProtocolVersionError,
  PolicyBlockedError, PermissionDeniedError, ForegroundRequiredError, NotFoundError, UnsupportedError,
  VerifyFailedError, InvalidInputError, UnavailableError, LockedError, NoLeaseError, NoSessionError,
  CallTimeoutError, UserActiveError, ConflictError, StoppedError, RiskyBlockedError, RateLimitedError, connect, withClient, defaultSocketPath, find, findAll, findById, walk, center,
  imagePng,
} from "../dist/index.js";
import { defaultRuntimeDir, checkSocket, dirProblem, cleanPath, tempDir } from "../dist/client.js";
import { MockDaemon, Rpc, appError, raw, HANG, sleep } from "./mockdaemon.mjs";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

async function setup(t, { version } = {}) {
  const d = await new MockDaemon(version).start();
  t.after(() => d.close());
  const make = async (opts = {}) => {
    const c = await Client.connect({ socketPath: d.path, callTimeoutMs: 3000, ...opts });
    t.after(() => c.close());
    return c;
  };
  return { d, make };
}
const raiser = (e) => () => { throw e; };
const line = (o) => JSON.stringify(o) + "\n";

describe("framing", () => {
  test("requests are single lines with increasing ids", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    await c.apps(); await c.apps();
    for (const l of d.conns[0].lines) { assert.equal(JSON.parse(l).jsonrpc, "2.0"); assert.ok(!l.includes("\n")); }
    const ids = d.requests.map(([, r]) => r.id);
    assert.deepEqual(ids, [...new Set(ids)].sort((a, b) => a - b));
    assert.deepEqual(d.methods(), ["hello", "session.open", "apps", "apps"]);
  });

  test("a response split across many tiny chunks", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    const body = (id) => Buffer.from(line({ jsonrpc: "2.0", id, result: ["Ünïcode ✓", "B"] }));
    d.on("apps", () => raw((id) => { const b = body(id); const out = []; for (let i = 0; i < b.length; i += 3) out.push(b.subarray(i, i + 3)); return out; }));
    assert.deepEqual(await c.apps(), ["Ünïcode ✓", "B"]);
  });

  test("two messages in one chunk, with an event ahead of the response", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    const sub = await c.subscribe("TextEdit");
    const ev = line({ jsonrpc: "2.0", method: "event", params: { subscription: sub.id, event: { app: "TextEdit", kind: "value_changed", value: "hi" } } });
    d.on("apps", () => raw((id) => [ev + line({ jsonrpc: "2.0", id, result: ["TextEdit"] })]));
    assert.deepEqual(await c.apps(), ["TextEdit"]);
    assert.equal((await sub.next(2000)).value, "hi");
  });

  test("a large response and junk lines are tolerated", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    const big = Array(500).fill("x".repeat(1000));
    d.on("apps", () => raw((id) => ["\n", "this is not json\n", '{"id": 999, "result": 1}\n', "[1,2]\n", line({ jsonrpc: "2.0", id, result: big })]));
    assert.equal((await c.apps()).length, 500);
  });

  test("a request over the daemon limit is refused locally", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    await assert.rejects(c.setValue("TextEdit", "0.1", "x".repeat(MAX_LINE + 1)), InvalidInputError);
    assert.equal(d.count("act"), 0);
  });

  test("non-ASCII text goes out as one UTF-8 line", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    await c.appendText("TextEdit", "0.1", "naïve\nline ✓");
    assert.equal(JSON.parse(d.conns[0].lines.at(-1)).params.action.text, "naïve\nline ✓");
  });

  test("a multi-byte character split between chunks survives", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    d.on("apps", () => raw((id) => { const b = Buffer.from(line({ jsonrpc: "2.0", id, result: ["✓✓"] })); return [b.subarray(0, 40), b.subarray(40)]; }));
    assert.deepEqual(await c.apps(), ["✓✓"]);
  });
});

describe("handshake", () => {
  test("hello then session with the default policy", async (t) => {
    const { d, make } = await setup(t);
    const c = await make({ name: "agent-1" });
    assert.deepEqual(d.methods(), ["hello", "session.open"]);
    assert.deepEqual(d.params("hello"), { protocol_version: PROTOCOL_VERSION });
    assert.deepEqual(d.params("session.open"), { name: "agent-1", deny: [] });
    assert.equal(c.session, "s1");
    assert.equal(c.server.protocolVersion, "0.12.0");
  });

  test("allow and deny are sent as given, and an empty allow list is not dropped", async (t) => {
    const { d, make } = await setup(t);
    await make({ name: "n", allow: ["Notes", "TextEdit"], deny: ["Mail"] });
    assert.deepEqual(d.params("session.open"), { name: "n", allow: ["Notes", "TextEdit"], deny: ["Mail"] });
    await make({ allow: [] });
    assert.deepEqual(d.params("session.open", 1).allow, []);
  });

  test("another major version is refused and no session is opened", async (t) => {
    const { d } = await setup(t, { version: "1.0.0" });
    await assert.rejects(Client.connect({ socketPath: d.path }), ProtocolVersionError);
    assert.deepEqual(d.methods(), ["hello"]);
  });

  test("a newer minor version is fine", async (t) => {
    const { make } = await setup(t, { version: "0.99.0" });
    assert.equal((await make()).server.protocolVersion, "0.99.0");
  });

  test("a daemon that rejects hello reports what it supports", async (t) => {
    const { d } = await setup(t);
    d.on("hello", raiser(new Rpc(-32000, "unsupported protocol", { code: "unsupported", supported: ["1.2.0"] })));
    await assert.rejects(Client.connect({ socketPath: d.path }), (e) => e instanceof ProtocolVersionError && e.supported[0] === "1.2.0");
  });

  test("no daemon is unavailable", async () => {
    await assert.rejects(Client.connect({ socketPath: "/tmp/definitely-not-a-deskhand.sock" }), UnavailableError);
  });

  test("the default socket path follows the environment", () => {
    const old = process.env.DESKHAND_SOCKET;
    process.env.DESKHAND_SOCKET = "/x/y.sock";
    try { assert.equal(defaultSocketPath(), "/x/y.sock"); }
    finally { if (old === undefined) delete process.env.DESKHAND_SOCKET; else process.env.DESKHAND_SOCKET = old; }
  });
});

const posix = process.platform !== "win32" && typeof process.getuid === "function";

describe("default socket directory", { skip: !posix }, () => {
  const uid = process.getuid();
  const scratch = (t) => {
    const d = fs.mkdtempSync(path.join(os.tmpdir(), "dhsdk"));
    fs.chmodSync(d, 0o700);
    t.after(() => fs.rmSync(d, { recursive: true, force: true }));
    return d;
  };
  const mk = (base, name, mode) => { const d = path.join(base, name); fs.mkdirSync(d); fs.chmodSync(d, mode); return d; };

  test("XDG_RUNTIME_DIR wins and is used as given", () => {
    assert.equal(defaultRuntimeDir({ XDG_RUNTIME_DIR: "/run/user/7" }, "linux", "/tmp", uid), "/run/user/7");
    assert.equal(defaultRuntimeDir({ XDG_RUNTIME_DIR: "/run/user/7", TMPDIR: "/x" }, "darwin", "/tmp", uid), "/run/user/7");
  });

  test("without XDG a per-user directory is used, never the bare temp dir", (t) => {
    const want = path.join("/tmp", `deskhand-${uid}`);
    assert.equal(defaultRuntimeDir({}, "linux", "/tmp", uid), want);
    assert.equal(defaultRuntimeDir({ XDG_RUNTIME_DIR: "" }, "linux", "/tmp", uid), want);
    assert.equal(defaultRuntimeDir({ TMPDIR: scratch(t) }, "linux", "/tmp", uid), want, "TMPDIR does not change the choice off macOS");
  });

  test("macOS keeps a user-private TMPDIR and redirects a shared one", (t) => {
    const base = scratch(t);
    const want = path.join("/tmp", `deskhand-${uid}`);
    const T = mk(base, "T", 0o700);
    // the slash is only spelling: the directory comes back without it, and is accepted
    assert.equal(defaultRuntimeDir({ TMPDIR: T + "/" }, "darwin", T, uid), T);
    assert.equal(defaultRuntimeDir({ TMPDIR: T }, "darwin", T, uid), T);
    fs.symlinkSync(T, path.join(base, "link"));
    for (const bad of [mk(base, "shared", 0o1777), mk(base, "open", 0o755), mk(base, "setgid", 0o2700), path.join(base, "link"), path.join(base, "missing"), ""]) {
      if (bad && fs.existsSync(bad) && !fs.lstatSync(bad).isSymbolicLink() && (fs.lstatSync(bad).mode & 0o7777) === 0o700) continue; // chmod not honoured
      assert.equal(defaultRuntimeDir({ TMPDIR: bad }, "darwin", "/tmp", uid), want, bad);
    }
    assert.equal(defaultRuntimeDir({}, "darwin", "/tmp", uid), want);
  });

  test("Windows uses the temp dir", () => {
    assert.equal(defaultRuntimeDir({}, "win32", "C:\\Temp", undefined), "C:\\Temp");
  });

  test("defaultSocketPath is that directory plus the name", () => {
    const saved = { ...process.env };
    try {
      delete process.env.DESKHAND_SOCKET;
      process.env.XDG_RUNTIME_DIR = "/run/user/9";
      assert.equal(defaultSocketPath(), "/run/user/9/deskhand.sock");
      process.env.DESKHAND_SOCKET = "/x/y.sock";
      assert.equal(defaultSocketPath(), "/x/y.sock");
    } finally {
      for (const k of ["DESKHAND_SOCKET", "XDG_RUNTIME_DIR"]) { if (saved[k] === undefined) delete process.env[k]; else process.env[k] = saved[k]; }
    }
  });

  describe("connect checks", () => {
    const listen = (t, p) => new Promise((resolve) => {
      const srv = net.createServer(() => {});
      srv.listen(p, () => { t.after(() => srv.close()); resolve(p); });
    });
    const refused = async (p, ...needles) => {
      await assert.rejects(Client.connect({ socketPath: p, connectTimeoutMs: 500 }), (e) => {
        assert.ok(e instanceof UnavailableError, String(e));
        for (const n of needles) assert.ok(e.message.includes(n), `${n} in ${e.message}`);
        return true;
      });
    };

    test("a symlink to a live socket is refused", async (t) => {
      const base = scratch(t);
      const real = await listen(t, path.join(base, "real.sock"));
      fs.symlinkSync(real, path.join(base, "link.sock"));
      await refused(path.join(base, "link.sock"), "symbolic link");
    });

    test("a dangling symlink, a regular file and a directory are refused", async (t) => {
      const base = scratch(t);
      fs.symlinkSync(path.join(base, "nowhere"), path.join(base, "dangling.sock"));
      await refused(path.join(base, "dangling.sock"), "symbolic link");
      fs.writeFileSync(path.join(base, "file.sock"), "x");
      await refused(path.join(base, "file.sock"), "not a socket");
      await refused(base, "not a socket");
    });

    test("a socket owned by someone else is refused", async (t) => {
      const base = scratch(t);
      const real = await listen(t, path.join(base, "real.sock"));
      assert.throws(() => checkSocket(real, uid + 1), (e) => e instanceof UnavailableError && e.message.includes("owned by another user"));
      checkSocket(real, uid);
    });

    test("the per-user fallback directory must be private", async (t) => {
      const base = scratch(t);
      const fb = mk(base, `deskhand-${uid}`, 0o755);
      const sock = await listen(t, path.join(fb, "deskhand.sock"));
      assert.throws(() => checkSocket(sock, uid, base, undefined), (e) => e instanceof UnavailableError && e.message.includes("not 0700") && e.message.includes("chmod 700") && !e.message.includes("XDG_RUNTIME_DIR"));
      fs.chmodSync(fb, 0o700);
      checkSocket(sock, uid, base, undefined);
      // an explicit socket somewhere else is the caller's choice
      checkSocket(sock, uid, path.join(base, "elsewhere"), undefined);
    });

    test("a bad XDG_RUNTIME_DIR fails closed and aliases do not bypass it", async (t) => {
      const base = scratch(t);
      const bad = mk(base, "xdg", 0o1777);
      const sock = await listen(t, path.join(bad, "deskhand.sock"));
      fs.mkdirSync(path.join(bad, "sub"));
      fs.symlinkSync(bad, path.join(base, "alias"));
      const fails = (p, xdg, needle) => assert.throws(() => checkSocket(p, uid, "/nonexistent-tmp", xdg), (e) => e instanceof UnavailableError && e.message.includes(needle), p);
      fails(sock, bad, "1777");
      fails(path.join(bad, "sub", "..", "deskhand.sock"), bad, "1777");
      fails(path.join(base, "alias", "deskhand.sock"), bad, "1777");
      // a symlink at XDG_RUNTIME_DIR itself, though it leads to a private directory
      const real = mk(base, "xdgreal", 0o700);
      fs.symlinkSync(real, path.join(base, "xdglink"));
      fails(path.join(base, "xdglink", "deskhand.sock"), path.join(base, "xdglink"), "symbolic link");
      assert.equal(dirProblem(real, uid), undefined);
      assert.equal(dirProblem(path.join(base, "missing"), uid), undefined);
    });
  });
});

describe("a trailing slash cannot hide a symlink", { skip: !posix }, () => {
  const uid = process.getuid();
  const scratch = (t) => {
    const d = fs.mkdtempSync(path.join(os.tmpdir(), "dhsdk"));
    fs.chmodSync(d, 0o700);
    t.after(() => fs.rmSync(d, { recursive: true, force: true }));
    return d;
  };
  const mk = (base, name, mode) => { const d = path.join(base, name); fs.mkdirSync(d); fs.chmodSync(d, mode); return d; };
  const tails = ["", "/", "/.", "//", "/./"];

  test("cleanPath drops trailing slash, dot and repeats but keeps dotdot and the root", () => {
    for (const [raw, want] of [
      ["link/", "link"], ["link/.", "link"], ["link//", "link"], ["link/./", "link"], ["a//b/", "a/b"],
      ["/", "/"], ["//", "/"], ["/.", "/"], ["/a/b/.", "/a/b"], ["./", "."], [".", "."], ["./link/", "link"],
      ["a/..", "a/.."], ["a/../", "a/.."], ["", ""],
    ]) assert.equal(cleanPath(raw), want, raw);
  });

  test("dirProblem sees the link through every spelling, and accepts a real private directory in every spelling", (t) => {
    const base = scratch(t);
    const real = mk(base, "real", 0o700);
    const link = path.join(base, "link");
    fs.symlinkSync(real, link);
    for (const tail of tails) {
      assert.match(dirProblem(link + tail, uid) ?? "", /symbolic link/, JSON.stringify(tail));
    }
    for (const tail of ["", "/", "/.", "//"]) assert.equal(dirProblem(real + tail, uid), undefined, JSON.stringify(tail));
  });

  test("XDG_RUNTIME_DIR through a trailing slash is refused on connect, and a real one is not", async (t) => {
    const base = scratch(t);
    const real = mk(base, "real", 0o700);
    const link = path.join(base, "link");
    fs.symlinkSync(real, link);
    const srv = net.createServer(() => {});
    await new Promise((resolve) => srv.listen(path.join(real, "deskhand.sock"), resolve));
    t.after(() => srv.close());
    for (const tail of tails) {
      const sock = path.join(link, "deskhand.sock");
      for (const p of [sock, link + tail + "/deskhand.sock"]) {
        assert.throws(() => checkSocket(p, uid, "/nonexistent-tmp", link + tail), (e) => e instanceof UnavailableError && /symbolic link/.test(e.message) && /XDG_RUNTIME_DIR/.test(e.message), `${p} with ${tail}`);
      }
    }
    for (const tail of ["/", "/.", "//"]) checkSocket(path.join(real, "deskhand.sock"), uid, "/nonexistent-tmp", real + tail);
    // the default path under each spelling is the cleaned one
    const saved = { ...process.env };
    try {
      delete process.env.DESKHAND_SOCKET;
      for (const tail of tails) {
        process.env.XDG_RUNTIME_DIR = link + tail;
        assert.equal(defaultSocketPath(), path.join(link, "deskhand.sock"), JSON.stringify(tail));
        await assert.rejects(Client.connect({ connectTimeoutMs: 500 }), (e) => e instanceof UnavailableError && /symbolic link/.test(e.message), JSON.stringify(tail));
      }
    } finally {
      for (const k of ["DESKHAND_SOCKET", "XDG_RUNTIME_DIR"]) { if (saved[k] === undefined) delete process.env[k]; else process.env[k] = saved[k]; }
    }
  });

  test("macOS TMPDIR that is a link with a trailing slash is not private", (t) => {
    const base = scratch(t);
    const real = mk(base, "real", 0o700);
    const link = path.join(base, "link");
    fs.symlinkSync(real, link);
    for (const tail of ["/", "/.", "//"]) {
      assert.equal(defaultRuntimeDir({ TMPDIR: link + tail }, "darwin", base, uid), path.join(base, `deskhand-${uid}`), JSON.stringify(tail));
    }
  });

  test("the temp dir is TMPDIR as given, even when it is missing, else /tmp", (t) => {
    const missing = path.join(scratch(t), "nope");
    assert.equal(tempDir({ TMPDIR: missing }), missing);
    assert.equal(tempDir({ TMPDIR: missing + "/" }), missing + "/");
    assert.equal(tempDir({}), "/tmp");
    assert.equal(tempDir({ TMPDIR: "" }), "/tmp");
    assert.equal(tempDir({ TMP: "/other", TEMP: "/else" }), "/tmp", "$TMP and $TEMP are not consulted (the daemon does not)");
    assert.equal(defaultRuntimeDir({ TMPDIR: missing }, "linux", undefined, uid), path.join(missing, `deskhand-${uid}`));
  });
});

describe("errors", () => {
  test("every code maps to its class and keeps its message", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    const classes = {
      policy_blocked: PolicyBlockedError, permission_denied: PermissionDeniedError, foreground_required: ForegroundRequiredError,
      not_found: NotFoundError, unsupported: UnsupportedError, verify_failed: VerifyFailedError, invalid_input: InvalidInputError,
      unavailable: UnavailableError, locked: LockedError, no_lease: NoLeaseError, no_session: NoSessionError,
      timeout: CallTimeoutError, user_active: UserActiveError,
      conflict: ConflictError, stopped: StoppedError, risky_blocked: RiskyBlockedError, rate_limited: RateLimitedError,
    };
    assert.deepEqual(Object.keys(classes).sort(), Object.values(ErrorCode).sort());
    for (const [code, cls] of Object.entries(classes)) {
      d.on("apps", raiser(appError(code, `msg for ${code}`)));
      await assert.rejects(c.apps(), (e) => {
        assert.ok(e instanceof cls, code);
        assert.ok(e instanceof DeskhandError);
        assert.equal(e.code, code);
        assert.equal(e.codeName, code);
        assert.equal(e.message, `msg for ${code}`);
        assert.equal(e.rpcCode, -32000);
        assert.equal(e.data.code, code);
        assert.equal(e.name, cls.name);
        return true;
      });
    }
  });

  test("unknown codes and plain JSON-RPC errors", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    d.on("apps", raiser(new Rpc(-32000, "new thing", { code: "from_the_future" })));
    await assert.rejects(c.apps(), (e) => e instanceof ProtocolError && e.code === undefined && e.codeName === "from_the_future");
    d.on("apps", raiser(new Rpc(-32601, "unknown method apps")));
    await assert.rejects(c.apps(), (e) => e instanceof ProtocolError && e.rpcCode === -32601);
    d.on("apps", raiser(new Rpc(-32602, "invalid params: x")));
    await assert.rejects(c.apps(), InvalidInputError);
  });

  test("a policy error from the daemon is typed", async (t) => {
    const { d, make } = await setup(t);
    const c = await make({ allow: ["Notes"] });
    d.on("tree", raiser(appError("policy_blocked")));
    await assert.rejects(c.tree("TextEdit"), PolicyBlockedError);
  });

  test("a call timeout rejects and the client stays usable", async (t) => {
    const { d, make } = await setup(t);
    const c = await make({ callTimeoutMs: 200 });
    d.on("apps", () => HANG);
    await assert.rejects(c.apps(), CallTimeoutError);
    d.on("apps", () => ["TextEdit"]);
    assert.deepEqual(await c.apps(), ["TextEdit"]);
  });
});

describe("leases", () => {
  async function leased(t, opts = {}) {
    const clock = { t: 1_000_000 };
    const s = await setup(t);
    const c = await s.make({ now: () => clock.t, ...opts });
    return { ...s, c, clock };
  }

  test("the first act takes the lease and later acts reuse it", async (t) => {
    const { d, c } = await leased(t);
    await c.press("TextEdit", "0.0"); await c.press("TextEdit", "0.0");
    assert.deepEqual(d.methods().slice(2), ["lease.acquire", "act", "act"]);
    assert.deepEqual(d.params("lease.acquire"), { app: "TextEdit" });
  });

  test("the lease ttl option is sent", async (t) => {
    const { d, c } = await leased(t, { leaseTtlMs: 60000 });
    await c.press("TextEdit", "0.0");
    assert.deepEqual(d.params("lease.acquire"), { app: "TextEdit", ttl_ms: 60000 });
    await c.lease("Notes", 5000);
    assert.deepEqual(d.params("lease.acquire", 1), { app: "Notes", ttl_ms: 5000 });
  });

  test("the lease is renewed before it runs out", async (t) => {
    const { d, c, clock } = await leased(t);
    await c.press("TextEdit", "0.0"); // 30 s granted
    clock.t += 20_000; // 10 s left, over a quarter: no renewal
    await c.press("TextEdit", "0.0");
    assert.equal(d.count("lease.acquire"), 1);
    clock.t += 23_000; // the second act extended it; 7 s of 30 left is under a quarter
    await c.press("TextEdit", "0.0");
    assert.equal(d.count("lease.acquire"), 2);
    assert.deepEqual(d.methods().slice(-2), ["lease.acquire", "act"], "renewal comes before the action");
  });

  test("renewal uses the granted ttl, not the requested one", async (t) => {
    const { d, c, clock } = await leased(t, { leaseTtlMs: 600000 });
    d.on("lease.acquire", () => ({ ttl_ms: 4000 }));
    await c.press("TextEdit", "0.0");
    clock.t += 3500;
    await c.press("TextEdit", "0.0");
    assert.equal(d.count("lease.acquire"), 2);
  });

  test("an expired lease is retaken once after no_lease", async (t) => {
    const { d, c } = await leased(t);
    await c.press("TextEdit", "0.0");
    let n = 0;
    d.on("act", () => { if (++n === 1) throw appError("no_lease"); return { summary: "ok", verified: true }; });
    assert.equal((await c.press("TextEdit", "0.0")).verified, true);
    assert.deepEqual(d.methods().slice(-3), ["act", "lease.acquire", "act"]);
  });

  test("no_lease twice is raised, not looped", async (t) => {
    const { d, c } = await leased(t);
    d.on("act", raiser(appError("no_lease")));
    await assert.rejects(c.press("TextEdit", "0.0"), NoLeaseError);
    assert.equal(d.count("act"), 2);
    assert.equal(d.count("lease.acquire"), 2);
  });

  test("locked is raised and nothing is acted", async (t) => {
    const { d, c } = await leased(t);
    d.on("lease.acquire", raiser(appError("locked")));
    await assert.rejects(c.press("TextEdit", "0.0"), LockedError);
    assert.equal(d.count("act"), 0);
  });

  test("release forgets the lease", async (t) => {
    const { d, c } = await leased(t);
    await c.press("TextEdit", "0.0");
    await c.release("TextEdit");
    await c.press("TextEdit", "0.0");
    assert.equal(d.count("lease.release"), 1);
    assert.equal(d.count("lease.acquire"), 2);
  });

  test("concurrent calls are serialized and take the lease once", async (t) => {
    const { d, c } = await leased(t);
    await Promise.all([c.press("TextEdit", "0.0"), c.press("TextEdit", "0.1"), c.press("TextEdit", "0.2")]);
    assert.equal(d.count("lease.acquire"), 1);
    assert.equal(d.count("act"), 3);
  });

  test("the action helpers put the right action on the wire", async (t) => {
    const { d, c } = await leased(t);
    await c.press("A", "1"); await c.appendText("A", "1", "t"); await c.setValue("A", "1", "v");
    await c.perform("A", "1", "select:1:2"); await c.typeText("A", "typed"); await c.pressKey("A", "cmd+s");
    await c.launch("A", true); await c.launch("A"); await c.activate("A");
    const got = d.requests.filter(([, r]) => r.method === "act").map(([, r]) => r.params.action);
    assert.deepEqual(got, [
      { type: "click", id: "1" }, { type: "append_text", id: "1", text: "t" }, { type: "set_value", id: "1", text: "v" },
      { type: "perform", id: "1", verb: "select:1:2" }, { type: "type_text", text: "typed" }, { type: "key", key: "cmd+s" },
      { type: "launch", activate: true }, { type: "launch", activate: false }, { type: "activate" },
    ]);
  });
});

describe("reconnect", () => {
  test("a dropped connection gives a new session and needs a new read before ids", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    await c.press("TextEdit", "0.0");
    d.on("tree", () => ({ id: "", role: "AXApplication" }));
    d.conns[0].drop();
    await sleep(50);
    await assert.rejects(c.press("TextEdit", "0.0"), NotFoundError); // an id from before the break must not be used blindly
    assert.equal(d.count("act"), 1);
    await c.tree("TextEdit");
    await c.press("TextEdit", "0.0");
    assert.deepEqual(d.methods(1), ["hello", "session.open", "tree", "lease.acquire", "act"]);
    assert.equal(c.session, "s2");
  });

  test("actions without an id are fine right after a reconnect", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    d.conns[0].drop();
    await sleep(50);
    await c.typeText("TextEdit", "hi");
    assert.equal(d.methods(1).at(-1), "act");
  });

  test("reconnect reuses the name and policy", async (t) => {
    const { d, make } = await setup(t);
    const c = await make({ name: "nm", allow: ["TextEdit"], deny: ["Mail"] });
    d.conns[0].drop();
    await sleep(50);
    await c.apps();
    const opened = d.requests.filter(([, r]) => r.method === "session.open").map(([, r]) => r.params);
    assert.deepEqual(opened[0], opened[1]);
  });

  test("no reconnect when disabled", async (t) => {
    const { d, make } = await setup(t);
    const c = await make({ autoReconnect: false });
    d.conns[0].drop();
    await sleep(50);
    await assert.rejects(c.apps(), UnavailableError);
    assert.equal(d.conns.length, 1);
  });

  test("a connection lost while waiting is unavailable and not resent", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    d.on("act", (m, p, conn) => { conn.drop(); return HANG; });
    await assert.rejects(c.typeText("TextEdit", "once"), UnavailableError);
    assert.equal(d.count("act"), 1, "an unanswered action must not be repeated");
    d.handlers.delete("act");
    await c.typeText("TextEdit", "again"); // the next call opens a fresh connection
    assert.equal(d.conns.length, 2);
  });

  test("a closed client is unavailable", async (t) => {
    const { make } = await setup(t);
    const c = await make();
    await c.close();
    await assert.rejects(c.apps(), UnavailableError);
  });
});

describe("events", () => {
  const EV = { app: "TextEdit", kind: "value_changed", id: "0.1", role: "AXTextArea", value: "hi" };

  test("subscribe params and iteration; leaving the loop unsubscribes", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    const sub = await c.subscribe("TextEdit", { kinds: [EventKind.ValueChanged, "title_changed"] });
    assert.deepEqual(d.params("subscribe"), { app: "TextEdit", kinds: ["value_changed", "title_changed"] });
    for (let i = 0; i < 3; i++) d.conns[0].sendEvent(sub.id, { ...EV, value: String(i) });
    const got = [];
    for await (const ev of sub) { got.push(ev); if (got.length === 3) break; }
    assert.deepEqual(got.map((e) => e.value), ["0", "1", "2"]);
    assert.equal(got[0].kind, EventKind.ValueChanged);
    assert.equal(got[0].subscription, sub.id);
    assert.equal(sub.closed, true);
    assert.deepEqual(d.params("unsubscribe"), { subscription: sub.id });
  });

  test("no kinds means none on the wire", async (t) => {
    const { d, make } = await setup(t);
    await (await make()).subscribe("TextEdit");
    assert.deepEqual(d.params("subscribe"), { app: "TextEdit" });
  });

  test("events are routed by subscription", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    const a = await c.subscribe("TextEdit"), b = await c.subscribe("TextEdit");
    d.conns[0].sendEvent(b.id, { ...EV, value: "for b" });
    d.conns[0].sendEvent(a.id, { ...EV, value: "for a" });
    assert.equal((await a.next(2000)).value, "for a");
    assert.equal((await b.next(2000)).value, "for b");
    assert.equal(await a.next(50), null);
  });

  test("an event that beats the subscribe reply is not lost", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    d.on("subscribe", () => raw((id) => [
      line({ jsonrpc: "2.0", id, result: { subscription: "sub-77" } }),
      line({ jsonrpc: "2.0", method: "event", params: { subscription: "sub-77", event: { ...EV, value: "early" } } }),
    ]));
    const sub = await c.subscribe("TextEdit");
    assert.equal((await sub.next(2000)).value, "early");
  });

  test("an overflow marker reaches every subscription", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    const a = await c.subscribe("TextEdit"), b = await c.subscribe("TextEdit");
    d.conns[0].sendEvent("", { app: "", kind: "overflow", dropped: 7 });
    for (const s of [a, b]) {
      const ev = await s.next(2000);
      assert.equal(ev.kind, EventKind.Overflow);
      assert.equal(ev.dropped, 7);
    }
  });

  test("an unknown kind survives as a string", async (t) => {
    const { d, make } = await setup(t);
    const sub = await (await make()).subscribe("TextEdit");
    d.conns[0].sendEvent(sub.id, { app: "TextEdit", kind: "scroll_changed" });
    assert.equal((await sub.next(2000)).kind, "scroll_changed");
  });

  test("losing the connection ends iteration", async (t) => {
    const { d, make } = await setup(t);
    const sub = await (await make()).subscribe("TextEdit");
    d.conns[0].sendEvent(sub.id, EV);
    await sleep(30);
    d.conns[0].drop();
    const got = [];
    for await (const ev of sub) got.push(ev);
    assert.equal(got.length, 1);
    assert.equal(sub.closed, true);
  });

  test("idle timeout ends events() and next() returns null", async (t) => {
    const { make } = await setup(t);
    const sub = await (await make()).subscribe("TextEdit");
    const t0 = Date.now();
    const got = []; for await (const ev of sub.events(100)) got.push(ev);
    assert.equal(got.length, 0);
    assert.ok(Date.now() - t0 < 2000);
    assert.equal(await sub.next(10), null);
  });

  test("close() unsubscribes; client.close() ends subscriptions without a round trip", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    const s = await c.subscribe("TextEdit");
    await s.close(); await s.close();
    assert.equal(d.count("unsubscribe"), 1);
    assert.equal(s.closed, true);
    const s2 = await c.subscribe("TextEdit");
    await c.close();
    assert.equal(s2.closed, true);
    assert.equal(await s2.next(10), null);
    assert.equal(d.count("unsubscribe"), 1);
  });
});

describe("results", () => {
  test("tree is typed and the menus flag is sent", async (t) => {
    const { d, make } = await setup(t);
    const tree = { id: "", role: "AXApplication", title: "TextEdit", children: [
      { id: "0", role: "AXWindow", title: "Untitled", children: [
        { id: "0.0", role: "AXButton", title: "Close", bounds: { x: 1, y: 2, w: 10, h: 20 } },
        { id: "0.1", role: "AXTextArea", value: "hello", collapsed: 3, note: "n", futurefield: 1 }] }] };
    d.on("tree", () => tree);
    const c = await make();
    const n = await c.tree("TextEdit", { menus: false });
    assert.deepEqual(d.params("tree"), { app: "TextEdit", menus: false });
    assert.equal(n.title, "TextEdit");
    const btn = find(n, { role: "AXButton", title: "Close" });
    assert.equal(btn.id, "0.0");
    assert.deepEqual(center(btn.bounds), [6, 12]);
    const area = findById(n, "0.1");
    assert.deepEqual([area.value, area.collapsed, area.note, area.bounds], ["hello", 3, "n", undefined]);
    assert.equal(findAll(n, { role: "AXWindow" }).length, 1);
    assert.deepEqual([...walk(n)].map((x) => x.id), ["", "0", "0.0", "0.1"]);
    await c.tree("TextEdit");
    assert.equal(d.params("tree", 1).menus, true);
  });

  test("outcome fields, and defaults when optional ones are absent", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    const plain = await c.press("TextEdit", "0.0");
    assert.deepEqual([plain.before, plain.after, plain.elapsedMs, plain.focusStolen, plain.delivery], [undefined, undefined, 0, false, undefined]);
    d.on("act", () => ({ summary: "appended", verified: true, before: "a", after: "ab", elapsed_ms: 12, focus_stolen: true, healed_from: "0.9", delivery: "ax" }));
    assert.deepEqual(await c.appendText("TextEdit", "0.1", "b"),
      { summary: "appended", verified: true, before: "a", after: "ab", elapsedMs: 12, focusStolen: true, healedFrom: "0.9", delivery: "ax" });
  });

  test("screenshot, clipboard, metrics, diagnostics, apps", async (t) => {
    const { d, make } = await setup(t);
    const png = Buffer.from("\x89PNG-bytes", "latin1").toString("base64");
    d.on("capability", (m, p) => {
      if (p.type === "screenshot") return { type: "image", width_px: 2, height_px: 3, origin_x: 1.5, origin_y: 2.5, width_pt: 400, height_pt: 300, scale: 2, title: "w", png_b64: png };
      if (p.type === "clipboard_read") return { type: "text", text: "copied" };
      return { type: "done", summary: "copied 2 characters", verified: true };
    });
    d.on("metrics", () => ({ reads: 4, actions: 2, screenshots: 1, new_counter: 9 }));
    d.on("diagnostics", () => [{ name: "fake backend", ok: true, detail: "in-memory" }]);
    const c = await make();
    const img = await c.screenshot("TextEdit", { maxSide: 800 });
    assert.deepEqual(d.params("capability"), { type: "screenshot", app: "TextEdit", max_side: 800 });
    assert.deepEqual([img.widthPx, img.scale], [2, 2]);
    assert.deepEqual(imagePng(img), Buffer.from("\x89PNG-bytes", "latin1"));
    await c.screenshot("TextEdit");
    assert.deepEqual(d.params("capability", 1), { type: "screenshot", app: "TextEdit" });
    assert.equal(await c.clipboardRead(), "copied");
    assert.equal((await c.clipboardWrite("hi")).summary, "copied 2 characters");
    assert.deepEqual(d.params("capability", 3), { type: "clipboard_write", text: "hi" });
    const m = await c.metrics();
    assert.deepEqual([m.reads, m.actions, m.screenshots, m.policyBlocks], [4, 2, 1, 0]);
    assert.equal((await c.diagnostics())[0].name, "fake backend");
    assert.deepEqual(await c.apps(), ["TextEdit"]);
  });

  test("clipboard off is a policy error; unexpected shapes are protocol errors", async (t) => {
    const { d, make } = await setup(t);
    const c = await make();
    d.on("capability", raiser(appError("policy_blocked")));
    await assert.rejects(c.clipboardRead(), PolicyBlockedError);
    d.on("capability", () => ({ type: "text", text: "?" }));
    await assert.rejects(c.screenshot("TextEdit"), ProtocolError);
    d.on("tree", () => [1]);
    await assert.rejects(c.tree("TextEdit"), ProtocolError);
  });
});

describe("helpers", () => {
  test("withClient and connect", async (t) => {
    const { d } = await setup(t);
    const apps = await withClient({ socketPath: d.path }, (c) => c.apps());
    assert.deepEqual(apps, ["TextEdit"]);
    const c = await connect({ socketPath: d.path });
    assert.deepEqual(await c.apps(), ["TextEdit"]);
    await c.close();
  });

});

describe("socket owner", () => {
  test("a socket that another user owns is refused before connecting", async (t) => {
    const { d } = await setup(t);
    const real = process.getuid();
    const original = process.getuid;
    process.getuid = () => real + 1;
    try {
      await assert.rejects(Client.connect({ socketPath: d.path, callTimeoutMs: 1000 }), (e) => e instanceof UnavailableError && /owned by another user/.test(e.message));
    } finally { process.getuid = original; }
    const c = await Client.connect({ socketPath: d.path, callTimeoutMs: 3000 });
    t.after(() => c.close());
  });
});
