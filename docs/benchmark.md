# Benchmark: deskhand-mcp vs this engine (macOS, one machine, one afternoon)

Reproduce: `cargo build --release -p deskhand-cli`, then
`python3 bench/bench.py --theirs <path to deskhand-mcp's release binary> --ours ./target/release/deskhand`.
Raw numbers from the run below: [`bench/results.json`](../bench/results.json).

## Method
- Each server runs as its own stdio process (deskhand-mcp's binary directly, not through its broker; `COMPUTER_USE_BACKGROUND_ONLY=1`). Ours runs three ways: `mcp --legacy-names` (the same four tools and arguments as deskhand-mcp), `mcp` (native tools) and `mcp --self-heal`.
- Read test: `Finder`, read-only, 1 warm-up then 10 timed reads, median. Finder had no windows open.
- Write test: a scratch TextEdit document the script creates and closes without saving; type `bench-text` into its text area, 5 times. The result is checked by AppleScript (`text of document 1`), which is independent of both servers. The frontmost app is compared before and after.
- Stale-id test: read TextEdit, then open a second document (a new window in front), then act with the id from the old read. One scenario, run once per server.
- Bytes are the text the model would read; tokens are roughly bytes / 4. No tokenizer was run.

## Results (macOS, Apple silicon, 2026-12-16)
| | deskhand-mcp | engine `--legacy-names` | engine native | native `--self-heal` |
|---|---|---|---|---|
| Start-up to `initialize` (median of 5) | 45 ms | 5 ms | 4 ms | 4 ms |
| Tools advertised | 56 | 4 | 7 | 7 |
| `tools/list` size | 91,006 B | 3,498 B | 4,197 B | 4,197 B |
| Finder read: size | 688 B, 20 lines | 1,000 B, 36 lines | 1,214 B, 36 lines | 1,214 B, 36 lines |
| Finder read: median time | 16 ms | 51 ms | 48 ms | 50 ms |
| Verified write, correct (5 runs) | 5/5 | 5/5 | 5/5 | 5/5 |
| Write: median time (read + write) | 325 ms | 158 ms | 156 ms | 200 ms |
| Frontmost app changed | 0 of 5 | 0 of 5 | 0 of 5 | 0 of 5 |
| UI shifted between read and act | wrote nothing; reply said "typed 6 characters" plus a warning that the field's value did not change | refused (`stale_element`) | **wrote into the wrong document** | refused (`not_found`) |

## What this says
- **We are not better on reads.** On Finder our read is about 1.5-1.8x larger and about 3x slower than deskhand-mcp's. Closing menus (PR #5) took it from 16.5 KB to about 1 KB; the remaining gap is mostly off-screen filtering, which our nodes cannot do yet (no geometry), and per-read time, which has not been profiled.
- **Schema size is not like for like.** deskhand-mcp advertises 56 tools (about 22K tokens); we advertise 4 or 7 because we do far less (no pointer input, screenshots, browser tabs, and so on). The size difference is the price of the smaller feature set as much as a design advantage.
- **Writes:** both verify and neither moved focus. Ours sets the value through accessibility and reads it back (about 160 ms including the read); theirs sends keystrokes and warns when the value did not change.
- **Stale ids:** this test found a real bug in our compatibility mode (first run: it wrote into the new window). The shim only compared the element's own role and title, and an untitled text area in another window matches. It now also compares each ancestor's role and title (test in `crates/mcp/src/legacy.rs`, fails if the ancestor check is removed). Our native tools still act on whatever is at an id unless `--self-heal` is on: that is the documented behaviour, and this run is the evidence for turning self-heal on by default for agents.
- deskhand-mcp did not write to the wrong place. It reported success with a warning and wrote nothing.

## Not measured
- The Munim engine named in PLAN.md. Only deskhand-mcp was run.
- A real tokenizer; real LLM agent runs; the trace-suite success rates.
- Any app other than Finder (reads) and TextEdit (writes); Windows and Linux; browsers.
- p95 latency, concurrent sessions, and other kinds of UI change. The stale-id result is one scenario, run once.
- Variation between runs: `engine --legacy-names` write bytes were 1,656 in one run and 2,799 in another (the TextEdit tree differed), so treat sizes as approximate.
