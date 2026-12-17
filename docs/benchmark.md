# Benchmark: deskhand-mcp vs this engine (macOS, one machine)

Reproduce: `cargo build --release -p deskhand-cli`, then
`python3 bench/bench.py --theirs <path to deskhand-mcp's release binary> --ours ./target/release/deskhand`.
Raw numbers from the latest run: [`bench/results.json`](../bench/results.json).

## Method
- Each server runs as its own stdio process (deskhand-mcp's binary directly, not through its broker; `COMPUTER_USE_BACKGROUND_ONLY=1`). Ours runs three ways: `mcp --legacy-names` (the same four tools and arguments as deskhand-mcp), `mcp` (native tools) and `mcp --self-heal` (which is now the default for `mcp`, so the last two rows measure the same thing).
- Read test: `Finder`, read-only, 1 warm-up then 10 timed reads, median.
- Write test: a scratch TextEdit document the script creates and closes without saving; type `bench-text` into its text area, 5 times. The result is checked by AppleScript (`text of document 1`), which is independent of both servers. The frontmost app is compared before and after.
- Stale-id test: read TextEdit, then open a second document (a new window in front), then act with the id from the old read. One scenario, run once per server.
- Bytes are the text the model would read; tokens are roughly bytes / 4. No tokenizer was run.

## Latest run (2026-12-17, after the audit fixes and the read-size work)
Finder had **one window open** this time. That is a heavier state than the first run below (no windows), so read sizes are not comparable between the two runs.

| | deskhand-mcp | engine `--legacy-names` | engine native | native `--self-heal` |
|---|---|---|---|---|
| Start-up to `initialize` (median of 5) | 45 ms | 5 ms | 4 ms | 4 ms |
| Tools advertised | 56 | 4 | 8 | 8 |
| `tools/list` size | 91,006 B | 3,498 B | 5,693 B | 5,693 B |
| Finder read: size | 3,212 B, 74 lines | 3,014 B, 81 lines | 3,671 B, 81 lines | 3,671 B, 81 lines |
| Finder read: median time | 20 ms | 15 ms | 15 ms | 15 ms |
| Verified write, correct (5 runs) | 5/5 | 5/5 | 5/5 | 5/5 |
| Write: median time (read + write) | 319 ms | 61 ms | 57 ms | 65 ms |
| Frontmost app changed | 0 of 5 | 0 of 5 | 0 of 5 | 0 of 5 |
| UI shifted between read and act | wrote nothing; reply said "typed 6 characters" plus a warning that the field's value did not change | refused (`stale_element`) | **wrote into the document that was read** (healed `0.0.0` to `1.0.0`, verified) | same |

The same Finder state read by the build before the audit fixes took about 133 ms and 7.9 KB (the audit's own measurement). Between those and this run: no subprocesses and batched calls (to ~26 ms), then rows folded onto one line and elements scrolled out of view left out (to 15 ms and 3.0 to 3.7 KB).

## First run (before the audit fixes; Finder had no windows open)
| | deskhand-mcp | engine `--legacy-names` | engine native | native `--self-heal` |
|---|---|---|---|---|
| Start-up (median of 5) | 45 ms | 5 ms | 4 ms | 4 ms |
| `tools/list` size | 91,006 B | 3,498 B | 4,197 B | 4,197 B |
| Finder read | 688 B, 16 ms | 1,000 B, 51 ms | 1,214 B, 48 ms | 1,214 B, 50 ms |
| Write: median time | 325 ms | 158 ms | 156 ms | 200 ms |
| UI shifted between read and act | wrote nothing, with a warning | refused | **wrote into the wrong document** | refused |

The first version of the shim wrote into the wrong window here too; the benchmark found that and the ancestor check in `crates/mcp/src/legacy.rs` fixed it.

## What this says
- **Reads:** on this Finder state the compatibility-mode read is now a little smaller (3.0 KB against 3.2 KB) and faster (15 ms against 20 ms) than deskhand-mcp's; the native read is 3.7 KB because it keeps path ids and the `AX` role prefix, which are longer than `eN` ids. This is one app in one state: other apps (web views, big tables) may still differ, and we do not do what they do for dialogs and sheets (list only the dialog's controls) or OCR for apps with an empty tree. What closed the gap: no `ps` or `lsappinfo` subprocesses, one batched Accessibility call per element, not reading closed menus, folding list rows onto one line and leaving out what is scrolled out of view.
- **Writes:** about 5x faster than deskhand-mcp here. Ours sets the value through accessibility and reads it back; theirs sends keystrokes and warns when the value did not change. Both verified, neither moved focus.
- **Schema size is not like for like.** deskhand-mcp advertises 56 tools (about 22K tokens); we advertise 4 or 8 because we do far less (no pointer input, screenshots, browser tabs, key presses or menus). Our own schema grew from 4,197 B to 5,693 B with `set_value`, `query`, `include_menus` and `return_state`.
- **Stale ids:** with self-heal now the default for `mcp` and `daemon`, a shifted UI is handled by re-finding the element (same role, title and ancestors) or refusing, instead of acting on whatever sits at the old id. `--no-self-heal` restores the old behaviour.
- deskhand-mcp did not write to the wrong place. It reported success with a warning and wrote nothing.

## Not measured
- The Munim engine named in PLAN.md. Only deskhand-mcp was run.
- A real tokenizer; real LLM agent runs; the trace-suite success rates.
- Any app other than Finder (reads) and TextEdit (writes); Windows and Linux (their timings are untested here; CI checks only that they still work); browsers.
- p95 latency, concurrent sessions, and other kinds of UI change. The stale-id result is one scenario, run once per build.
- Variation between runs: `engine --legacy-names` write bytes were 1,656 and 2,799 in two earlier runs (the TextEdit tree differed), so treat sizes as approximate.
