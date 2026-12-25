#!/usr/bin/env python3
"""Cross-platform cached vs uncached tree-read benchmark and guard harness (R5.3, R2.11, R0.5).

Spawns a large-list fixture for each requested row count (e.g. 100, 300, 1000, 5000), keeps two
warm `deskhand mcp` processes alive (one normal / cached, one with DESKHAND_NO_CACHE=1 / uncached),
drops one warm-up pass, then times N shuffled passes of `read_tree` on each server.

Collects per-pass wall time, server process CPU time (Linux `/proc/<pid>/stat`, Windows
`GetProcessTimes`), `Metrics.platform_calls` delta, engine `read_ms` delta, response bytes/lines,
and checks cached-vs-uncached output equivalence and visible-rows note/hidden counts.

Emits a JSON artifact (`--out`) and a markdown table (`--md`, also printed to stdout), and fails
(exit 1) when any configured guard trips:
  * cached read slower than uncached by more than the allowed margin;
  * cached read time grows super-linearly with row count;
  * cached `platform_calls` exceeds an explicit cap or grows past the sub-linear ratio guard;
  * cached and uncached outputs differ (unless `--allow-mismatch` is passed).

Only drives the throwaway fixture app named by `--app` / `--app-regex`.
"""
import argparse
import ctypes
import ctypes.wintypes
import datetime
import json
import os
import platform
import random
import re
import shlex
import statistics
import subprocess
import sys
import time


class FILETIME(ctypes.Structure):
    _fields_ = [("dwLowDateTime", ctypes.wintypes.DWORD), ("dwHighDateTime", ctypes.wintypes.DWORD)]


def filetime_to_ms(ft):
    ticks = (ft.dwHighDateTime << 32) | ft.dwLowDateTime
    return ticks / 10_000.0  # 100 ns -> ms


def process_cpu_ms(proc):
    """Total user + kernel CPU time (ms) for a running child process, or None if unsupported."""
    if sys.platform.startswith("linux"):
        try:
            with open(f"/proc/{proc.pid}/stat", "r", encoding="utf-8") as f:
                raw = f.read()
            # comm may contain spaces or parens, so split after the final ')'.
            rest = raw[raw.rfind(")") + 2 :].split()
            utime = int(rest[11])
            stime = int(rest[12])
            ticks = os.sysconf("SC_CLK_TCK")
            return (utime + stime) * 1000.0 / ticks
        except OSError:
            return None
    if sys.platform == "win32":
        try:
            creation, exit_t, kernel, user = FILETIME(), FILETIME(), FILETIME(), FILETIME()
            handle = ctypes.wintypes.HANDLE(int(proc._handle))
            ok = ctypes.windll.kernel32.GetProcessTimes(
                handle,
                ctypes.byref(creation),
                ctypes.byref(exit_t),
                ctypes.byref(kernel),
                ctypes.byref(user),
            )
            if not ok:
                return None
            return filetime_to_ms(kernel) + filetime_to_ms(user)
        except Exception:  # noqa: BLE001
            return None
    return None


