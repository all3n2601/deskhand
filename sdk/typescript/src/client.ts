import { lstatSync, statSync, type Stats } from "node:fs";
import { createConnection, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, sep } from "node:path";
import {
  CallTimeoutError, DeskhandError, InvalidInputError, NoLeaseError, NotFoundError, ProtocolError,
  ProtocolVersionError, UnavailableError, errorFromRpc,
} from "./errors.js";
import {
  parseCheck, parseEvent, parseImage, parseMetrics, parseNode, parseOutcome, parseServerInfo,
  type Check, type DeskhandEvent, type EventKind, type Done, type Image, type Metrics, type Node, type Outcome, type ServerInfo,
} from "./types.js";

/** The protocol version this SDK was written against. The daemon accepts any client whose major matches. */
export const PROTOCOL_VERSION = "0.12.0";
/** Largest request line the daemon accepts, in bytes. Longer requests are refused locally. */
export const MAX_LINE = 1 << 20;
export const DEFAULT_CALL_TIMEOUT_MS = 30_000;
/** Renew a lease when less than this fraction of it is left. */
export const LEASE_RENEW_FRACTION = 0.25;

/**
 * `path` spelled without what makes `lstat` follow a symlink at its last component: POSIX `lstat("link/")` and
 * `lstat("link/.")` resolve the link. Trailing `/` and `/.` and repeated `//` are dropped (`link/`, `link/.` and
 * `link//` all become `link`), a root stays `/`, and `..` is kept (collapsing it lexically is wrong across a
 * symlink; `path.join` and `path.normalize` do it, so they are not used for this). Every path that is looked at with
 * `lstat` goes through this first, and the same spelling is then connected to, so the check and the use agree.
 * Only on POSIX: Windows paths are left alone.
 */
export function cleanPath(path: string): string {
  if (sep !== "/" || path === "") return path;
  const parts = path.split("/").filter((p) => p !== "" && p !== ".");
  if (path.startsWith("/")) return "/" + parts.join("/");
  return parts.length > 0 ? parts.join("/") : ".";
}

/** `dir/name` with `dir` cleaned and nothing else collapsed. */
function joinClean(dir: string, name: string): string {
  if (sep !== "/") return join(dir, name);
  const d = cleanPath(dir);
  return d === "/" ? `/${name}` : `${d}/${name}`;
}

/**
 * The temp directory the daemon uses (Rust's `std::env::temp_dir`): `$TMPDIR` as given when it is set and not empty,
 * even if it does not exist (the directory check then fails closed, never a quiet switch to another directory), else
 * `/tmp`. `os.tmpdir()` also reads `$TMP` and `$TEMP` and trims a trailing slash, which the daemon does not. Windows has no
 * `$TMPDIR` rule: its per-user temp directory.
 */
export function tempDir(env: NodeJS.ProcessEnv = process.env): string {
  if (sep !== "/") return tmpdir();
  return env.TMPDIR || "/tmp";
}

/**
 * Why `path` is not a private directory of ours (a real directory, not a symlink, owned by the current user, mode
 * exactly `0700`); `undefined` when it is, when it does not exist (connecting says so), or where there are no uids
 * (Windows, where the per-user temp directory is the guard).
 */
export function dirProblem(path: string, uid: number | undefined = currentUid()): string | undefined {
  if (uid === undefined) return undefined;
  path = cleanPath(path);
  let st: Stats;
  try { st = lstatSync(path); } catch (e) {
    return (e as NodeJS.ErrnoException).code === "ENOENT" ? undefined : `${path}: ${(e as Error).message}`;
  }
  if (st.isSymbolicLink()) return `${path} is a symbolic link`;
  if (!st.isDirectory()) return `${path} is not a directory`;
  if (st.uid !== uid) return `${path} is owned by another user (uid ${st.uid}), not you`;
  const mode = st.mode & 0o7777;
  if (mode !== 0o700) return `${path} has mode ${mode.toString(8)}, not 0700`;
  return undefined;
}

