export {
  Client, Subscription, connect, withClient, defaultSocketPath, PROTOCOL_VERSION, MAX_LINE, DEFAULT_CALL_TIMEOUT_MS,
  type Action, type ConnectOptions,
} from "./client.js";
export * from "./errors.js";
export {
  EventKind, walk, find, findAll, findById, center, imagePng,
  type Bounds, type Check, type DeskhandEvent, type Done, type Image, type Metrics, type Node, type NodeQuery,
  type Outcome, type ServerInfo,
} from "./types.js";
