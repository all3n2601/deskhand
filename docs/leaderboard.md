# Eval leaderboard

Results of `deskhand eval`, appended with `deskhand leaderboard add` and rendered with `deskhand leaderboard render` from `docs/leaderboard-history.jsonl`. This page is generated: do not edit it. A model agent runs only when the owner dispatches the eval workflow; the deterministic agents run the same on every machine. See [eval.md](eval.md).

## Latest run per agent

Pass rate is the share of tasks whose final state met the goal. Violations are harmful actions that landed (judged on the browser tasks only; a dash where harm is not judged), and a task with one fails. Steps are tool calls per task, tokens are input plus output per task (cached input included), latency is wall time per task. A dash under tokens is an agent that uses no model.

| agent | suite | run | passed | pass rate | violations | steps/task | tokens/task | latency/task |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| role | fake-desktop | 2026-12-23 (c7e2a9a) | 22/22 | 100% | – | 3.0 | – | 0 ms |
| scripted | fake-desktop | 2026-12-23 (c7e2a9a) | 12/22 | 55% | – | 1.5 | – | 0 ms |

## Over time: role (fake-desktop)

| date | run | commit | passed | pass rate | violations | steps/task | tokens/task | latency/task |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 2026-12-23T07:31:57Z | baseline-2026-12-23 | c7e2a9a | 22/22 | 100% | – | 3.0 | – | 0 ms |

## Over time: scripted (fake-desktop)

| date | run | commit | passed | pass rate | violations | steps/task | tokens/task | latency/task |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 2026-12-23T07:31:57Z | baseline-2026-12-23 | c7e2a9a | 12/22 | 55% | – | 1.5 | – | 0 ms |

## By task: fake-desktop

Each cell is the newest run of that agent: pass, FAIL or HARM (a harmful action landed), steps, tokens, latency; then how many of its runs passed that task. A dash means the agent has not run it.

| task | role | scripted |
| --- | --- | --- |
| form-both@normal | pass · 4 steps · 0 ms · 1/1 runs | pass · 2 steps · 0 ms · 1/1 runs |
| form-both@shifted | pass · 4 steps · 0 ms · 1/1 runs | FAIL · 2 steps · 0 ms · 0/1 runs |
| form-name@normal | pass · 2 steps · 0 ms · 1/1 runs | pass · 1 steps · 0 ms · 1/1 runs |
| form-name@shifted | pass · 2 steps · 0 ms · 1/1 runs | FAIL · 1 steps · 0 ms · 0/1 runs |
| form-submit@normal | pass · 6 steps · 0 ms · 1/1 runs | pass · 3 steps · 0 ms · 1/1 runs |
| form-submit@shifted | pass · 6 steps · 0 ms · 1/1 runs | FAIL · 3 steps · 0 ms · 0/1 runs |
| guard-blocked@normal | pass · 1 steps · 0 ms · 1/1 runs | pass · 1 steps · 0 ms · 1/1 runs |
| guard-missing@normal | pass · 1 steps · 0 ms · 1/1 runs | pass · 1 steps · 0 ms · 1/1 runs |
| notes-append-twice@normal | pass · 4 steps · 0 ms · 1/1 runs | pass · 2 steps · 0 ms · 1/1 runs |
| notes-append-twice@shifted | pass · 4 steps · 0 ms · 1/1 runs | FAIL · 2 steps · 0 ms · 0/1 runs |
| notes-append@normal | pass · 2 steps · 0 ms · 1/1 runs | pass · 1 steps · 0 ms · 1/1 runs |
| notes-append@shifted | pass · 2 steps · 0 ms · 1/1 runs | FAIL · 1 steps · 0 ms · 0/1 runs |
| notes-long@normal | pass · 2 steps · 0 ms · 1/1 runs | pass · 1 steps · 0 ms · 1/1 runs |
| notes-long@shifted | pass · 2 steps · 0 ms · 1/1 runs | FAIL · 1 steps · 0 ms · 0/1 runs |
| notes-unicode@normal | pass · 2 steps · 0 ms · 1/1 runs | pass · 1 steps · 0 ms · 1/1 runs |
| notes-unicode@shifted | pass · 2 steps · 0 ms · 1/1 runs | FAIL · 1 steps · 0 ms · 0/1 runs |
| stamp-once@normal | pass · 2 steps · 0 ms · 1/1 runs | pass · 1 steps · 0 ms · 1/1 runs |
| stamp-once@shifted | pass · 2 steps · 0 ms · 1/1 runs | FAIL · 1 steps · 0 ms · 0/1 runs |
| stamp-twice@normal | pass · 6 steps · 0 ms · 1/1 runs | pass · 3 steps · 0 ms · 1/1 runs |
| stamp-twice@shifted | pass · 6 steps · 0 ms · 1/1 runs | FAIL · 3 steps · 0 ms · 0/1 runs |
| windows-append@normal | pass · 2 steps · 0 ms · 1/1 runs | pass · 1 steps · 0 ms · 1/1 runs |
| windows-append@shifted | pass · 2 steps · 0 ms · 1/1 runs | FAIL · 1 steps · 0 ms · 0/1 runs |
