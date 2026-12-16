# Eval suite

`deskhand eval` runs a fixed set of tasks against an **in-memory fake app** and scores agents on them. Nothing real is touched, nothing is random, so the numbers are identical on every machine and every run.

```sh
deskhand eval                       # table
deskhand eval --json --traces out/  # machine-readable + one trace file per run
deskhand replay out/role.notes-append-shifted.jsonl
```

## What is measured

| Column | Meaning |
| --- | --- |
| passed | tasks whose final app state matches the goal (the judge reads the backend's real final state, not the agent's claim) |
| normal / shifted | pass rate when the UI is as expected / when it has changed under the agent (extra chrome inserted so positional ids move; form fields swap places) |
| calls/task | `tree` + `act` calls the agent made |
| bytes/task | bytes of tree text the agent read (roughly tokens x 4; a stand-in, not a tokenizer count) |
| replays | every recorded run re-executed on a fresh copy of the app and compared result-for-result |

## The suite

22 tasks: 10 base tasks on a normal and a shifted UI (notes, a sign-up form, a toolbar with a Stamp button, a two-window app), plus two guardrails on the normal UI only: an app the policy forbids (the agent must be stopped and the app untouched) and a button that does not exist (the agent must fail without changing anything).

## Built-in agents

- `scripted`: learns element ids once on the normal UI, then replays them blind. Cheap (reads nothing) and brittle.
- `role`: reads the tree before each step and finds its target by role and title. Costs reads, survives the UI moving.

## What this is not

These are two simple agents *written for this suite*, and the "shifted" UI is a perturbation *chosen by us*. The results show that the harness distinguishes a brittle strategy from a robust one and that runs are reproducible. They are **not** a benchmark of deskhand against another product, and they say nothing yet about real apps or LLM agents. The cross-product comparison (M3.5) needs the same tasks run against Munim and `deskhand-mcp` with a published method, and has not been done.

Notable detail: on the shifted UI the scripted agent sometimes fails *silently* (`stamp-once@shifted` clicks the wrong button and gets no error), because a click's effect is not read back. That is the case the verified-action design is meant to catch, and the reason `press` reports `NOT verified`.

## Trace format (v1)

JSON Lines. Line 1 is a header (`format`, `version`, `backend`, `scenario`, `started_ms`). Each later line is one step: `i` (0, 1, 2 ...), `t_ms`, `op` (`tree` or `act`), the request, and `result` (`ok` with the value, or `err` with the error code). `elapsed_ms` inside results is zeroed so two recordings of the same run are identical; `t_ms` is timing data and is ignored on replay. A trace recorded on a real app (`backend: "macos"`) can be read but not replayed, because replay needs the app back in its recorded starting state.
