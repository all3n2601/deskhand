#!/usr/bin/env python3
"""deskhand vs Munim Computer Use vs deskhand-mcp, in Munim's own measurement method.  macOS only.

    python3 bench/bench2.py --munim <munim-computer-use binary> --mcp <deskhand-mcp binary> \
        --ours ./target/release/deskhand [--sizes 100,1000,5000] [--passes 12]

Method (copied in spirit from Munim's README, "How it was measured"):
- a folder of N empty files is opened in Finder (without activating it), for each N;
- every server stays running (warm) for the whole run;
- each pass calls every server once, in a freshly shuffled order, so no server always goes first or last;
- the first pass is dropped; the median and the worst pass of the rest are reported;
- the machine's load average is logged before and after, so a noisy run can be recognised.

Every server runs under the macOS sandbox with network access denied, so none can phone home, and
the same profile for all of them keeps timing comparable. The tasks touch only Finder (read-only, a
window per size which is closed afterwards) and a scratch TextEdit document that is closed without
saving. Bytes are the text a model would read; tokens are roughly bytes / 4.

What it does not measure: anything but Finder and TextEdit, concurrency, a real tokenizer, task success.
"""
import argparse, json, os, random, re, shutil, statistics, subprocess, sys, time

SANDBOX = ["sandbox-exec", "-p", "(version 1)(allow default)(deny network*)"]


class Server:
    def __init__(self, name, argv, env=None):
        self.name = name
        self.p = subprocess.Popen(SANDBOX + argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                  env={**os.environ, **(env or {})}, text=True, bufsize=1)
        self.n = 0
        t = time.perf_counter()
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "bench2", "version": "0"}})
        self.startup_ms = (time.perf_counter() - t) * 1000
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n"); self.p.stdin.flush()
        tools = self.rpc("tools/list", {})["result"]["tools"]
        self.tools = len(tools)
        self.schema_bytes = len(json.dumps(tools, separators=(",", ":")).encode())

    def rpc(self, method, params, timeout=180):
        self.n += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n"); self.p.stdin.flush()
        deadline = time.time() + timeout
        while time.time() < deadline:
            line = self.p.stdout.readline()
            if not line: raise RuntimeError(f"{self.name}: server exited")
            try: m = json.loads(line)
            except ValueError: continue
            if m.get("id") == self.n: return m
        raise TimeoutError(f"{self.name}: {method}")

    def call(self, tool, args):
        t = time.perf_counter()
        m = self.rpc("tools/call", {"name": tool, "arguments": args})
        ms = (time.perf_counter() - t) * 1000
        r = m.get("result", {})
        text = "".join(c.get("text", "") for c in r.get("content", []) if c.get("type") == "text")
        return text, bool(r.get("isError")) or "error" in m, ms

    def close(self):
        try: self.p.stdin.close(); self.p.wait(timeout=5)
        except Exception: self.p.kill()


def osa(script):
    r = subprocess.run(["osascript", "-e", script], capture_output=True, text=True, timeout=60)
    if r.returncode != 0:
        # an earlier version swallowed this and leaked a Finder window per size, which skewed the results
        print(f"warning: AppleScript failed: {r.stderr.strip()[:200]}", file=sys.stderr)
    return r.stdout.strip()


def close_bench_windows(*names):
    """Close, one at a time, the Finder windows with exactly these names (Finder's `close` rejects 'every
    window whose ...'). Names are unique to this script, so a person's own windows are never matched."""
    cond = " or ".join(f'wname is "{n}"' for n in names)
    return osa(f'''tell application "Finder"
  repeat with i from (count of windows) to 1 by -1
    try
      set wname to (name of window i) as text
      if {cond} then close window i
    end try
  end repeat
  return count of windows
end tell''')


def finder_window_count():
    return int(osa('tell application "Finder" to count of windows') or 0)


def med(xs): return statistics.median(xs) if xs else float("nan")


def read_call(s, app):
    return s.call("read_tree" if s.mode == "native" else "get_app_state", {"app": app})


def finder_reads(servers, sizes, passes):
    base = "/tmp/dh-bench2"
    shutil.rmtree(base, ignore_errors=True); os.makedirs(base)
    out = {}
    opened = []
    before = finder_window_count()
    print(f"Finder windows before: {before}", file=sys.stderr)
    try:
        for n in sizes:
            d = f"{base}/dhbench_n{n}"; os.makedirs(d)
            for i in range(n): open(f"{d}/f{i:05d}.txt", "w").close()
            subprocess.run(["open", "-g", d]); opened.append(f"dhbench_n{n}"); time.sleep(3 + n / 2000)  # let Finder list it
            rows = {s.name: [] for s in servers}
            for p in range(passes + 1):
                order = servers[:]; random.shuffle(order)
                for s in order:
                    text, err, ms = read_call(s, "Finder")
                    if p > 0: rows[s.name].append((ms, len(text.encode()), text.count("\n") + 1, err))
            out[n] = rows
            close_bench_windows(f"dhbench_n{n}")  # one benchmark window open at a time, so sizes do not pile up
    finally:
        # exactly the windows this run opened, by their unique names (AppleScript string tests are case-insensitive,
        # so a looser pattern could close one of the user's own windows)
        close_bench_windows(*opened)
        shutil.rmtree(base, ignore_errors=True)
        after = finder_window_count()
        print(f"Finder windows after: {after}" + ("" if after == before else "  <-- NOT back to where it started"), file=sys.stderr)
    return out


