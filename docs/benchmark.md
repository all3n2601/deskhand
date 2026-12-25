# Benchmark: deskhand-mcp vs this engine (macOS, one machine)

> The `--compat` and `--legacy-names` modes measured in the older sections were removed in the one-list change; those columns are history.

Reproduce: `cargo build --release -p deskhand-cli`, then
`python3 bench/bench.py --theirs <path to deskhand-mcp's release binary> --ours ./target/release/deskhand`.
Raw numbers from the latest run: [`bench/results.json`](../bench/results.json).

## Newer: 21 and 22 December 2026, against Munim 0.20.1
Everything below the first table was measured against Munim **0.18.0**, the release current when the harness was written. Munim is now at 0.20.1 (60 tools). The only figures re-measured against it are the ones that touch no app, on one Apple silicon MacBook (the signed macOS binary, checksum verified; 7 starts per server, `tools/list` as compact JSON). deskhand's column was re-taken on 22 December 2026 on the one-tool-list branch (release build, plain `deskhand mcp`, 60 tools); Munim's is the 21 December measurement.

| | deskhand | Munim 0.20.1 |
|---|---|---|
| Tools | 60 | 60 |
| `tools/list` size | 50,799 B | 106,668 B |
| Start to `initialize` (median) | 5.4 ms (min 4.9) | 136 ms |

On 21 December, before the one-tool-list change, deskhand native was 55 tools, 46,639 B and 4.2 ms, and `--compat` was 56 tools, 70,854 B and 3.9 ms. `--compat` and `--legacy-names` have since been removed (see [migrating-from-deskhand-mcp.md](migrating-from-deskhand-mcp.md)); every `--compat` and `--legacy-names` column or row further down is kept as history of what was measured then, not as a current mode. The five tools that used to exist only under `--compat` are now in the one list, which is why it grew by 4,160 B (5 tools added, plus the folded arguments).

Read and write timings were **not** re-run against 0.20.1, and Munim's own README reports faster reads for 0.20.0 than we measured for 0.18.0, so the read and write rows below are history, not a current comparison. The 21 December live task check (24 tasks on TextEdit and Calculator scored by an outside oracle: the new engine 17 passes, the old Swift server 15, no focus change for either; not run against Munim) was taken on the previous build. Full account: [vs-munim.md](vs-munim.md).

## Method
- Each server runs as its own stdio process (deskhand-mcp's binary directly, not through its broker; `COMPUTER_USE_BACKGROUND_ONLY=1`). Ours ran three ways at the time: `mcp --legacy-names` (the same four tools and arguments as deskhand-mcp; the mode has since been removed), `mcp` (native tools) and `mcp --self-heal` (which is now the default for `mcp`, so the last two rows measure the same thing). `bench/bench.py` and `bench/bench2.py` now measure plain `mcp`.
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
- **Reads:** on this Finder state the compatibility-mode read is now a little smaller (3.0 KB against 3.2 KB) and faster (15 ms against 20 ms) than deskhand-mcp's; the native read is 3.7 KB because it keeps path ids and the `AX` role prefix, which are longer than `eN` ids. This is one app in one state: other apps (web views, big tables) may still differ, and we do not do what they do for dialogs and sheets (list only the dialog's controls) or OCR for apps with an empty tree (it exists now on macOS, R2.6, after this measurement). What closed the gap: no `ps` or `lsappinfo` subprocesses, one batched Accessibility call per element, not reading closed menus, folding list rows onto one line and leaving out what is scrolled out of view.
- **Writes:** about 5x faster than deskhand-mcp here. Ours sets the value through accessibility and reads it back; theirs sends keystrokes and warns when the value did not change. Both verified, neither moved focus.
- **Schema size is not like for like.** deskhand-mcp advertises 56 tools (about 22K tokens); we advertise 4 or 8 because we do far less (no pointer input, screenshots, browser tabs, key presses or menus). Our own schema grew from 4,197 B to 5,693 B with `set_value`, `query`, `include_menus` and `return_state`; with 38 tools it reached 45,201 B and was cut back to 31,109 B (see below).
- **Stale ids:** with self-heal now the default for `mcp` and `daemon`, a shifted UI is handled by re-finding the element (same role, title and ancestors) or refusing, instead of acting on whatever sits at the old id. `--no-self-heal` restores the old behaviour.
- deskhand-mcp did not write to the wrong place. It reported success with a warning and wrote nothing.

