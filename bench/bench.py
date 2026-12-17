#!/usr/bin/env python3
"""deskhand-mcp vs the deskhand engine, same machine, same method.  macOS only.

    python3 bench/bench.py --theirs /path/to/deskhand-mcp/binary --ours ./target/release/deskhand

Each server is started as its own process over stdio (never through anyone's broker), so a running
session is not disturbed. The tasks touch only Finder (read-only) and a scratch TextEdit document
this script creates and closes without saving. TextEdit is left as it was found.

What is measured: startup, tool-schema size, read size and latency, a verified write checked by an
independent oracle (AppleScript, not either server), whether the frontmost app changed, and what
happens when the UI shifts between a read and an act. Bytes are text bytes the model would read;
tokens are roughly bytes / 4, a stand-in and not a tokenizer count.
"""
import argparse, json, os, re, statistics, subprocess, sys, time


class Server:
    def __init__(self, name, argv, env=None):
        self.name = name
        t0 = time.perf_counter()
        self.p = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                  env={**os.environ, **(env or {})}, text=True, bufsize=1)
        self.n = 0
        init = self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                       "clientInfo": {"name": "bench", "version": "0"}})
        self.startup_ms = (time.perf_counter() - t0) * 1000
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        self.init = init

    def send(self, msg):
        self.p.stdin.write(json.dumps(msg) + "\n")
        self.p.stdin.flush()

    def rpc(self, method, params, timeout=60):
        self.n += 1
        i = self.n
        self.send({"jsonrpc": "2.0", "id": i, "method": method, "params": params})
        deadline = time.time() + timeout
        while time.time() < deadline:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError(f"{self.name}: server exited")
            try:
                m = json.loads(line)
            except ValueError:
                continue
            if m.get("id") == i:
                return m
        raise TimeoutError(f"{self.name}: {method} timed out")

    def tools(self):
        raw = json.dumps(self.rpc("tools/list", {})["result"]["tools"], separators=(",", ":"))
        return json.loads(raw), len(raw.encode())

    def call(self, tool, args):
        """-> (text, is_error, ms)"""
        t0 = time.perf_counter()
        m = self.rpc("tools/call", {"name": tool, "arguments": args})
        ms = (time.perf_counter() - t0) * 1000
        if "error" in m:
            return json.dumps(m["error"]), True, ms
        r = m["result"]
        text = "".join(c.get("text", "") for c in r.get("content", []) if c.get("type") == "text")
        return text, bool(r.get("isError")), ms

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=5)
        except Exception:
            self.p.kill()


def osa(script):
    r = subprocess.run(["osascript", "-e", script], capture_output=True, text=True, timeout=30)
    return r.stdout.strip()


def frontmost():
    return subprocess.run(["lsappinfo", "front"], capture_output=True, text=True).stdout.strip()


def textedit_setup():
    subprocess.run(["open", "-g", "-a", "TextEdit"], check=True)  # -g: do not activate
    for _ in range(50):
        if subprocess.run(["pgrep", "-x", "TextEdit"], capture_output=True).returncode == 0:
            break
        time.sleep(0.2)
    osa('tell application "TextEdit" to close every document saving no')
    osa('tell application "TextEdit" to make new document')
    time.sleep(1.0)


def textedit_teardown():
    osa('tell application "TextEdit" to close every document saving no')
    osa('tell application "TextEdit" to quit')


def doc_texts():
    out = osa('tell application "TextEdit" to get text of every document')
    return out


def med(xs):
    return statistics.median(xs) if xs else float("nan")


def text_area_id(state):
    m = re.search(r"\[(e\d+)\] (?:AX)?TextArea", state)
    return m.group(1) if m else None


def startup_median(argv, env, n=5):
    xs = []
    for _ in range(n):
        t = Server("startup", argv, env)
        xs.append(t.startup_ms)
        t.close()
    return round(med(xs))