function currentUid(): number | undefined {
  return typeof process.getuid === "function" ? process.getuid() : undefined;
}

function isPrivateDir(path: string): boolean {
  path = cleanPath(path);
  try { if (!statSync(path).isDirectory()) return false; } catch { return false; }
  return dirProblem(path) === undefined;
}

/**
 * The directory a socket goes in when no path is given (the daemon's rule): `$XDG_RUNTIME_DIR`; else, on macOS,
 * `$TMPDIR` when it is user-private (the OS default is; `TMPDIR=/tmp` is not); else, off Windows, a per-user
 * `<tmpdir>/deskhand-<uid>` that the daemon creates `0700`. Never the bare shared temp directory.
 */
export function defaultRuntimeDir(
  env: NodeJS.ProcessEnv = process.env, platform: string = process.platform, tmp: string = tempDir(env), uid: number | undefined = currentUid(),
): string {
  if (env.XDG_RUNTIME_DIR) return cleanPath(env.XDG_RUNTIME_DIR); // verified before connecting, not here
  if (platform === "darwin" && env.TMPDIR && isPrivateDir(env.TMPDIR)) return cleanPath(env.TMPDIR);
  if (platform === "win32" || uid === undefined) return tmp; // Windows: the temp directory is already per user
  return joinClean(tmp, `deskhand-${uid}`);
}

/** `$DESKHAND_SOCKET`, else `deskhand.sock` in {@link defaultRuntimeDir} (the daemon's rule). */
export function defaultSocketPath(): string {
  const env = process.env.DESKHAND_SOCKET;
  if (env) return env;
  return joinClean(defaultRuntimeDir(), "deskhand.sock");
}

function sameDir(a: string, b: string): boolean {
  if (cleanPath(a) === cleanPath(b)) return true;
  try {
    const x = statSync(a), y = statSync(b); // follows links: `dir/sub/..` and `/tmp` vs `/private/tmp` agree
    return x.isDirectory() && y.isDirectory() && x.dev === y.dev && x.ino === y.ino;
  } catch { return false; }
}

/**
 * Throws an {@link UnavailableError} for a socket that is not the current user's own. Where the default path lands
 * in a directory anyone could write (a shared temp directory), another user could have put a socket of their own
 * (or a link to one) there to impersonate the daemon and read what is sent to it. So: the per-user fallback
 * directory and `$XDG_RUNTIME_DIR` must be private when the socket sits directly in them, and the socket itself
 * (`lstat`, so a symlink is seen as one) must be a socket owned by this user. Not checked without uids (Windows).
 */
export function checkSocket(path: string, uid: number | undefined = currentUid(), tmp: string = tempDir(), xdg: string | undefined = process.env.XDG_RUNTIME_DIR): void {
  if (uid === undefined) return;
  path = cleanPath(path);
  const parent = cleanPath(dirname(path)) || ".";
  const guarded: Array<[string, boolean]> = [[joinClean(tmp, `deskhand-${uid}`), false]];
  if (xdg) guarded.push([xdg, true]);
  for (const [d, isXdg] of guarded) {
    if (!sameDir(parent, d)) continue;
    // the directory the rule names, and then the one this path actually sits in (an explicit socket path spelled
    // through a link to it is judged by the spelling it uses)
    const problem = dirProblem(d, uid) ?? (cleanPath(parent) === cleanPath(d) ? undefined : dirProblem(parent, uid));
    if (problem) {
      const fix = isXdg
        ? "point XDG_RUNTIME_DIR at a private directory, or unset it, or set DESKHAND_SOCKET to a private path"
        : "chmod 700 it or remove it, or set DESKHAND_SOCKET to a private path";
      throw new UnavailableError(`refusing to connect to ${path}: ${problem}${isXdg ? " (it is $XDG_RUNTIME_DIR)" : ""}. ${fix}`);
    }
    break;
  }
  let st: Stats;
  try { st = lstatSync(path); } catch { return; } // missing or unreadable: connecting will say so
  if (st.isSymbolicLink()) throw new UnavailableError(`refusing to connect to ${path}: it is a symbolic link. Set DESKHAND_SOCKET to your own daemon's socket`);
  if (!st.isSocket()) throw new UnavailableError(`refusing to connect to ${path}: it is not a socket`);
  if (st.uid !== uid) throw new UnavailableError(`refusing to connect to ${path}: it is owned by another user (uid ${st.uid}), not you. Set DESKHAND_SOCKET to your own daemon's socket`);
}

