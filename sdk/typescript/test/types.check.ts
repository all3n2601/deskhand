// Compile-time check of the public surface (`npm run typecheck`); never executed.
import {
  Client, ErrorCode, EventKind, LockedError, connect, find, withClient,
  type DeskhandEvent, type Image, type Metrics, type Node, type Outcome,
} from "../src/index.js";

export async function surface(): Promise<void> {
  const dh: Client = await connect({ socketPath: "/tmp/x.sock", name: "n", allow: ["A"], deny: [] });
  const tree: Node = await dh.tree("A", { menus: false });
  const box: Node | undefined = find(tree, { role: "AXTextArea" });
  const out: Outcome = await dh.appendText("A", box?.id ?? "", "x");
  const verified: boolean = out.verified;
  const after: string | undefined = out.after;
  const img: Image = await dh.screenshot("A", { maxSide: 800 });
  const m: Metrics = await dh.metrics();
  const apps: string[] = await dh.apps();
  const text: string = await dh.clipboardRead();
  const sub = await dh.subscribe("A", { kinds: [EventKind.ValueChanged, "title_changed"] });
  for await (const ev of sub) {
    const e: DeskhandEvent = ev;
    if (e.kind === EventKind.Overflow) console.log(e.dropped);
    break;
  }
  try { await dh.press("A", "0.0"); } catch (e) {
    if (e instanceof LockedError && e.code === ErrorCode.Locked) console.log(e.data);
  }
  // @ts-expect-error `verified` is a boolean, not a string
  const wrong: string = out.verified;
  await withClient({}, async (c) => c.activate("A"));
  void [verified, after, img.pngB64, m.actions, apps, text, wrong];
}