def run_one(s, mode, startup):
    res = {"server": s.name, "startup_ms_median_of_5": startup}
    tools, schema_bytes = s.tools()
    res["tools"] = len(tools)
    res["schema_bytes"] = schema_bytes

    # --- read cost (Finder, read-only) -------------------------------------------------------
    if mode == "state":
        read = lambda app: s.call("get_app_state", {"app": app})
    else:
        read = lambda app: s.call("read_tree", {"app": app})
    read("Finder")  # warm-up
    runs = [read("Finder") for _ in range(10)]
    res["finder_read_bytes"] = len(runs[-1][0].encode())
    res["finder_read_lines"] = runs[-1][0].count("\n") + 1
    res["finder_read_ms_median"] = round(med([r[2] for r in runs]), 1)
    res["finder_read_error"] = runs[-1][1]

    # --- verified write into a scratch TextEdit document ---------------------------------------
    textedit_setup()
    writes = []
    try:
        for i in range(5):
            osa('tell application "TextEdit" to set text of document 1 to ""')
            before = frontmost()
            t0 = time.perf_counter()
            nbytes = 0
            calls = 0
            ok_path = True
            if mode == "state":
                st, err, _ = s.call("get_app_state", {"app": "TextEdit"})
                calls += 1; nbytes += len(st.encode())
                eid = text_area_id(st)
                if not eid:
                    ok_path = False
                else:
                    out, err, _ = s.call("type_text", {"element_id": eid, "text": "bench-text"})
                    calls += 1; nbytes += len(out.encode())
                    ok_path = not err
            else:
                st, err, _ = s.call("read_tree", {"app": "TextEdit"})
                calls += 1; nbytes += len(st.encode())
                out, err, _ = s.call("append_text", {"app": "TextEdit", "role": "AXTextArea", "text": "bench-text"})
                calls += 1; nbytes += len(out.encode())
                ok_path = not err
            ms = (time.perf_counter() - t0) * 1000
            after = frontmost()
            got = osa('tell application "TextEdit" to get text of document 1')
            writes.append({"ms": ms, "bytes": nbytes, "calls": calls, "ok": ok_path,
                           "correct": got == "bench-text", "focus_changed": before != after})
        res["write_ms_median"] = round(med([w["ms"] for w in writes]), 1)
        res["write_bytes_median"] = int(med([w["bytes"] for w in writes]))
        res["write_calls"] = writes[0]["calls"]
        res["write_correct"] = f'{sum(w["correct"] for w in writes)}/{len(writes)}'
        res["write_focus_changes"] = sum(w["focus_changed"] for w in writes)

        # --- stale id: the UI shifts between the read and the act ------------------------------
        # Read document 1, then make a second document (a new window in front), then use the old id.
        osa('tell application "TextEdit" to close every document saving no')
        osa('tell application "TextEdit" to make new document')
        time.sleep(0.8)
        osa('tell application "TextEdit" to set text of document 1 to "ORIGINAL"')
        time.sleep(0.3)
        if mode == "state":
            st, _, _ = s.call("get_app_state", {"app": "TextEdit"})
            eid = text_area_id(st)
        else:
            st, _, _ = s.call("read_tree", {"app": "TextEdit"})
            eid = None
        osa('tell application "TextEdit" to make new document')  # the shift: a new front window
        time.sleep(0.8)
        osa('tell application "TextEdit" to set text of document 1 to "NEWDOC"')
        time.sleep(0.3)
        if mode == "state" and eid:
            out, err, _ = s.call("type_text", {"element_id": eid, "text": "-STALE"})
        elif mode != "state":
            m = re.search(r"\[([0-9.]+)\] AXTextArea", st)
            out, err, _ = s.call("append_text", {"app": "TextEdit", "id": m.group(1), "text": "-STALE"}) if m else ("no area", True, 0)
        else:
            out, err = "no text area found", True
        texts = osa('tell application "TextEdit" to get text of every document')
        docs = [d.strip() for d in texts.split(", ")]
        landed = [d for d in docs if d.endswith("-STALE")]
        if err and not landed:
            outcome = "refused (nothing written)"
        elif any(d.startswith("ORIGINAL") for d in landed):
            outcome = "wrote to the document that was read"
        elif any(d.startswith("NEWDOC") for d in landed):
            outcome = "WROTE TO THE WRONG DOCUMENT"
        else:
            outcome = "reported success, nothing written" if not err else "unclear"
        res["stale_outcome"] = outcome
        res["stale_reply"] = out[:200]
    finally:
        textedit_teardown()
    return res


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--theirs", required=True)
    ap.add_argument("--ours", required=True)
    ap.add_argument("--out", default="bench/results.json")
    a = ap.parse_args()
    servers = [
        ("deskhand-mcp", [a.theirs], {"COMPUTER_USE_BACKGROUND_ONLY": "1"}, "state"),
        ("engine --legacy-names", [a.ours, "mcp", "--legacy-names", "--allow", "Finder,TextEdit"], {}, "state"),
        ("engine native", [a.ours, "mcp", "--allow", "Finder,TextEdit"], {}, "native"),
        ("engine native +self-heal", [a.ours, "mcp", "--self-heal", "--allow", "Finder,TextEdit"], {}, "native"),
    ]
    results = []
    for name, argv, env, mode in servers:
        print(f"== {name}", file=sys.stderr)
        startup = startup_median(argv, env)
        s = Server(name, argv, env)
        try:
            results.append(run_one(s, mode, startup))
        finally:
            s.close()
    json.dump(results, open(a.out, "w"), indent=2)
    keys = [k for k in results[0]]
    for k in dict.fromkeys(k for r in results for k in r):
        print(f"{k:26}", " | ".join(str(r.get(k, "-")) for r in results))


main()