export type Action = Record<string, unknown>;
type Params = Record<string, unknown> | undefined;

export interface ConnectOptions {
  /** Socket path; defaults to {@link defaultSocketPath}. */
  socketPath?: string;
  /** Session name, shown in the daemon's audit log. */
  name?: string;
  /** Narrow this session to these apps (never wider than the daemon's own policy). */
  allow?: string[];
  /** Apps this session may not touch. */
  deny?: string[];
  callTimeoutMs?: number;
  connectTimeoutMs?: number;
  /** After a lost connection, open a new one (and a new session) on the next call. Default true. */
  autoReconnect?: boolean;
  /** Lease length to ask for (the daemon clamps it). */
  leaseTtlMs?: number;
  /** Clock in ms, for tests. */
  now?: () => number;
}

/** The request never reached the daemon, so it is safe to send it again on a new connection. */
class NotSent extends Error {}

interface Pending {
  resolve: (r: Record<string, unknown>) => void;
  reject: (e: unknown) => void;
  timer: NodeJS.Timeout;
}

const isDict = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

function major(v: unknown): number | undefined {
  const n = Number.parseInt(String(v).split(".")[0] ?? "", 10);
  return Number.isNaN(n) ? undefined : n;
}

class Connection {
  closed = false;
  private buf = "";
  private pending = new Map<number, Pending>();
  private subs = new Map<string, Subscription>();
  private orphans: Array<[string, DeskhandEvent]> = [];

  private constructor(private readonly socket: Socket) {
    socket.setEncoding("utf8");
    socket.on("data", (chunk: string) => this.onData(chunk));
    socket.on("error", () => { /* surfaced through "close" */ });
    socket.on("close", () => this.shutdown());
  }

  static connect(path: string, timeoutMs: number): Promise<Connection> {
    path = cleanPath(path); // looked at and connected to under one spelling
    return new Promise((resolve, reject) => {
      try { checkSocket(path); } catch (e) { reject(e); return; }
      const socket = createConnection(path);
      const fail = (e: Error): void => {
        socket.destroy();
        reject(new UnavailableError(`cannot connect to the deskhand daemon at ${path}: ${e.message} (is \`deskhand daemon\` running?)`));
      };
      const timer = setTimeout(() => fail(new Error("timed out")), timeoutMs);
      socket.once("error", (e) => { clearTimeout(timer); fail(e); });
      socket.once("connect", () => {
        clearTimeout(timer);
        socket.removeAllListeners("error");
        resolve(new Connection(socket));
      });
    });
  }

  private onData(chunk: string): void {
    this.buf += chunk;
    let nl: number;
    while ((nl = this.buf.indexOf("\n")) >= 0) {
      const line = this.buf.slice(0, nl);
      this.buf = this.buf.slice(nl + 1);
      if (line.trim()) this.onLine(line);
    }
  }

  private onLine(line: string): void {
    let msg: unknown;
    try { msg = JSON.parse(line); } catch { return; } // not ours to interpret; its call (if any) times out
    if (!isDict(msg)) return;
    if (msg.method === "event" && !("id" in msg)) {
      const p = msg.params;
      if (isDict(p) && isDict(p.event)) this.routeEvent(typeof p.subscription === "string" ? p.subscription : "", p.event);
      return;
    }
    if (typeof msg.id === "number" && ("result" in msg || "error" in msg)) {
      const p = this.pending.get(msg.id);
      if (p) {
        this.pending.delete(msg.id);
        clearTimeout(p.timer);
        p.resolve(msg);
      }
    }
  }