class McpServer:
    def __init__(self, name, dh, allow_app, env_extra=None):
        self.name = name
        env = os.environ.copy()
        env.pop("DESKHAND_NO_CACHE", None)
        if env_extra:
            env.update(env_extra)
        # With DESKHAND_CACHE_TRACE set, the server's stderr is kept so the cache-trace lines can be printed per size.
        self.log_path = None
        err = subprocess.DEVNULL
        if os.environ.get("DESKHAND_CACHE_TRACE"):
            import tempfile

            fd, self.log_path = tempfile.mkstemp(prefix=f"cache-bench-{name}-", suffix=".log")
            err = os.fdopen(fd, "w")
        self.p = subprocess.Popen(
            [dh, "mcp", "--allow", allow_app],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=err,
            env=env,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
        )
        self.n = 0
        self.rpc(
            "initialize",
            {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "cache_bench", "version": "0"},
            },
        )
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        self.p.stdin.flush()

    def rpc(self, method, params, timeout=180):
        self.n += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        deadline = time.time() + timeout
        while time.time() < deadline:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError(f"{self.name}: server exited unexpectedly")
            try:
                msg = json.loads(line)
            except ValueError:
                continue
            if msg.get("id") == self.n:
                return msg
        raise TimeoutError(f"{self.name}: timed out waiting for {method}")

    def call(self, tool, args, timeout=180):
        msg = self.rpc("tools/call", {"name": tool, "arguments": args}, timeout=timeout)
        res = msg.get("result", {})
        text = "".join(c.get("text", "") for c in res.get("content", []) if c.get("type") == "text")
        is_err = bool(res.get("isError")) or "error" in msg
        return text, is_err

    def metrics(self):
        text, err = self.call("metrics", {}, timeout=30)
        if err:
            return {}
        try:
            return json.loads(text)
        except ValueError:
            return {}

    def close(self):
        try:
            if self.p.stdin:
                self.p.stdin.close()
            self.p.wait(timeout=5)
        except Exception:  # noqa: BLE001
            self.p.kill()
        if self.log_path:
            try:
                with open(self.log_path, encoding="utf-8", errors="replace") as f:
                    seen = []
                    for line in f:
                        if "cache-trace" in line and line not in seen:
                            seen.append(line)
                for line in seen[:20]:
                    print(f"  [{self.name}] {line.rstrip()}", flush=True)
                os.unlink(self.log_path)
            except OSError:
                pass


