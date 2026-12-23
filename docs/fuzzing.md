# Fuzzing and Parser Property Tests (R4.7)

Every parser that reads untrusted input (sockets, stdio, native messaging, policy files, recipes/schedules/triggers, and the audit log) is covered in two layers:

1. **Deterministic property and seed-corpus tests** inside `cargo test` (blocking on macOS, Linux, and Windows in CI, zero extra dependencies, `Cargo.lock` unchanged).
2. **libFuzzer targets** via `cargo-fuzz` in the standalone [`fuzz/`](../fuzz) crate (excluded from the default root workspace build so `cargo build --workspace --locked` stays unchanged).

## Targets

| Target | Crate / Parser | Corpus directory | Deterministic test file |
|---|---|---|---|
| `rpc_line` | `deskhand-rpc`: `read_bounded_line`, `handle_line` (pre-session and open session), `wire_action` round-trip | `fuzz/corpus/rpc_line/` | `crates/rpc/tests/fuzz_props.rs` |
| `mcp_jsonrpc` | `deskhand-mcp`: `serve_stdio`, `handle`, `check_steps`, tool-argument parsing (via non-sleeping `FastBackend`) | `fuzz/corpus/mcp_jsonrpc/` | `crates/mcp/tests/fuzz_props.rs` |
| `bridge_line` | `deskhand-browser`: auth/hello line framing, `BridgeAuth::judge_line`, `parse_hello_line`, `parse_message_line`, `pagetext::clean_bounded` | `fuzz/corpus/bridge_line/` | `crates/browser/tests/fuzz_props.rs` |
| `native_host_frame` | `deskhand-browser`: `host::read_frame`, `host::write_frame`, `host::read_daemon_line` | `fuzz/corpus/native_host_frame/` | `crates/browser/tests/fuzz_props.rs` |
| `policy_file` | `deskhand-core`: `PolicyFile::parse`, `Policy::allows_names`, `sites::host_of`, `sites::origin_of`, `sites::normalize_site_entry` | `fuzz/corpus/policy_file/` | `crates/core/tests/fuzz_props.rs` |
| `recipe_toml` | `deskhand-recipes`: `Recipe::parse`, `Recipe::expand`, `Recipe::render`, `Schedule::parse`, `Trigger::parse`, `parse_duration` | `fuzz/corpus/recipe_toml/` | `crates/recipes/tests/fuzz_props.rs` |
| `audit_log` | `deskhand-rpc`: `scan_audit_bytes` (hash-chain verification, `AUDIT_MAX_RECORD_LINE`), `cut_torn_tail_bytes` | `fuzz/corpus/audit_log/` | `crates/rpc/tests/fuzz_props.rs` |

## Properties Checked

Every parser enforces:
- **Never panics** on arbitrary bytes, invalid UTF-8, deeply nested JSON/TOML, control/bidi characters, duplicate keys, or extreme integers.
- **Never allocates unbounded memory for a bounded input**: line readers use `deskhand_rpc::read_bounded_line` (`take(max + 1)`), `host::read_frame` allocates incrementally as bytes arrive instead of reserving a declared 16 MiB length up front, `pagetext::clean_bounded` rejects oversized raw input before cleaning, and `filelog` scans lines with `AUDIT_MAX_RECORD_LINE` and reads only the tail in `predecessor()` / `cut_torn_tail()`.
- **Round-trips where expected**: native-messaging frames (`write_frame` ↔ `read_frame`), RPC actions (`wire_action` ↔ `WireAction`), hash-chained audit logs (`AuditRecord` JSONL → `scan_audit_bytes`), valid `PolicyFile` JSON configs, and built-in recipes (`Recipe::parse` → `render`).
- **Rejects oversize inputs with a typed error**: `LineError::Oversize`, `io::ErrorKind::InvalidData`, JSON-RPC `-32600`, `BridgeLineError::Oversize`, `PolicyFile::parse` error, `Recipe::parse` / `Schedule::parse` / `Trigger::parse` error, and `scan_audit_bytes` error.

## Running Locally

### Deterministic property and corpus tests (stable Rust, no nightly needed)

```sh
cargo test -p deskhand-core -p deskhand-rpc -p deskhand-mcp -p deskhand-browser -p deskhand-recipes --test fuzz_props --locked
```

Each test replays every file in `fuzz/corpus/<target>/`, then runs hundreds of deterministic seeded cases (using a fixed SplitMix64 seed so failures are reproducible).

### libFuzzer (requires nightly Rust and `cargo-fuzz`)

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz

cd fuzz
cargo +nightly fuzz run rpc_line corpus/rpc_line -- -max_total_time=60
```

Replace `rpc_line` with any target from the table above. To reproduce a saved crash artifact:

```sh
cd fuzz
cargo +nightly fuzz run <target> artifacts/<target>/crash-<hash>
```

Keep local fuzz runs bounded on shared machines (for example `-max_total_time=30` per target). Note that `mcp_jsonrpc` uses a non-sleeping `FastBackend` wrapper that clamps wait durations (`timeout_seconds`, `wait_timeout_ms`, `wait_for_window_ms`, `settle_ms`, `quiet_ms`) and returns immediately from `watch` so libFuzzer exercises every tool's argument parser at high throughput without sleeping.

## Adding a New Fuzz Target

1. Expose a small pure entry point on the crate if the parser currently requires a socket or filesystem handle (for example `scan_audit_bytes` or `parse_hello_line`).
2. Add `fuzz/fuzz_targets/<name>.rs` using `libfuzzer_sys::fuzz_target!`.
3. Register a `[[bin]]` section in `fuzz/Cargo.toml` with `test = false`, `doc = false`, `bench = false`.
4. Add a handful of small seed files under `fuzz/corpus/<name>/` (valid, boundary, malformed, and invalid UTF-8 inputs).
5. Add seed replay + deterministic property tests in the owning crate's `tests/fuzz_props.rs`.
6. Add `<name>` to the `for target in ...` loop in the `fuzz` job of `.github/workflows/ci.yml`.
7. Update the target table in this file.

## Corpus Policy

- Commit only **small, curated seeds and minimised regression inputs** (typically under a few KB each, no large generated corpora or crash dumps full of noise).
- Whenever libFuzzer finds a crash, hang, or unbounded allocation:
  1. Fix the parser bug.
  2. Add a focused regression test in the owning crate's tests (and mutation-check it: revert the fix and confirm the test fails).
  3. Minimise the crashing input (`cargo +nightly fuzz tmin <target> <crash-file>`) and commit it to `fuzz/corpus/<target>/` so `cargo test` replays it forever on all three OSes.
- Never commit secrets, personal data, or host paths in corpus files.

## CI Behavior

- **Blocking (all OSes):** The `test` job runs `cargo test --workspace --locked`, which executes every `tests/fuzz_props.rs` suite (seed replay + deterministic property fuzzing + oversize/B5/B9 regression tests).
- **Non-blocking (Linux):** The `fuzz` job installs nightly only in that job, runs each libFuzzer target for 60 s (`FUZZ_SECONDS`), reports any failure as a GitHub Actions warning annotation, and uploads `fuzz/corpus` and `fuzz/artifacts` as the `fuzz-corpus-and-artifacts` artifact for 14 days. Once the job stays clean over time, remove `continue-on-error: true` to make it blocking.