  private routeEvent(sub: string, raw: Record<string, unknown>): void {
    if (sub === "") { // overflow markers describe the connection: every subscription hears them
      for (const [id, s] of this.subs) s.push(parseEvent(raw, id));
      return;
    }
    const s = this.subs.get(sub);
    if (s) s.push(parseEvent(raw, sub));
    else { // the event beat the subscribe response to the caller; keep it for register()
      this.orphans.push([sub, parseEvent(raw, sub)]);
      if (this.orphans.length > 256) this.orphans.shift();
    }
  }

  private shutdown(): void {
    if (this.closed) return;
    this.closed = true;
    const pending = [...this.pending.values()];
    this.pending.clear();
    for (const p of pending) {
      clearTimeout(p.timer);
      p.reject(new UnavailableError("the connection closed before the daemon answered; whether the call ran is unknown"));
    }
    for (const s of this.subs.values()) s.end();
  }

  close(): void {
    this.socket.destroy();
    this.shutdown();
  }

  request(id: number, line: string, timeoutMs: number): Promise<Record<string, unknown>> {
    return new Promise((resolve, reject) => {
      if (this.closed || this.socket.destroyed) { reject(new NotSent()); return; }
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new CallTimeoutError("no answer in time; the call may still have happened (read the app before retrying an action)"));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.socket.write(line, (err) => {
        if (!err) return;
        const p = this.pending.get(id);
        if (!p) return;
        this.pending.delete(id);
        clearTimeout(p.timer);
        this.shutdown();
        p.reject(new NotSent());
      });
    });
  }

  register(sub: Subscription): void {
    this.subs.set(sub.id, sub);
    const keep: Array<[string, DeskhandEvent]> = [];
    for (const [s, ev] of this.orphans) (s === sub.id ? sub.push(ev) : keep.push([s, ev]));
    this.orphans = keep;
    if (this.closed) sub.end();
  }

  unregister(id: string): void { this.subs.delete(id); }
}

/**
 * A stream of events for one app. `for await (const ev of sub)` ends when the subscription is closed or the
 * connection is lost, and closes the subscription if you leave the loop early (`break`).
 */
export class Subscription implements AsyncIterable<DeskhandEvent> {
  private queue: DeskhandEvent[] = [];
  private waiters: Array<(e: DeskhandEvent | null) => void> = [];
  private ended = false;
  private closing = false;

  /** @internal */
  constructor(readonly id: string, private readonly client: Client, private readonly conn: Connection) {}

  get closed(): boolean { return this.ended; }

  /** @internal */
  push(ev: DeskhandEvent): void {
    if (this.ended) return;
    const w = this.waiters.shift();
    if (w) w(ev); else this.queue.push(ev);
  }

  /** @internal */
  end(): void {
    this.ended = true;
    for (const w of this.waiters.splice(0)) w(null);
  }

  /** The next event, or `null` if none arrived within `timeoutMs` or the stream has ended. */
  next(timeoutMs?: number): Promise<DeskhandEvent | null> {
    const queued = this.queue.shift();
    if (queued) return Promise.resolve(queued);
    if (this.ended) return Promise.resolve(null);
    return new Promise((resolve) => {
      let timer: NodeJS.Timeout | undefined;
      const waiter = (e: DeskhandEvent | null): void => { if (timer) clearTimeout(timer); resolve(e); };
      if (timeoutMs !== undefined) {
        timer = setTimeout(() => {
          const i = this.waiters.indexOf(waiter);
          if (i >= 0) this.waiters.splice(i, 1);
          resolve(null);
        }, timeoutMs);
      }
      this.waiters.push(waiter);
    });
  }