## Against Munim Computer Use 0.18.0, in his method (2026-12-17)
Run with `python3 bench/bench2.py --munim <binary> --mcp <deskhand-mcp binary> --ours ./target/release/deskhand` (raw numbers of the latest run: [`bench/results2.json`](../bench/results2.json)).

> **Correction.** An earlier version of this section (PR #20) reported that we lost badly on large folders and printed more text. That run was **wrong**: my script's cleanup failed silently (Finder's `close` rejects "every window whose ...", and the helper swallowed the error), so each run left its windows open and Finder accumulated seven extra windows, which we read and Munim did not. The script now closes windows one at a time, reports errors, and prints the Finder window count before and after (1 and 1 in the runs below). What survives the correction: the time cost of reading every row of a long list was real (below), and the fix for it is in the table. What does not: the claim that we print more than he does.

**Method.** Munim's own: a folder of N empty files is opened in Finder (without activating it), one at a time; every server stays running (warm); each pass calls every server once in a freshly shuffled order; the first pass is dropped and the median and worst of the next 12 are reported; the load average is logged (about 4, so the machine was busy, not quiet). Munim's binary is his signed and notarized 0.18.0 release (checksum matched `SHA256SUMS.txt`, valid Developer ID, accepted by Gatekeeper). **Every server, ours included, ran under the macOS sandbox with network access denied.** Finder also had one other window of the user's open, which every server reads.

| | Munim 0.18.0 | deskhand-mcp | ours, before the fix (legacy / native) | **ours now (legacy / native)** |
|---|---|---|---|---|
| Tools / `tools/list` size | 42 / 75,135 B | 56 / 91,006 B | 4 / 3,498 B, 8 / 5,749 B | same |
| Start-up to `initialize` | 167-252 ms | 59-67 ms | native 8-11 ms; legacy 11-124 ms (noisy) | same |
| Finder 100 files: median (worst) | 37 ms (45) | 41 ms (47) | 34 / 33 ms | **27 / 27 ms** (31 / 35) |
| Finder 1,000 files | 38 ms (41) | 42 ms (47) | 87 / 85 ms | **29 / 29 ms** (37 / 33) |
| Finder 5,000 files | 46 ms (50) | 49 ms (64) | 326 / 327 ms | **37 / 37 ms** (44 / 40) |
| Size read, any N | 6,661-6,666 B, 143 lines | 6,661-6,666 B, 143 lines | 5,817-5,821 B, 140 lines / 7,226-7,234 B | same |
| TextEdit write, read + verified write (12/12 correct for all) | 102 ms | 311 ms | 41 / 42 ms | **43 / 42 ms** |

**What this says.**
- **Reads are now faster than Munim's at every size tried (about 26% faster at 100 files, 25% at 1,000, 19% at 5,000)** and flat as the folder grows, and our compatibility-mode output is 13% smaller than his (our native read keeps path ids and `AX` prefixes, so it is 8% larger).
- **The fix** (R2.11): for a long list or table, ask for its visible rows and header (`AXVisibleRows`, `AXHeader`) and read only those, mapping each back to its real child index so ids do not change. Before it we read every row of every list (up to the 2,000-node budget) and dropped the off-screen ones afterwards, which is why 5,000 files cost 326 ms.
- **We win** start-up (native 8-11 ms against 167-252), writes (about 2.4x faster than Munim, 7x faster than deskhand-mcp), and tool-schema size (with the caveat that we offer far fewer tools).
- Munim's and deskhand-mcp's outputs are byte-identical here, which fits the second being a fork of the first.

**Not measured:** 20,000 files, anything but Finder and TextEdit, a real tokenizer, task success, a quiet machine. One machine, one afternoon.

## Against Munim Computer Use 0.18.0 again, after the feature work (2026-12-18)
Same method as above (`bench/bench2.py`, his folder-of-N-files method, warm servers, shuffled order, median of 12), same Munim release, run on the current `main` with its 42 native tools. The machine was busy with the person's own apps: load average 9.4 before and 7.4 after (it was about 4 in the first run), so every number carries more noise than before and the margins matter more than the digits. Raw numbers: `bench/results3.json`.

| | Munim 0.18.0 | engine, native tools | engine, `--legacy-names` |
|---|---|---|---|
| tools / `tools/list` bytes | 42 / 75,135 | **42 / 34,870** | 4 / 3,612 |
| start-up | 429 ms | **12 ms** | 144 ms |
| Finder, 100 files | 31.1 ms | **22.6 ms** | 23.8 ms |
| Finder, 1,000 files | 29.5 ms | **22.8 ms** | 23.1 ms |
| Finder, 5,000 files | 36.4 ms | **30.9 ms** | 30.6 ms |
| read output, bytes (one Finder window) | **4,624** | 5,290 | 4,247 |
| TextEdit write, median | 44.2 ms, **6 of 12 landed** | **44.0 ms, 12 of 12 verified** | 47.4 ms, 12 of 12 |

Read plainly:
- With the same number of tools, ours advertises **54% fewer bytes** (34.9 KB against 75.1 KB; the trim in the section below took it from 45 KB). Ours is not the smallest in every row: `--legacy-names` is tiny because it offers four tools.
- Reads are 15% to 26% faster at every size. Start-up is 35 times faster.
- Writes are now level on time (his was 102 ms in the first run; this run's 44 ms is also an effect of the busy machine, so do not read the earlier figure as a regression of his). The difference is correctness: in this run his `type_text` into a background TextEdit reached the document in 6 of 12 passes, ours in 12 of 12 with read-back. I have not found out why his missed; it may be his background-input path on this machine.
- **Where we lose:** one Finder window reads as 5.3 KB in the native format against his 4.6 KB (14% more). The extra is the version line, the hint line and the `AX` role prefixes. The compatibility format is 8% smaller than his. Shortening the native format is possible (R2.9 short refs and no `AX` prefix) and is not done.
- Not measured: task success with a model in the loop, other apps, Linux and Windows timings.

## Against Munim Computer Use 0.18.0, third run, after the shorter read format (2026-12-18, evening)
Same method and harness (`bench/bench2.py`, warm servers, shuffled order, median of 12), same Munim release, current `main` (44 native tools), one real Finder window open, nothing else of the person's in the way. Load average 4.6 before and 3.5 after. Raw numbers: `bench/results4.json`. The Swift `deskhand-mcp` binary was not available on this machine, so the harness's third column ran our own `--legacy-names` mode through a wrapper and is not a `deskhand-mcp` number; it is left out of the table.

| | Munim 0.18.0 | engine, native tools |
|---|---|---|
| tools / `tools/list` bytes | 42 / 75,135 | **44 / 36,497** |
| start-up | 419 ms | **10 ms** |
| Finder, one window, 100 / 1,000 / 5,000 files: median ms | 27.6 / 28.5 / 35.5 | **20.6 / 22.1 / 28.8** |
| Finder read, bytes | 4,624 to 4,629 | **3,754 to 3,762** (19% smaller) |
| Finder read, lines | 91 | 89 |
| TextEdit write | 2.5 ms, **5 of 12 landed** | 44.9 ms, **12 of 12 verified** |

What changed since the second run: the one row we lost, native read size (5,290 B against his 4,624 B), is now a win by 19% on a real Finder window; the fixture estimate in the previous section (3,862 B) was within 3% of the real figure. Reads are 25% faster at 100 files and 19% faster at 5,000. Munim's TextEdit write is fast because most of his writes did not land (5 of 12), which is the same pattern as in the second run; ours verifies every write by reading it back, and the 45 ms is that read-back. Not measured: task success, a real tokenizer, apps other than Finder and TextEdit.

## Shorter native read (R2.9, 2026-12-18)
The native read lost one row above: 5,290 bytes for one Finder window against Munim's 4,624 (14% more). R2.9 changes how `read_tree` (and the state `return_state` appends, deltas included) is written, with the same information:

| | before | after |
|---|---|---|
| element name | position, `[0.4.2.0.12]` | `e12`, a session alias for the position (positions still work everywhere) |
| role | `AXButton` | `Button` (`role` arguments take either) |
| indent | two spaces per level | one |
| closed menu | its own line, `[1.0.0] AXMenu (+12 hidden)` | `(+12 hidden)` on its menu bar item |
| cells of a folded row | `, ` | `,` |

**What was measured, and what was not.** I could not read a real Finder window here, so the number below is from a fixture of the same shape (`crates/mcp/tests/finder_read.rs`: one window, a sidebar, 22 file rows, a path bar, the menu bar and menu extras). It was fitted so the old format printed 5,253 bytes in 95 lines natively and 4,286 in 94 in the compatibility form, within 1% of the two real figures (5,290 and 4,247), which makes the ratio between formats on it a fair estimate and nothing more. **The real number still has to be taken with `bench/bench2.py` on a Mac.**

| Finder-shaped fixture | bytes |
|---|---|
| Munim 0.18.0, one real Finder window (`bench/results3.json`) | 4,624 |
| ours native, before R2.9 | 5,253 |
| **ours native, after R2.9** | **3,862** (26% smaller than before, 16% under Munim's real figure) |
| ours `--legacy-names`, unchanged | 4,286 |

The guard in `finder_read.rs` fails when the fixture read is more than 4,161 bytes (10% under Munim's 4,624), more than 3% over today's 3,862, or less than 18% under the old format; the fixed-tree guard in `size_guards.rs` went from 2,245 to 1,710 bytes. Every printed name is checked to resolve back to the node, role, title and value it was printed for.

## Tool-list size after the trim (2026-12-17)
Every session pays for `tools/list` in tokens, so it was cut by 31% with no tool, argument, type, enum or required list removed. Measured as the benchmark does (`json.dumps(tools, separators=(",", ":"))` over the `tools` array, UTF-8 bytes; tokens are about bytes / 4, no tokenizer was run), from the committed snapshot `crates/mcp/tests/snapshots/tools.native.json`, which a test keeps equal to the real list:

| | Munim 0.18.0 | deskhand-mcp | ours, before the trim | **ours now** |
|---|---|---|---|---|
| Tools | 42 | 56 | 38 | 38 |
| `tools/list` size | 75,135 B | 91,006 B | 45,201 B (about 11,300 tokens) | **31,109 B (about 7,800 tokens)** |

How: the arguments every acting tool repeats (`return_state`, `state_mode`, `settle_ms`, `expect`, `dry_run`, `app`, `id`) are written once, in a few words, in `crates/mcp/src/schema.rs`, and explained once in the server instructions and in [tools.md](tools.md); each description keeps what a model needs to choose and call the tool, and every refusal and safety sentence. Honest accounting: the instructions are sent once per session and grew from 573 B to 1,951 B, so a session saves about 12.7 KB net, not 14.1 KB. Our `read_tree` of the fixed fixture in `size_guards.rs` is unchanged at 2,255 B in 58 lines (a `version N` line, and a `-- hint:` on the root line only for apps with a known quirk). Munim's and deskhand-mcp's figures are from the runs above and were not re-measured. The tool list is not like for like with theirs: tools differ.

## Cached vs uncached tree reads on Linux and Windows (R5.3, R2.11): CI-hosted runner, 23 December 2026
**CI-hosted runner, not a desktop**: GitHub's `ubuntu-latest` (Ubuntu 24.04, 4 vCPUs, Xvfb) and `windows-latest` (Windows Server 2022, 4 vCPUs). Shared, virtualised machines, so read the ratios, not the milliseconds: the same build measured 2.21x to 2.92x on Windows in different runs.
- **Nothing here ran on a real desktop.** The desktop checks are in [manual-tests.md](manual-tests.md) and have not been run yet.
- **Not covered:** cached-vs-uncached timing on any Windows list other than the WinForms `ListView`, WPF `ListBox` and WinUI `ListView` fixtures (WPF's `DataGrid` and the WinUI table are left out of the timed runs, `TABLE_ROWS=0`).
- **Not checked by any gate:** a window with many on-screen controls outside a list.

Reproduce: `bench/cache_bench.py`, run by the `linux-atspi-toolkits`, `windows-uia` and `windows-uia-toolkits` jobs (`ci/linux-atspi-toolkits.sh`, `ci/windows-uia-test.ps1`, `ci/windows-uia-toolkits.ps1`), which upload `cache-bench-*.json` / `.md` as the `cache-bench-linux-<toolkit>` (one per matrix leg), `cache-bench-windows` and `cache-bench-windows-toolkits` artifacts. For each list size it starts the fixture with that many rows, keeps two warm `deskhand mcp` servers (one plain, one with `DESKHAND_NO_CACHE=1`), drops a warm-up read and times 5 shuffled `read_tree` reads on each. The tables give the median wall time of one `read_tree` call (worst in brackets) and `Metrics.platform_calls` for it. "Match" is the cached and uncached outputs compared byte for byte; every size of every toolkit matched.

**Windows, WinForms `ListView` (`ci/windows/list_fixture.cs`), run 51440360212 (run 51447281634, on a slower runner, in brackets):**

| Rows | Cached ms | Uncached ms | Speedup | Cached calls | Uncached calls |
|---:|---:|---:|---:|---:|---:|
| 100 | 141.8 (223.0) | 360.3 (506.5) | 2.54x (2.27x) | 32 | 633 |
| 300 | 237.4 (412.7) | 637.9 (923.7) | 2.69x (2.24x) | 32 | 1,033 |
| 1,000 | 570.2 (1,065.9) | 1,622.7 (2,356.3) | 2.85x (2.21x) | 32 | 2,433 |
| 5,000 | 2,486.4 (4,805.4) | 7,261.5 (10,628.6) | 2.92x (2.21x) | 32 | 10,433 |

The first cached read measured (run 51411479407) was 0.44x to 0.60x of uncached. A leaf's empty cached-children answer was taken for a failure, so every read paid for the `CacheRequest` and then for the per-node walk. With that fixed, one `Subtree` request was still only 1.68x at 100 rows and 0.91x at 5,000. The cost was the provider's work on each element it visited, about 0.4 to 0.5 ms each whatever properties were asked for. On the 1,000-row list (3,016 control-view elements, the `cache_request_variants` diagnostic) it took 1,630 ms with 9 properties, 1,086 ms with 2 properties and no element references, and 970 ms for the per-node walk, which never goes below an off-screen row. The read now makes one `BuildUpdatedCache` call per on-screen element that can have children, and that call fetches the properties of all of that element's children. A small control (a row, a button, a header) gets one `Subtree` request instead. Nothing below an off-screen element is fetched, except a header, which the read keeps.

**The call count is not constant in general.** It is one call per on-screen element that is not inside a small control. That is 32 for this fixture at every list length, but a toolbar of 30 buttons in a pane costs about 30 calls, and a form of many panes and groups costs one per pane and group. Those reads are still far fewer round trips than the per-node walk, which makes 2 to 3 calls per element. Only the `ListView` fixture is gated.

Gates (`ci/windows-uia-test.ps1`):
- cached at least 1.6x faster from 300 rows and 1.35x below (the measured lowest on CI is 2.21x; the subtree request this replaced measured 0.44x to 0.91x; on a real Windows 11 desktop, #185, the 100-row read measured 1.48x to 1.63x in five runs, so 1.6x at every size failed there four runs in five);
- at most 40 calls;
- calls growing at most 1.2x from 300 to 5,000 rows.

**Windows, WPF `ListBox` and WinUI 3 `ListView` (`ci/windows-uia-toolkits/`, list only), run 51732776239:**

| Toolkit | Rows | Cached ms | Uncached ms | Speedup | Cached calls | Uncached calls |
|---|---:|---:|---:|---:|---:|---:|
| WPF (.NET 8) | 100 | 98.9 | 162.5 | 1.64x | 23 | 206 |
| | 300 | 110.7 | 157.4 | 1.42x | 23 | 206 |
| | 1,000 | 111.4 | 154.5 | 1.39x | 23 | 206 |
| | 5,000 | 110.8 | 151.8 | 1.37x | 23 | 206 |
| WinUI 3 (Windows App SDK 1.6) | 100 | 50.1 | 83.2 | 1.66x | 21 | 180 |
| | 300 | 49.8 | 82.8 | 1.66x | 21 | 180 |
| | 1,000 | 50.0 | 83.4 | 1.67x | 21 | 180 |
| | 5,000 | 50.1 | 83.4 | 1.67x | 21 | 180 |

Both lists virtualize: only the rows near the view exist for UI Automation, so a read costs the same at every length, cached or not, and the cache saves about 9 of every 10 calls. The speedup is smaller than WinForms' because there are few elements to save calls on. Gates (`ci/windows-uia-toolkits.ps1`): cached at least 1.15x faster (the lowest measured is 1.37x), at most 40 calls, calls growing at most 1.2x from 300 to 5,000 rows, and cached and uncached output identical. One run, CI-hosted runner only.

A read that reaches 20,000 on-screen elements, or 200,000 in all, is cut there and counts what it left out. It no longer abandons the cache and starts the per-node walk over.

**Linux, four toolkits (`ci/linux/toolkits/`), list only (`TABLE_ROWS=0`):**

| Toolkit | Rows | Cached ms | Uncached ms | Speedup | Cached calls | Uncached calls |
|---|---:|---:|---:|---:|---:|---:|
| GTK3 (run 51440360212) | 100 | 107.9 | 109.5 | 1.02x | 337 | 336 |
| | 1,000 | 698.5 | 708.0 | 1.01x | 2,137 | 2,136 |
| | 5,000 | 4,988.9 | 5,012.1 | 1.00x | 10,137 | 10,136 |
| Qt 6 (run 51440360212) | 100 | 104.2 | 102.5 | 0.98x | 284 | 283 |
| | 1,000 | 728.8 | 724.7 | 0.99x | 2,084 | 2,083 |
| | 5,000 | 3,496.3 | 3,498.0 | 1.00x | 10,084 | 10,083 |
| Electron 33 (run 51440360212) | 100 | 131.5 | 125.4 | 0.95x | 389 | 388 |
| | 1,000 | 686.2 | 701.3 | 1.02x | 2,189 | 2,188 |
| | 5,000 | 3,647.3 | 3,677.9 | 1.01x | 10,189 | 10,188 |
| GTK4 (run 51444056957; run 51447281634 in brackets) | 100 | 48.3 (62.5) | 128.1 (171.7) | 2.65x (2.75x) | 139 | 456 |
| | 1,000 | 437.7 (513.9) | 876.2 (1,169.3) | 2.00x (2.28x) | 1,039 | 3,156 |
| | 5,000 | 4,252.9 (4,333.1) | 4,094.0 (5,521.3) | 0.96x (1.27x) | 5,039 | 15,156 |

On Linux the cache is mostly not there to use. On the CI image GTK3 and Electron (both through atk-bridge) have no `org.a11y.atspi.Cache.GetItems`. Qt 6 answers with the legacy `a((so)(so)(so)a(so)assusau)` signature, which is refused. Only GTK4 answers, so only GTK4 is faster cached: its cache holds states and roles, so a row costs 1 call instead of 3. Everywhere else the cached read is the per-node read plus one failed call, which is what the "Cached calls" column shows. Calls therefore grow with rows on Linux: the state and role of every row decide what is showing, about 2 calls a row plus the rest of the window. The gate is a fixed per-row cost (2.1 a row, 1.1 on GTK4, plus 250), not a sub-linear ratio: it catches one more call a row creeping in. Two fixes came out of these runs:
- GTK4's `GetRoleName` gives GTK's own names, so the per-node read showed its text fields as groups while the cache said text. The bus now reads the numeric role first, as libatspi does.
- GTK4's one `GetItems` call for a 5,000-row list (5,026 items) takes 3 to 3.7 s on CI, and every bus call had a 3 s limit. In some runs it timed out, and the read then paid for the per-node walk as well (0.60x, runs 51440360212 and 51442273821). `GetItems` now has its own connection with a 10 s limit. Even when it answers, GTK4's cache at 5,000 rows swings between runs (0.96x to 1.27x of uncached), because its answer grows faster than the list. So GTK4's wall-time gates stop at 1,000 rows, while its call-count gate holds at every size.

GTK's own cost per object grows with the list for both paths (GTK3 1,000 to 5,000 rows: 7.1x cached, 7.2x uncached, for 5x the rows). So the wall-scaling gate compares the cached growth with the uncached growth on the same app.

## Not measured
- The Munim engine named in PLAN.md. Only deskhand-mcp was run.
- A real tokenizer; real LLM agent runs; the trace-suite success rates.
- Any app other than Finder (reads) and TextEdit (writes); Windows and Linux beyond the CI-hosted cached-read benchmark above (no desktop run); browsers.
- p95 latency, concurrent sessions, and other kinds of UI change. The stale-id result is one scenario, run once per build.
- Variation between runs: `engine --legacy-names` write bytes were 1,656 and 2,799 in two earlier runs (the TextEdit tree differed), so treat sizes as approximate.