def text_area(s, state):
    m = re.search(r"\[(e\d+)\] (?:AX)?TextArea", state)
    return m.group(1) if m else None


def textedit_writes(servers, passes):
    subprocess.run(["open", "-g", "-a", "TextEdit"]); time.sleep(1.5)
    osa('tell application "TextEdit" to close every document saving no'); osa('tell application "TextEdit" to make new document'); time.sleep(1)
    rows = {s.name: [] for s in servers}
    try:
        for p in range(passes + 1):
            order = servers[:]; random.shuffle(order)
            for s in order:
                osa('tell application "TextEdit" to set text of document 1 to ""')
                t = time.perf_counter(); calls = 0; ok = True
                if s.mode == "native":
                    st, e1, _ = s.call("read_tree", {"app": "TextEdit"})
                    out, e2, _ = s.call("append_text", {"app": "TextEdit", "role": "AXTextArea", "text": "bench-text"})
                    ok = not (e1 or e2)
                else:
                    st, e1, _ = s.call("get_app_state", {"app": "TextEdit"})
                    eid = text_area(s, st)
                    if not eid: ok = False
                    else:
                        out, e2, _ = s.call("type_text", {"element_id": eid, "text": "bench-text"}); ok = not e2
                ms = (time.perf_counter() - t) * 1000
                correct = osa('tell application "TextEdit" to get text of document 1') == "bench-text"
                if p > 0: rows[s.name].append((ms, ok and correct))
    finally:
        osa('tell application "TextEdit" to close every document saving no'); osa('tell application "TextEdit" to quit')
    return rows


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--munim", required=True); ap.add_argument("--mcp", required=True); ap.add_argument("--ours", required=True)
    ap.add_argument("--sizes", default="100,1000,5000"); ap.add_argument("--passes", type=int, default=12)
    ap.add_argument("--out", default="bench/results2.json"); ap.add_argument("--seed", type=int, default=7)
    a = ap.parse_args()
    random.seed(a.seed)
    servers = [
        Server("munim 0.18.0", [a.munim]), Server("deskhand-mcp", [a.mcp], {"COMPUTER_USE_BACKGROUND_ONLY": "1"}),
        Server("engine --legacy-names", [a.ours, "mcp", "--legacy-names", "--allow", "Finder,TextEdit"]),
        Server("engine native", [a.ours, "mcp", "--allow", "Finder,TextEdit"]),
    ]
    servers[0].mode = servers[1].mode = servers[2].mode = "state"; servers[3].mode = "native"
    load0 = os.getloadavg()
    result = {"servers": {s.name: {"tools": s.tools, "schema_bytes": s.schema_bytes, "startup_ms": round(s.startup_ms)} for s in servers}}
    try:
        reads = finder_reads(servers, [int(x) for x in a.sizes.split(",")], a.passes)
        writes = textedit_writes(servers, a.passes)
    finally:
        for s in servers: s.close()
    load1 = os.getloadavg()
    result["load_avg_before_after"] = [round(load0[0], 2), round(load1[0], 2)]
    result["finder_reads"] = {str(n): {k: {"median_ms": round(med([r[0] for r in v]), 1), "worst_ms": round(max(r[0] for r in v), 1), "bytes": int(med([r[1] for r in v])),
                                          "lines": int(med([r[2] for r in v])), "errors": sum(r[3] for r in v)} for k, v in rows.items()} for n, rows in reads.items()}
    result["textedit_write"] = {k: {"median_ms": round(med([r[0] for r in v]), 1), "worst_ms": round(max(r[0] for r in v), 1), "correct": f"{sum(r[1] for r in v)}/{len(v)}"} for k, v in writes.items()}
    json.dump(result, open(a.out, "w"), indent=2)
    names = [s.name for s in servers]
    print(f"{'':28}" + "".join(f"{n:>24}" for n in names))
    print(f"{'tools / tools/list bytes':28}" + "".join(f"{str(result['servers'][n]['tools'])+' / '+str(result['servers'][n]['schema_bytes']):>24}" for n in names))
    print(f"{'startup ms':28}" + "".join(f"{result['servers'][n]['startup_ms']:>24}" for n in names))
    for n, rows in result["finder_reads"].items():
        print(f"{'Finder '+n+' files: ms':28}" + "".join(f"{str(rows[k]['median_ms'])+' (max '+str(rows[k]['worst_ms'])+')':>24}" for k in names))
        print(f"{'  bytes / lines':28}" + "".join(f"{str(rows[k]['bytes'])+' / '+str(rows[k]['lines']):>24}" for k in names))
    print(f"{'TextEdit write ms':28}" + "".join(f"{str(result['textedit_write'][k]['median_ms'])+' ('+result['textedit_write'][k]['correct']+')':>24}" for k in names))
    print("load average before/after:", result["load_avg_before_after"])


main()