  /** Yield events until the stream ends, or until `idleTimeoutMs` passes with none. Does not unsubscribe. */
  async *events(idleTimeoutMs?: number): AsyncGenerator<DeskhandEvent, void, undefined> {
    for (;;) {
      const ev = await this.next(idleTimeoutMs);
      if (ev === null) return;
      yield ev;
    }
  }

  async *[Symbol.asyncIterator](): AsyncGenerator<DeskhandEvent, void, undefined> {
    try {
      yield* this.events();
    } finally {
      await this.close();
    }
  }

  /** Unsubscribe and end the stream. Safe to call twice. */
  async close(): Promise<void> {
    if (this.closing) return;
    this.closing = true;
    const wasLive = !this.ended;
    this.conn.unregister(this.id);
    this.end();
    if (wasLive) await this.client._unsubscribeOn(this.conn, this.id);
  }
}

/**
 * Connect to a daemon, hold a session, take leases for you, and offer typed helpers.
 * Calls on one client run one at a time; subscriptions are consumed independently.
 */
export class Client {
  /** The session id the daemon gave this connection. */
  session: string | undefined;
  server: ServerInfo | undefined;

  private conn: Connection | undefined;
  private nextId = 1;
  private userClosed = false;
  private chain: Promise<unknown> = Promise.resolve();
  /** app -> [deadline in ms of the clock, granted ttl in ms] */
  private leases = new Map<string, [number, number]>();
  private reconnected = false;
  private readSinceReconnect = new Set<string>();
  private subs = new Set<Subscription>();

  readonly socketPath: string;
  private readonly name: string;
  private readonly allow: string[] | undefined;
  private readonly deny: string[];
  private readonly callTimeoutMs: number;
  private readonly connectTimeoutMs: number;
  private readonly autoReconnect: boolean;
  private readonly leaseTtlMs: number | undefined;
  private readonly now: () => number;

  private constructor(o: ConnectOptions) {
    this.socketPath = o.socketPath ?? defaultSocketPath();
    this.name = o.name ?? "typescript-sdk";
    this.allow = o.allow ? [...o.allow] : undefined;
    this.deny = [...(o.deny ?? [])];
    this.callTimeoutMs = o.callTimeoutMs ?? DEFAULT_CALL_TIMEOUT_MS;
    this.connectTimeoutMs = o.connectTimeoutMs ?? 5000;
    this.autoReconnect = o.autoReconnect ?? true;
    this.leaseTtlMs = o.leaseTtlMs;
    this.now = o.now ?? Date.now;
  }

  /** Connect, check the protocol version and open a session. */
  static async connect(options: ConnectOptions = {}): Promise<Client> {
    const c = new Client(options);
    c.conn = await c.newConnection();
    return c;
  }

  // -- connection --------------------------------------------------------------------------------------
  private async newConnection(): Promise<Connection> {
    const conn = await Connection.connect(this.socketPath, this.connectTimeoutMs);
    try {
      const hello = await this.rpc(conn, "hello", { protocol_version: PROTOCOL_VERSION }, true);
      const info = parseServerInfo(hello);
      if (major(info.protocolVersion) !== major(PROTOCOL_VERSION)) {
        throw new ProtocolVersionError(
          `daemon speaks protocol ${JSON.stringify(info.protocolVersion)}; this SDK speaks ${PROTOCOL_VERSION} (major versions must match)`,
          { supported: [info.protocolVersion] },
        );
      }
      const params: Record<string, unknown> = { name: this.name, deny: this.deny };
      if (this.allow !== undefined) params.allow = this.allow;
      const opened = await this.rpc(conn, "session.open", params);
      if (!isDict(opened) || typeof opened.session !== "string") throw new ProtocolError("session.open returned no session id");
      this.server = info;
      this.session = opened.session;
    } catch (e) {
      conn.close();
      throw e;
    }
    return conn;
  }

