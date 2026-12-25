"""Checks what a real OpenTelemetry Collector wrote after receiving deskhand's OTLP/HTTP JSON export (R7.8).

    python3 ci/otel-collector-check.py <file exporter output> <app name> <typed text>

The input is the collector's file exporter output: one OTLP JSON ExportMetricsServiceRequest per line, re-encoded by
the collector from what its OTLP receiver parsed. Exit 0 when the newest export holds the expected metrics and no
line anywhere holds the app name or the typed text; 1 otherwise (the caller retries while exports arrive).
"""
import json
import sys

path, app, mark = sys.argv[1], sys.argv[2], sys.argv[3]
try:
    raw = open(path, encoding="utf-8").read()
except FileNotFoundError:
    sys.exit(f"no collector output yet at {path}")
lines = [l for l in raw.splitlines() if l.strip()]
if not lines:
    sys.exit("the collector has written nothing yet")
for needle in (app, mark):
    if needle in raw:
        sys.exit(f"PRIVACY: {needle!r} is in what the collector received")


def attrs(kvs):
    return {kv["key"]: next(iter(kv["value"].values())) for kv in kvs or []}


metrics = {}
resource = {}
for line in lines:
    for rm in json.loads(line).get("resourceMetrics", []):
        resource = attrs(rm.get("resource", {}).get("attributes"))
        for sm in rm.get("scopeMetrics", []):
            for m in sm.get("metrics", []):
                metrics[m["name"]] = m  # the newest export of each metric wins

problems = []
if resource.get("service.name") != "deskhand":
    problems.append(f"resource service.name is {resource.get('service.name')!r}")
actions = metrics.get("deskhand.actions", {}).get("sum", {})
pts = actions.get("dataPoints", [])
if not pts or int(pts[-1].get("asInt", "0")) < 1:
    problems.append(f"deskhand.actions is not a sum of at least 1: {actions}")
elif not actions.get("isMonotonic") or actions.get("aggregationTemporality") not in (2, "AGGREGATION_TEMPORALITY_CUMULATIVE"):
    problems.append(f"deskhand.actions is not a cumulative monotonic sum: {actions}")
if "gauge" not in metrics.get("deskhand.sessions.active", {}):
    problems.append("no deskhand.sessions.active gauge")
lat = metrics.get("deskhand.action.latency", {})
hist = lat.get("histogram", {}).get("dataPoints", [])
append = [p for p in hist if attrs(p.get("attributes")).get("deskhand.tool") == "append_text"]
if lat.get("unit") != "ms" or not append:
    problems.append(f"no deskhand.action.latency (ms) point for append_text: {lat}")
else:
    p = append[-1]
    if attrs(p["attributes"]).get("deskhand.outcome") != "ok" or int(p.get("count", "0")) < 1:
        problems.append(f"append_text latency point is not ok/count>=1: {p}")
    if len(p.get("bucketCounts", [])) != len(p.get("explicitBounds", [])) + 1:
        problems.append(f"bucketCounts and explicitBounds do not fit: {p}")
    elif sum(int(c) for c in p["bucketCounts"]) != int(p["count"]):
        problems.append(f"bucketCounts do not sum to count: {p}")

print(f"{len(lines)} export(s) received; {len(metrics)} metric names; resource {resource}")
for name in ("deskhand.actions", "deskhand.reads", "deskhand.sessions.active", "deskhand.action.latency", "deskhand.hub_lock.hold"):
    print(f"  {name}: {'present' if name in metrics else 'absent'}")
if problems:
    print("\n".join("problem: " + p for p in problems))
    sys.exit(1)
print("ok: the collector parsed counters, a gauge and the per-action histogram; no app name or typed text")
