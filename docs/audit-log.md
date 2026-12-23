# The audit log

The daemon writes one JSON line per event to `audit.jsonl` (see `deskhand audit --help` for where). The text typed into an app is never written, only its length.

## Hash chain
Every record carries `prev`, the SHA-256 (hex) of the previous record's line exactly as written, without the newline. The first record carries 64 zeros. Editing, removing, inserting or reordering a record changes a hash, so the record after it no longer matches.

- **At open** the daemon reads the active file and the end of the newest previous file. Unreadable lines or a gap in `seq` still stop it (a damaged log is never extended). A broken chain does **not** stop it: the first broken link is printed on stderr, shown by `doctor` as `[FAIL] audit chain: ...`, and `metrics` reports `audit_chain_broken: true`. New records keep chaining from the last line as it is, so the same first break is reported until someone looks at it.
- **Logs from before the chain** (records without `prev`) are accepted as a legacy prefix. The first new record chains to the last legacy line, so the legacy tail is covered; a record without `prev` after a hashed one is a break.
- **`deskhand audit --verify`** checks every file (rotated ones too), follows the chain across rotations and exits 1 on a break. It prints the head hash.

What it does not do: someone who rewrites the whole file and every hash after the change, or cuts records off the end, leaves a chain that checks out. Keep the head hash from `audit --verify` somewhere the log's writer cannot reach (another machine, a ticket) and compare it later.

## Long values
A record is one line, and the reader refuses a line over 4 MiB. Callers control some text (`app`, `detail`, the session name: an RPC request may be 1 MiB), so the writer cuts every text field to 8 KiB and ends a cut value with `...[truncated N bytes]`. The cut is made before the record is hashed, so the chain stays valid; the action itself is not affected. A record that still could not be written fails the append, and an action whose intent record cannot be written does not run.

## Batches (`run_steps`)
A `run_steps` batch (R3.4) is bracketed by two records in the session's own line of events: `batch.begin` (detail `steps=N rollback=true|false`) and `batch.end` (detail `ran=K of N rollback=... failed_at=S rolled_back=1,2 not_rolled_back=3`, the last three only when they apply, and `cut_short=true` when the batch had no end of its own: another began first). Between them are the ordinary per-step records (`act`, the intent lines and, with `rollback`, the `act undo` of each step put back). Step numbers and counts only, never a value or a text. They are written through the same sink as every record, so the hash chain covers them and `deskhand audit --verify` checks them like any other. If the log cannot record `batch.begin`, the batch is simply not marked (no segment, no `batch.end`); its steps still run and still fail closed one by one. `batch.end` is written after the fact, like the result of an action. An older daemon that does not know the two methods just writes no brackets.

## Rotation
`--audit-max-bytes N` (default 10485760; 0 = never) and `--audit-keep N` (default 5, at least 1). When the next record would take the file past N bytes, `audit.jsonl` is renamed `audit.jsonl.1` (older ones shift up; the one past `keep` is deleted) and a new file starts. `seq` and the hash chain continue across the join: the first record of the new file carries the hash of the last line of the old one. A restart after a crash between the rename and the new file picks up from `audit.jsonl.1`. A rotation that fails leaves the log growing and says so once on stderr rather than losing records.

## Following
`deskhand audit --follow` prints the last 20 records and then each new one, whole lines only. It goes through rotations without skipping or repeating a record (it reads the rotated files for anything it missed if the log rotated more than once between two polls, as many as `--audit-keep` retains).
