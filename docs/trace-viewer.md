# Trace and audit viewer

Use a single offline HTML file to skim an agent run or read the audit log without replaying it against a live app. To see a replay next to the original, `deskhand replay <trace> --html out.html` writes this page with the replay's verdict and each step's outcome laid over the recorded steps ([replay.md](replay.md)).

## Record a trace

Traces are JSONL. The first line is a header; each later line is one `tree` or `act` call and its result.

```sh
# from the eval suite (fake backend, safe to share after viewing)
cargo build
./target/debug/deskhand eval --traces /tmp/traces

# or any workflow / tool that writes deskhand-trace v1 JSONL
```

## Build the viewer

```sh
./target/debug/deskhand view /tmp/traces/fix@task.jsonl
# writes fix@task.html beside the input name (override with --out report.html)
open fix@task.html   # macOS; any browser via file:// is fine — no network
```

Audit logs work the same way (hash-chain status is computed when the HTML is generated):

```sh
./target/debug/deskhand view ~/Library/Application\ Support/deskhand/audit.jsonl --out /tmp/audit.html
```

### Options

- **`--out <path>`** — output file (default: input basename + `.html`).
- **`--include-text`** — keep typed text and element values in the embedded data (default: redact with length placeholders). A warning is printed because the HTML may contain secrets from the recording.

The page includes a step timeline, filters, search, per-step trees rendered like `deskhand tree` (`Node::render_view`), line diffs against the previous read of the same app, and before/after fields on outcomes when present. Trees are capped at 400 lines per step with a note when truncated.