def wait_for_app(dh, app_re, proc, timeout_s=45):
    pat = re.compile(app_re)
    deadline = time.time() + timeout_s
    last_doc = ""
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"fixture exited early with code {proc.returncode}")
        r = subprocess.run(
            [dh, "doctor"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=30,
        )
        last_doc = r.stdout + r.stderr
        for line in last_doc.splitlines():
            m = re.search(r"applications visible: [1-9][0-9]*: (.+)", line)
            if m:
                for entry in m.group(1).split(","):
                    name = entry.strip()
                    if pat.search(name):
                        return name
        time.sleep(0.5)
    raise RuntimeError(f"fixture matching {app_re!r} never appeared in doctor:\n{last_doc}")


def strip_version(text):
    lines = text.splitlines()
    if lines and lines[0].startswith("version "):
        return "\n".join(lines[1:])
    return "\n".join(lines)


def max_hidden(text):
    vals = [int(m) for m in re.findall(r"\(\+(\d+) hidden\)", text)]
    return max(vals) if vals else 0


def med(xs):
    clean = [x for x in xs if x is not None]
    return statistics.median(clean) if clean else None


def worst(xs):
    clean = [x for x in xs if x is not None]
    return max(clean) if clean else None


def r2(v):
    return round(v, 2) if v is not None else None


def summarize(samples):
    return {
        "passes": len(samples),
        "errors": sum(1 for s in samples if s["error"]),
        "median_wall_ms": r2(med([s["wall_ms"] for s in samples])),
        "worst_wall_ms": r2(worst([s["wall_ms"] for s in samples])),
        "median_cpu_ms": r2(med([s["cpu_ms"] for s in samples])),
        "worst_cpu_ms": r2(worst([s["cpu_ms"] for s in samples])),
        "median_engine_ms": r2(med([s["engine_read_ms"] for s in samples])),
        "median_calls": int(med([s["platform_calls"] for s in samples])) if samples else 0,
        "min_calls": min((s["platform_calls"] for s in samples), default=0),
        "max_calls": max((s["platform_calls"] for s in samples), default=0),
        "median_bytes": int(med([s["bytes"] for s in samples])) if samples else 0,
        "median_lines": int(med([s["lines"] for s in samples])) if samples else 0,
        "max_hidden": max((s["hidden"] for s in samples), default=0),
        "visible_rows_note": any(s["visible_rows_note"] for s in samples),
        "wall_samples_ms": [r2(s["wall_ms"]) for s in samples],
        "cpu_samples_ms": [r2(s["cpu_ms"]) for s in samples],
        "call_samples": [s["platform_calls"] for s in samples],
    }


def spawn_fixture(args, rows):
    env = os.environ.copy()
    env["LIST_ROWS"] = str(rows)
    env["TABLE_ROWS"] = str(args.table_rows)
    cmd_str = args.spawn.format(rows=rows)
    if args.shell:
        return subprocess.Popen(cmd_str, shell=True, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    cmd = shlex.split(cmd_str, posix=(sys.platform != "win32"))
    # On Windows, shlex(posix=False) keeps surrounding quotes; strip them.
    if sys.platform == "win32":
        cmd = [c.strip('"') for c in cmd]
    return subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def run_size(args, rows):
    print(f"=== [{args.label}] {rows} rows", flush=True)
    proc = spawn_fixture(args, rows)
    cached_srv = None
    uncached_srv = None
    try:
        app_name = wait_for_app(args.dh, args.app_regex, proc, timeout_s=args.startup_timeout)
        settle = args.settle_large_s if (args.settle_large_s is not None and rows >= 5000) else args.settle_s
        time.sleep(settle)
        cached_srv = McpServer("cached", args.dh, app_name)
        uncached_srv = McpServer("uncached", args.dh, app_name, {"DESKHAND_NO_CACHE": "1"})
        if args.wait_for_text:
            deadline = time.time() + args.wait_timeout
            while time.time() < deadline:
                text, err = cached_srv.call("read_tree", {"app": app_name}, timeout=args.read_timeout)
                if not err and args.wait_for_text in text:
                    break
                time.sleep(0.5)
        servers = [cached_srv, uncached_srv]
        samples = {"cached": [], "uncached": []}
        last_body = {}
        for p in range(args.passes + 1):
            order = servers[:]
            random.shuffle(order)
            for srv in order:
                m0 = srv.metrics()
                cpu0 = process_cpu_ms(srv.p)
                t0 = time.perf_counter()
                text, err = srv.call("read_tree", {"app": app_name}, timeout=args.read_timeout)
                wall_ms = (time.perf_counter() - t0) * 1000.0
                cpu1 = process_cpu_ms(srv.p)
                m1 = srv.metrics()
                cpu_ms = (cpu1 - cpu0) if (cpu0 is not None and cpu1 is not None and cpu1 >= cpu0) else None
                calls = int(m1.get("platform_calls", 0)) - int(m0.get("platform_calls", 0))
                engine_ms = int(m1.get("read_ms", 0)) - int(m0.get("read_ms", 0))
                body = strip_version(text)
                if p > 0:
                    samples[srv.name].append(
                        {
                            "wall_ms": wall_ms,
                            "cpu_ms": cpu_ms,
                            "engine_read_ms": engine_ms,
                            "platform_calls": calls,
                            "bytes": len(text.encode("utf-8")),
                            "lines": text.count("\n") + (1 if text else 0),
                            "error": err,
                            "hidden": max_hidden(text),
                            "visible_rows_note": "only visible rows were read" in text,
                        }
                    )
                    last_body[srv.name] = body
        trees_match = last_body.get("cached") == last_body.get("uncached")
        mismatch_preview = None
        if not trees_match:
            c_lines = (last_body.get("cached") or "").splitlines()
            u_lines = (last_body.get("uncached") or "").splitlines()
            for i, (cl, ul) in enumerate(zip(c_lines, u_lines)):
                if cl != ul:
                    mismatch_preview = f"line {i}: cached={cl!r} uncached={ul!r}"
                    break
            if mismatch_preview is None:
                mismatch_preview = f"line count cached={len(c_lines)} uncached={len(u_lines)}"
        return {
            "rows": rows,
            "app": app_name,
            "trees_match": trees_match,
            "mismatch_preview": mismatch_preview,
            "cached": summarize(samples["cached"]),
            "uncached": summarize(samples["uncached"]),
        }
    finally:
        for srv in (cached_srv, uncached_srv):
            if srv is not None:
                srv.close()
        try:
            proc.terminate()
            proc.wait(timeout=5)
        except Exception:  # noqa: BLE001
            try:
                proc.kill()
            except Exception:  # noqa: BLE001
                pass


def evaluate_checks(args, results):
    checks = []

    def add(name, ok, detail):
        checks.append({"name": name, "ok": bool(ok), "detail": detail})

    by_size = {r["rows"]: r for r in results}

    for r in results:
        n = r["rows"]
        c, u = r["cached"], r["uncached"]
        add(f"n={n}: no read errors", c["errors"] == 0 and u["errors"] == 0, f"cached_err={c['errors']} uncached_err={u['errors']}")
        if not args.allow_mismatch:
            add(f"n={n}: cached matches uncached", r["trees_match"], r["mismatch_preview"] or "exact match")
        timed = args.wall_guards_max_rows is None or n <= args.wall_guards_max_rows
        # Guard 1: cached must not be slower than uncached beyond the allowed margin.
        if timed and c["median_wall_ms"] is not None and u["median_wall_ms"] is not None:
            limit = u["median_wall_ms"] * args.max_cached_slowdown_ratio + args.max_cached_slowdown_abs_ms
            add(
                f"n={n}: cached not slower than uncached",
                c["median_wall_ms"] <= limit,
                f"cached={c['median_wall_ms']}ms uncached={u['median_wall_ms']}ms limit={limit:.1f}ms",
            )
        # Guard 1b: where the platform's cache is expected to win, cached must beat uncached by a clear margin.
        need = args.min_cached_speedup if n >= args.min_speedup_rows else args.min_cached_speedup_below
        if timed and need is not None and c["median_wall_ms"] and u["median_wall_ms"] is not None:
            speedup = u["median_wall_ms"] / c["median_wall_ms"]
            add(
                f"n={n}: cached at least {need}x faster",
                speedup >= need,
                f"cached={c['median_wall_ms']}ms uncached={u['median_wall_ms']}ms speedup={speedup:.2f}x",
            )
        # Guard 1c: a fixed per-row call cost (for platforms whose toolkits expose no usable bulk cache, so
        # calls are linear by nature): catches an extra per-row call creeping in.
        if args.max_calls_per_row is not None and c["max_calls"] is not None:
            cap = args.max_calls_per_row * n + args.min_call_limit
            add(
                f"n={n}: cached platform_calls <= {args.max_calls_per_row}/row + {args.min_call_limit:g}",
                c["max_calls"] <= cap,
                f"max_calls={c['max_calls']} cap={cap:.0f} ({c['max_calls'] / n:.2f}/row)",
            )
        # Explicit call caps per size if provided.
        cap = getattr(args, f"max_calls_{n}", None)
        if cap is not None:
            add(f"n={n}: cached platform_calls <= {cap}", c["max_calls"] <= cap, f"max_calls={c['max_calls']}")
        if n >= 100:
            add(
                f"n={n}: visible rows folded (+N hidden)",
                c["max_hidden"] > 0 and c["visible_rows_note"],
                f"max_hidden={c['max_hidden']} visible_rows_note={c['visible_rows_note']}",
            )

    # Guard 2: cached read time must not grow super-linearly with rows.
    sizes = sorted(by_size.keys())
    for i in range(len(sizes) - 1):
        n1, n2 = sizes[i], sizes[i + 1]
        if n1 <= 0 or n2 <= n1:
            continue
        if args.wall_guards_max_rows is not None and n2 > args.wall_guards_max_rows:
            continue
        t1 = by_size[n1]["cached"]["median_wall_ms"]
        t2 = by_size[n2]["cached"]["median_wall_ms"]
        if t1 is None or t2 is None:
            continue
        row_ratio = n2 / n1
        # The toolkit's own cost per element can grow with the list (GTK's does, uncached as much as cached), so the
        # cached path may grow as fast as the rows or as the per-node path on the same app, whichever is more, and
        # by at most the factor beyond that.
        u1 = by_size[n1]["uncached"]["median_wall_ms"]
        u2 = by_size[n2]["uncached"]["median_wall_ms"]
        uncached_ratio = (u2 / u1) if (u1 and u2) else row_ratio
        allowed = max(row_ratio, uncached_ratio)
        limit = max(t1 * allowed * args.max_superlinear_factor, args.superlinear_floor_ms)
        add(
            f"cached wall scaling {n1}->{n2}",
            t2 <= limit,
            f"t({n1})={t1}ms t({n2})={t2}ms ratio={t2 / max(t1, 0.1):.2f}x (rows {row_ratio:.2f}x, uncached {uncached_ratio:.2f}x, limit {limit:.1f}ms)",
        )

    # Guard 3: cached platform_calls must scale sub-linearly across sizes.
    if args.max_call_growth_ratio and len(sizes) >= 2:
        n1 = 300 if 300 in by_size else sizes[0]
        n2 = sizes[-1]
        if n2 > n1:
            c1 = by_size[n1]["cached"]["max_calls"]
            c2 = by_size[n2]["cached"]["max_calls"]
            limit = max(c1 * args.max_call_growth_ratio, args.min_call_limit)
            add(
                f"cached call scaling {n1}->{n2}",
                c2 <= limit,
                f"calls({n1})={c1} calls({n2})={c2} ratio={c2 / max(c1, 1):.2f}x (rows {n2 / n1:.2f}x, limit {limit:.1f})",
            )

    return checks


def render_markdown(payload):
    label = payload["label"]
    runner = payload["env"]
    lines = [
        f"### Cache benchmark: {label} ({runner['os']} {runner['machine']}, {runner['cpu_count']} CPUs, CI-hosted={runner['ci']})",
        "",
        "| Rows | Cached wall ms (worst) | Uncached wall ms (worst) | Speedup | Cached CPU ms | Uncached CPU ms | Cached calls | Uncached calls | Hidden | Note | Match |",
        "|---:|---:|---:|---:|---:|---:|---:|---:|---:|:---:|:---:|",
    ]
    for r in payload["results"]:
        c, u = r["cached"], r["uncached"]
        speedup = (
            f"{u['median_wall_ms'] / c['median_wall_ms']:.2f}x"
            if c["median_wall_ms"] and u["median_wall_ms"]
            else "n/a"
        )
        c_cpu = f"{c['median_cpu_ms']}" if c["median_cpu_ms"] is not None else "n/a"
        u_cpu = f"{u['median_cpu_ms']}" if u["median_cpu_ms"] is not None else "n/a"
        note = "yes" if c["visible_rows_note"] else "no"
        match = "yes" if r["trees_match"] else "NO"
        lines.append(
            f"| {r['rows']:,} | {c['median_wall_ms']} ({c['worst_wall_ms']}) | {u['median_wall_ms']} ({u['worst_wall_ms']}) | {speedup} | {c_cpu} | {u_cpu} | {c['median_calls']} | {u['median_calls']} | {c['max_hidden']} | {note} | {match} |"
        )
    lines.append("")
    lines.append("Guards:")
    for ch in payload["checks"]:
        mark = "ok" if ch["ok"] else "FAIL"
        lines.append(f"- `{mark}` {ch['name']}: {ch['detail']}")
    return "\n".join(lines) + "\n"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--label", required=True)
    ap.add_argument("--dh", required=True)
    ap.add_argument("--app-regex", required=True)
    ap.add_argument("--spawn", required=True, help="Command template with {rows}")
    ap.add_argument("--shell", action="store_true")
    ap.add_argument("--sizes", default="100,300,1000,5000")
    ap.add_argument("--table-rows", type=int, default=0)
    ap.add_argument("--passes", type=int, default=7)
    ap.add_argument("--seed", type=int, default=7)
    ap.add_argument("--startup-timeout", type=float, default=45.0)
    ap.add_argument("--read-timeout", type=float, default=180.0)
    ap.add_argument("--settle-s", type=float, default=2.0)
    ap.add_argument("--settle-large-s", type=float, default=None, help="Override settle time when rows >= 5000")
    ap.add_argument("--wait-for-text", default=None, help="Poll read_tree until this text appears before timing passes")
    ap.add_argument("--wait-timeout", type=float, default=20.0)
    ap.add_argument("--out", required=True)
    ap.add_argument("--md", required=True)
    ap.add_argument("--allow-mismatch", action="store_true")
    ap.add_argument("--max-cached-slowdown-ratio", type=float, default=1.15)
    ap.add_argument("--max-cached-slowdown-abs-ms", type=float, default=25.0)
    ap.add_argument("--max-superlinear-factor", type=float, default=1.5)
    ap.add_argument("--superlinear-floor-ms", type=float, default=150.0)
    ap.add_argument("--max-call-growth-ratio", type=float, default=2.5, help="Sub-linear guard on cached calls from 300 rows to the largest size; 0 disables it")
    ap.add_argument("--max-calls-per-row", type=float, default=None, help="Cap cached calls at this many per row (+ --min-call-limit) at every size")
    ap.add_argument("--min-cached-speedup", type=float, default=None, help="Require uncached/cached median wall time >= this")
    ap.add_argument("--min-speedup-rows", type=int, default=0, help="Apply --min-cached-speedup only from this many rows")
    ap.add_argument("--min-cached-speedup-below", type=float, default=None, help="Below --min-speedup-rows, require this speedup instead (default: none there)")
    ap.add_argument("--wall-guards-max-rows", type=int, default=None, help="Apply the wall-time guards only up to this many rows (call-count guards still apply at every size)")
    ap.add_argument("--min-call-limit", type=float, default=50.0)
    ap.add_argument("--max-calls-300", type=int, default=None)
    ap.add_argument("--max-calls-1000", type=int, default=None)
    ap.add_argument("--max-calls-5000", type=int, default=None)
    ap.add_argument("--report-only", action="store_true", help="Always exit 0 after writing JSON and markdown (for initial calibration)")
    args = ap.parse_args()

    random.seed(args.seed)
    sizes = [int(x.strip()) for x in args.sizes.split(",") if x.strip()]
    results = [run_size(args, n) for n in sizes]
    checks = evaluate_checks(args, results)
    load = list(os.getloadavg()) if hasattr(os, "getloadavg") else None

    payload = {
        "label": args.label,
        "timestamp_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "env": {
            "os": platform.system(),
            "release": platform.release(),
            "machine": platform.machine(),
            "cpu_count": os.cpu_count(),
            "python": platform.python_version(),
            "ci": bool(os.environ.get("GITHUB_ACTIONS")),
            "load_avg": [round(x, 2) for x in load] if load else None,
        },
        "config": {
            "sizes": sizes,
            "table_rows": args.table_rows,
            "passes": args.passes,
            "seed": args.seed,
            "max_cached_slowdown_ratio": args.max_cached_slowdown_ratio,
            "max_cached_slowdown_abs_ms": args.max_cached_slowdown_abs_ms,
            "max_superlinear_factor": args.max_superlinear_factor,
            "superlinear_floor_ms": args.superlinear_floor_ms,
            "max_call_growth_ratio": args.max_call_growth_ratio,
            "min_call_limit": args.min_call_limit,
            "max_calls_per_row": args.max_calls_per_row,
            "min_cached_speedup": args.min_cached_speedup,
            "min_speedup_rows": args.min_speedup_rows,
            "min_cached_speedup_below": args.min_cached_speedup_below,
            "wall_guards_max_rows": args.wall_guards_max_rows,
            "max_calls_300": args.max_calls_300,
            "max_calls_1000": args.max_calls_1000,
            "max_calls_5000": args.max_calls_5000,
        },
        "results": results,
        "checks": checks,
    }

    out_dir = os.path.dirname(os.path.abspath(args.out))
    md_dir = os.path.dirname(os.path.abspath(args.md))
    os.makedirs(out_dir, exist_ok=True)
    os.makedirs(md_dir, exist_ok=True)
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(payload, f, indent=2)
    md = render_markdown(payload)
    with open(args.md, "w", encoding="utf-8") as f:
        f.write(md)
    print(md, flush=True)

    failed = [c for c in checks if not c["ok"]]
    if failed and not args.report_only:
        print(f"FAIL [{args.label}]: {len(failed)} guard(s) failed", flush=True)
        return 1
    print(f"ALL [{args.label}] BENCH GUARDS PASSED" if not failed else f"REPORT [{args.label}]: {len(failed)} guard(s) tripped (report-only)", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
