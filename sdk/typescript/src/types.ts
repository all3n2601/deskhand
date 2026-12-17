/** Typed results. Unknown fields from a newer daemon are ignored. */

export interface Bounds { x: number; y: number; w: number; h: number }

/** One element of an app's accessibility tree. `id` is a child-index path ("" is the root). */
export interface Node {
  id: string;
  role: string;
  title: string;
  value: string | undefined;
  children: Node[];
  /** Descendants left out below this node (a closed menu, a depth or size limit). */
  collapsed: number;
  bounds: Bounds | undefined;
  note: string | undefined;
}

/** What an action did and whether a read-back confirmed it (`verified`). */
export interface Outcome {
  summary: string;
  verified: boolean;
  before: string | undefined;
  after: string | undefined;
  elapsedMs: number;
  focusStolen: boolean;
  healedFrom: string | undefined;
  delivery: string | undefined;
}

/** A window screenshot. `origin*` is the window's top-left corner and `*Pt` its size in screen points;
 * `scale` is picture pixels per point. */
export interface Image {
  widthPx: number;
  heightPx: number;
  originX: number;
  originY: number;
  widthPt: number;
  heightPt: number;
  scale: number;
  title: string;
  /** PNG, base64. Use {@link imagePng} for the bytes. */
  pngB64: string;
}

/** Result of a capability that does something rather than returning data (clipboard write). */
export interface Done { summary: string; verified: boolean }

export const EventKind = {
  WindowCreated: "window_created",
  FocusChanged: "focus_changed",
  ValueChanged: "value_changed",
  TitleChanged: "title_changed",
  ElementDestroyed: "element_destroyed",
  Overflow: "overflow",
} as const;
export type EventKind = (typeof EventKind)[keyof typeof EventKind];

/** A change in an app. `kind` is an {@link EventKind}, or the raw string for a kind newer than this SDK.
 * `overflow` means `dropped` events were lost because the reader fell behind. */
export interface DeskhandEvent {
  app: string;
  kind: EventKind | (string & {});
  id: string | undefined;
  role: string | undefined;
  title: string | undefined;
  value: string | undefined;
  dropped: number | undefined;
  subscription: string;
}

/** One line of `deskhand doctor`. */
export interface Check { name: string; ok: boolean; detail: string }

/** The daemon's counters (`crates/core/src/metrics.rs`), camel-cased. Missing counters read as 0. */
export interface Metrics {
  reads: number;
  readBytes: number;
  readMs: number;
  actions: number;
  actionMs: number;
  unverifiedActions: number;
  verifyFailures: number;
  focusSteals: number;
  lateFocusSteals: number;
  focusRestored: number;
  focusRestoreFailures: number;
  policyBlocks: number;
  auditFailures: number;
  heals: number;
  healRefusals: number;
  healReads: number;
  pixelFallbacks: number;
  dialogScoped: number;
  clipboardReads: number;
  clipboardWrites: number;
  screenshots: number;
}

export interface ServerInfo { protocolVersion: string; server: string; version: string }

type Dict = Record<string, unknown>;
const isDict = (v: unknown): v is Dict => typeof v === "object" && v !== null && !Array.isArray(v);
const str = (v: unknown): string | undefined => (typeof v === "string" ? v : undefined);
const num = (v: unknown, d = 0): number => (typeof v === "number" && Number.isFinite(v) ? v : d);

export function parseBounds(d: unknown): Bounds | undefined {
  if (!isDict(d)) return undefined;
  return { x: num(d.x), y: num(d.y), w: num(d.w), h: num(d.h) };
}

export function parseNode(d: unknown): Node {
  const o = isDict(d) ? d : {};
  return {
    id: str(o.id) ?? "",
    role: str(o.role) ?? "",
    title: str(o.title) ?? "",
    value: str(o.value),
    children: Array.isArray(o.children) ? o.children.map(parseNode) : [],
    collapsed: num(o.collapsed),
    bounds: parseBounds(o.bounds),
    note: str(o.note),
  };
}