  /** Close the connection (the daemon then frees this session's leases). */
  async close(): Promise<void> {
    this.userClosed = true;
    for (const s of [...this.subs]) { s.end(); }
    this.subs.clear();
    this.conn?.close();
    this.conn = undefined;
    this.leases.clear();
  }

  private async reconnect(): Promise<void> {
    this.conn?.close();
    this.conn = undefined;
    this.conn = await this.newConnection();
    this.leases.clear();
    this.reconnected = true;
    this.readSinceReconnect.clear();
  }

  private async ensureConnected(): Promise<Connection> {
    if (this.userClosed) throw new UnavailableError("the client is closed");
    if (!this.conn) throw new UnavailableError("the client is not connected");
    if (this.conn.closed) {
      if (!this.autoReconnect) throw new UnavailableError("the connection to the daemon was lost");
      await this.reconnect();
    }
    return this.conn;
  }

  /** Run `fn` after every earlier call has finished. */
  private serial<T>(fn: () => Promise<T>): Promise<T> {
    const run = this.chain.then(fn, fn);
    this.chain = run.catch(() => undefined);
    return run;
  }

  // -- raw calls ---------------------------------------------------------------------------------------
  private async exchange(conn: Connection, method: string, params: Params): Promise<unknown> {
    const id = this.nextId++;
    const req: Record<string, unknown> = { jsonrpc: "2.0", id, method };
    if (params !== undefined) req.params = params;
    const line = JSON.stringify(req) + "\n";
    const bytes = Buffer.byteLength(line);
    if (bytes > MAX_LINE) throw new InvalidInputError(`request is ${bytes} bytes; the daemon accepts at most ${MAX_LINE}`);
    const resp = await conn.request(id, line, this.callTimeoutMs);
    if ("error" in resp) throw errorFromRpc(resp.error);
    if (!("result" in resp)) throw new ProtocolError("response has neither result nor error");
    return resp.result;
  }

  /** Like exchange, for a connection being set up (no retry). */
  private async rpc(conn: Connection, method: string, params: Params, hello = false): Promise<unknown> {
    try {
      return await this.exchange(conn, method, params);
    } catch (e) {
      if (e instanceof NotSent) throw new UnavailableError("the connection to the daemon was lost before the request was sent");
      if (hello && e instanceof DeskhandError && e.codeName === "unsupported") {
        throw new ProtocolVersionError(e.message, { codeName: e.codeName, rpcCode: e.rpcCode, data: e.data, supported: e.data.supported });
      }
      throw e;
    }
  }

  private async callLocked(method: string, params?: Params): Promise<unknown> {
    const conn = await this.ensureConnected();
    try {
      return await this.exchange(conn, method, params);
    } catch (e) {
      if (!(e instanceof NotSent)) throw e;
      if (!this.autoReconnect || this.userClosed) throw new UnavailableError("the connection to the daemon was lost before the request was sent");
    }
    await this.reconnect();
    try {
      return await this.exchange(this.conn as Connection, method, params);
    } catch (e) {
      if (e instanceof NotSent) throw new UnavailableError("the connection to the daemon was lost before the request was sent");
      throw e;
    }
  }

  /**
   * Send any method and return its raw `result`. If the connection had broken before the request was sent,
   * a new one is opened and the request goes out once more (a request that was sent and not answered is
   * never repeated: whether it ran is unknown).
   */
  call(method: string, params?: Record<string, unknown>): Promise<unknown> {
    return this.serial(() => this.callLocked(method, params));
  }

  // -- reading -----------------------------------------------------------------------------------------
  /** The app's accessibility tree. `menus: false` closes menus on the daemon, so they are neither read nor sent. */
  tree(app: string, options: { menus?: boolean } = {}): Promise<Node> {
    return this.serial(async () => {
      const r = await this.callLocked("tree", { app, menus: options.menus ?? true });
      const node = parseNode(this.obj(r));
      this.readSinceReconnect.add(app);
      return node;
    });
  }

