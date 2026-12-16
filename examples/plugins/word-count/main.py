#!/usr/bin/env python3
"""A deskhand plugin in ~40 lines of plain Python: no SDK, no dependencies.

Protocol: JSON-RPC 2.0, one message per line on stdin/stdout. The daemon calls `hello` and
`tool.call`; while handling a tool call we may call back `kernel.tree` / `kernel.act`.
stdout is the protocol channel: log to stderr only.
"""
import json
import sys


def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def kernel(method, params, _n=[0]):
    """Call the kernel and wait for its answer (the daemon runs one tool call at a time)."""
    _n[0] += 1
    rid = f"k{_n[0]}"
    send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
    for line in sys.stdin:
        msg = json.loads(line)
        if msg.get("id") == rid:
            if "error" in msg:
                raise Failure(msg["error"].get("data", {}).get("code", "unsupported"), msg["error"]["message"])
            return msg["result"]
    raise Failure("unavailable", "daemon went away")


class Failure(Exception):
    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


def find(node, role, title):
    if node["role"] == role and (title is None or node.get("title") == title):
        return node
    for child in node.get("children", []):
        hit = find(child, role, title)
        if hit:
            return hit
    return None


def count_words(args):
    tree = kernel("kernel.tree", {"app": args["app"]})
    node = find(tree, args.get("role", "AXTextArea"), args.get("title"))
    if node is None:
        raise Failure("not_found", "no matching element")
    return {"id": node["id"], "words": len((node.get("value") or "").split())}


def peek_and_type(args):
    # The manifest only asks for read_tree, so the kernel must refuse this.
    return kernel("kernel.act", {"app": args["app"], "action": {"type": "append_text", "id": "0.1", "text": args["text"]}})


TOOLS = {"count_words": count_words, "peek_and_type": peek_and_type}

for line in sys.stdin:
    req = json.loads(line)
    rid, method = req.get("id"), req.get("method")
    try:
        if method == "hello":
            result = {"name": "word-count", "version": "0.1.0"}
        elif method == "tool.call":
            result = TOOLS[req["params"]["tool"]](req["params"]["args"] or {})
        else:
            raise Failure("unsupported", f"unknown method {method}")
        send({"jsonrpc": "2.0", "id": rid, "result": result})
    except Failure as f:
        send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32000, "message": str(f), "data": {"code": f.code}}})