export function parseOutcome(d: unknown): Outcome {
  const o = isDict(d) ? d : {};
  return {
    summary: str(o.summary) ?? "",
    verified: o.verified === true,
    before: str(o.before),
    after: str(o.after),
    elapsedMs: num(o.elapsed_ms),
    focusStolen: o.focus_stolen === true,
    healedFrom: str(o.healed_from),
    delivery: str(o.delivery),
  };
}

export function parseImage(d: unknown): Image {
  const o = isDict(d) ? d : {};
  return {
    widthPx: num(o.width_px), heightPx: num(o.height_px), originX: num(o.origin_x), originY: num(o.origin_y),
    widthPt: num(o.width_pt), heightPt: num(o.height_pt), scale: num(o.scale), title: str(o.title) ?? "",
    pngB64: str(o.png_b64) ?? "",
  };
}

export function parseEvent(d: unknown, subscription = ""): DeskhandEvent {
  const o = isDict(d) ? d : {};
  return {
    app: str(o.app) ?? "", kind: str(o.kind) ?? "", id: str(o.id), role: str(o.role), title: str(o.title),
    value: str(o.value), dropped: typeof o.dropped === "number" ? o.dropped : undefined, subscription,
  };
}

export function parseCheck(d: unknown): Check {
  const o = isDict(d) ? d : {};
  return { name: str(o.name) ?? "", ok: o.ok === true, detail: str(o.detail) ?? "" };
}

const METRIC_KEYS: Array<[keyof Metrics, string]> = [
  ["reads", "reads"], ["readBytes", "read_bytes"], ["readMs", "read_ms"], ["actions", "actions"],
  ["actionMs", "action_ms"], ["unverifiedActions", "unverified_actions"], ["verifyFailures", "verify_failures"],
  ["focusSteals", "focus_steals"], ["lateFocusSteals", "late_focus_steals"], ["focusRestored", "focus_restored"],
  ["focusRestoreFailures", "focus_restore_failures"], ["policyBlocks", "policy_blocks"],
  ["auditFailures", "audit_failures"], ["heals", "heals"], ["healRefusals", "heal_refusals"],
  ["healReads", "heal_reads"], ["pixelFallbacks", "pixel_fallbacks"], ["dialogScoped", "dialog_scoped"],
  ["clipboardReads", "clipboard_reads"], ["clipboardWrites", "clipboard_writes"], ["screenshots", "screenshots"],
];

export function parseMetrics(d: unknown): Metrics {
  const o = isDict(d) ? d : {};
  const m = {} as Record<keyof Metrics, number>;
  for (const [k, wire] of METRIC_KEYS) m[k] = num(o[wire]);
  return m;
}

export function parseServerInfo(d: unknown): ServerInfo {
  const o = isDict(d) ? d : {};
  return { protocolVersion: str(o.protocol_version) ?? "", server: str(o.server) ?? "", version: str(o.version) ?? "" };
}

// -- helpers on trees and images -----------------------------------------------------------------------

/** The node and every descendant, depth first. */
export function* walk(node: Node): Generator<Node> {
  yield node;
  for (const c of node.children) yield* walk(c);
}

export interface NodeQuery { role?: string; title?: string }

export function findAll(node: Node, q: NodeQuery = {}): Node[] {
  return [...walk(node)].filter((n) => (q.role === undefined || n.role === q.role) && (q.title === undefined || n.title === q.title));
}

export function find(node: Node, q: NodeQuery = {}): Node | undefined {
  for (const n of walk(node)) {
    if ((q.role === undefined || n.role === q.role) && (q.title === undefined || n.title === q.title)) return n;
  }
  return undefined;
}

export function findById(node: Node, id: string): Node | undefined {
  for (const n of walk(node)) if (n.id === id) return n;
  return undefined;
}

/** The middle of an element's bounds, in screen points. */
export function center(b: Bounds): [number, number] {
  return [b.x + Math.trunc(b.w / 2), b.y + Math.trunc(b.h / 2)];
}

/** The screenshot's PNG bytes. */
export function imagePng(img: Image): Buffer {
  return Buffer.from(img.pngB64, "base64");
}