  /** Running apps this session may touch. */
  async apps(): Promise<string[]> {
    const r = await this.call("apps");
    if (!Array.isArray(r)) throw new ProtocolError("apps did not return a list");
    return r.map(String);
  }

  async diagnostics(): Promise<Check[]> {
    const r = await this.call("diagnostics");
    return Array.isArray(r) ? r.map(parseCheck) : [];
  }

  async metrics(): Promise<Metrics> { return parseMetrics(this.obj(await this.call("metrics"))); }

  // -- leases ------------------------------------------------------------------------------------------
  /**
   * Take or renew the lease on `app` (the daemon clamps `ttlMs`). Returns the granted ttl in ms. Rejects
   * with LockedError if another session holds it. `act` does this for you.
   */
  lease(app: string, ttlMs?: number): Promise<number> {
    return this.serial(() => this.leaseLocked(app, ttlMs));
  }

  private async leaseLocked(app: string, ttlMs?: number): Promise<number> {
    const params: Record<string, unknown> = { app };
    const ttl = ttlMs ?? this.leaseTtlMs;
    if (ttl !== undefined) params.ttl_ms = ttl;
    const r = this.obj(await this.callLocked("lease.acquire", params));
    const granted = typeof r.ttl_ms === "number" ? r.ttl_ms : 0;
    this.leases.set(app, [this.now() + granted, granted]);
    return granted;
  }

  release(app: string): Promise<void> {
    return this.serial(async () => {
      this.leases.delete(app);
      await this.callLocked("lease.release", { app });
    });
  }

  private async ensureLease(app: string): Promise<void> {
    const held = this.leases.get(app);
    if (!held) { await this.leaseLocked(app); return; }
    const [deadline, ttl] = held;
    if (this.now() >= deadline - LEASE_RENEW_FRACTION * ttl) await this.leaseLocked(app, ttl);
  }

  private touchLease(app: string): void {
    // an action counts as activity, which extends the lease on the daemon by its ttl
    const held = this.leases.get(app);
    if (held) this.leases.set(app, [this.now() + held[1], held[1]]);
  }

  // -- acting ------------------------------------------------------------------------------------------
  /**
   * Run a raw wire action (`{type: "click", id}`), taking or renewing the lease first and retaking it once
   * if the daemon says it expired.
   */
  act(app: string, action: Action): Promise<Outcome> {
    return this.serial(async () => {
      await this.ensureConnected();
      this.guardAfterReconnect(app, action);
      await this.ensureLease(app);
      const params = { app, action };
      let r: unknown;
      try {
        r = await this.callLocked("act", params);
      } catch (e) {
        if (!(e instanceof NoLeaseError)) throw e;
        this.leases.delete(app);
        this.guardAfterReconnect(app, action);
        await this.leaseLocked(app);
        r = await this.callLocked("act", params);
      }
      this.touchLease(app);
      return parseOutcome(this.obj(r));
    });
  }

  private guardAfterReconnect(app: string, action: Action): void {
    if (this.reconnected && "id" in action && !this.readSinceReconnect.has(app)) {
      throw new NotFoundError(
        `the connection was re-made: read ${JSON.stringify(app)} again (tree) before acting on an element id, which may no longer mean what it did`,
      );
    }
  }

  /** Click or press an element. */
  press(app: string, id: string): Promise<Outcome> { return this.act(app, { type: "click", id }); }
  appendText(app: string, id: string, text: string): Promise<Outcome> { return this.act(app, { type: "append_text", id, text }); }
  setValue(app: string, id: string, text: string): Promise<Outcome> { return this.act(app, { type: "set_value", id, text }); }
  /** An accessibility verb: scroll_to_visible, focus, show_menu, increment, decrement, select:START:LEN. */
  perform(app: string, id: string, verb: string): Promise<Outcome> { return this.act(app, { type: "perform", id, verb }); }
  /** Type at the caret of the app's focused control. */
  typeText(app: string, text: string): Promise<Outcome> { return this.act(app, { type: "type_text", text }); }
  /** Press a key chord such as `"cmd+s"` or `"return"`. */
  pressKey(app: string, key: string): Promise<Outcome> { return this.act(app, { type: "key", key }); }
  launch(app: string, activate = false): Promise<Outcome> { return this.act(app, { type: "launch", activate }); }
  activate(app: string): Promise<Outcome> { return this.act(app, { type: "activate" }); }

  // -- capabilities ------------------------------------------------------------------------------------
  /** The raw `capability` method: `clipboard_read`, `clipboard_write` or `screenshot`. */
  async capability(request: Record<string, unknown>): Promise<Record<string, unknown>> {
    return this.obj(await this.call("capability", request));
  }

  /** The app's main window as a PNG (policy applies to `app`). */
  async screenshot(app: string, options: { maxSide?: number } = {}): Promise<Image> {
    const req: Record<string, unknown> = { type: "screenshot", app };
    if (options.maxSide !== undefined) req.max_side = options.maxSide;
    const r = await this.capability(req);
    if (r.type !== "image") throw new ProtocolError(`screenshot returned ${JSON.stringify(r.type)}`);
    return parseImage(r);
  }

  /** Needs the daemon started with `--clipboard read` (or `both`); otherwise rejects with PolicyBlockedError. */
  async clipboardRead(): Promise<string> {
    const r = await this.capability({ type: "clipboard_read" });
    if (r.type !== "text") throw new ProtocolError(`clipboard_read returned ${JSON.stringify(r.type)}`);
    return typeof r.text === "string" ? r.text : "";
  }

  async clipboardWrite(text: string): Promise<Done> {
    const r = await this.capability({ type: "clipboard_write", text });
    if (r.type !== "done") throw new ProtocolError(`clipboard_write returned ${JSON.stringify(r.type)}`);
    return { summary: typeof r.summary === "string" ? r.summary : "", verified: r.verified === true };
  }

  // -- events ------------------------------------------------------------------------------------------
  /**
   * Stream `app`'s change events (optionally only some kinds). No lease needed. The subscription does not
   * survive a reconnect (its iterator ends); subscribe again.
   */
  subscribe(app: string, options: { kinds?: Array<EventKind | string> } = {}): Promise<Subscription> {
    return this.serial(async () => {
      const params: Record<string, unknown> = { app };
      if (options.kinds !== undefined) params.kinds = [...options.kinds];
      const r = this.obj(await this.callLocked("subscribe", params));
      if (typeof r.subscription !== "string") throw new ProtocolError("subscribe returned no subscription id");
      const conn = await this.ensureConnected();
      const sub = new Subscription(r.subscription, this, conn);
      conn.register(sub);
      this.subs.add(sub);
      return sub;
    });
  }

  /** @internal */
  _unsubscribeOn(conn: Connection, id: string): Promise<void> {
    this.subs.forEach((s) => { if (s.id === id) this.subs.delete(s); });
    return this.serial(async () => {
      if (this.conn !== conn || conn.closed) return;
      try {
        await this.rpc(conn, "unsubscribe", { subscription: id });
      } catch (e) {
        if (!(e instanceof NotFoundError || e instanceof UnavailableError)) throw e;
      }
    });
  }

  private obj(v: unknown): Record<string, unknown> {
    if (!isDict(v)) throw new ProtocolError(`expected an object, got ${Array.isArray(v) ? "array" : typeof v}`);
    return v;
  }
}

/** Shorthand for {@link Client.connect}. */
export function connect(options: ConnectOptions = {}): Promise<Client> { return Client.connect(options); }

/** Connect, run `fn`, and always close the client. */
export async function withClient<T>(options: ConnectOptions, fn: (client: Client) => Promise<T>): Promise<T> {
  const client = await Client.connect(options);
  try {
    return await fn(client);
  } finally {
    await client.close();
  }
}
