---
name: verify-humanagent
description: "Empirical verification skill for HumanAgent Durable Multi-Agent Runtime (HTTP/SSE API, CLI, PDP/PEP Boundaries, WAL Crash Recovery, Cold Archive Compaction, and V2 WASM WebUI): isolated launch, read-only health doctor, real multi-surface user-path driving, persistent proof capture, and safe PID-only cleanup."
disable-model-invocation: true
user-invocable: true
---

# Verify HumanAgent

Verifies HumanAgent's **Durable Multi-Agent Runtime** (`humanagent-rs` daemon, CLI, PDP/PEP project isolation, Append-Only WAL boot recovery, Cold Archive `.pack.jsonl.idx` transparent readback, and V2 Rust/WASM UI projection) strictly through isolated public entry points. Always follow the `Launch -> Doctor -> Drive -> Evidence -> Cleanup` loop.

## Repository tooling verification

For hook, chip gate, scanner, or affected-CI changes, use the separate [repository tooling recipe](features/repository-tooling.md). It runs the real Bash hooks and CI selector without starting a daemon or changing the Git index. Hook wiring tests do not replace canonical Feature lifecycle and exact-tree proof tests. The [tooling contract](../../../docs/implementation/repository-chip-tooling-contract.md) defines the supported message-file and candidate identity boundaries.

## Launch

Build `humanagent-rs` once (or pass `--bin <path>`) and start an isolated instance with zero host daemon cross-talk. The helper writes the isolated sandbox under `/Volumes/extension/tmp/humanagent/verify-<run_id>/` (or `$HA_TMP_ROOT`, never `/tmp`), binds `--port 0`, disables ZTerm daemon and cluster discovery, and waits for `GET /api/health` and `GET /api/workspaces` to return HTTP 200.

```sh
./.agents/skills/verify-humanagent/scripts/verify-humanagent.sh launch \
  --run-dir /Volumes/extension/tmp/humanagent/verify-local
```

Optional `--bin /path/to/humanagent-rs` skips rebuilding when a release or debug binary is already built.

## Doctor

Run this single read-only check before the first drive, on every fresh session, after crash-recovery restarts, and after any failed drive:

```sh
./.agents/skills/verify-humanagent/scripts/verify-humanagent.sh doctor \
  --run-dir /Volumes/extension/tmp/humanagent/verify-local
```

Doctor verifies: (1) recorded PID in `server.pid` is alive, (2) `GET /api/health` returns HTTP 200 with `"ok": true`, (3) `GET /api/workspaces` returns HTTP 200 with seeded `globalProjects`, and (4) the isolated `data/` directory is writable.

## Drive

Drive all 8 mapped feature specs documented under [`features/README.md`](features/README.md) strictly through public HTTP, SSE, and CLI interfaces (zero internal setters, zero `contractTestsOnly` exemptions):

```sh
./.agents/skills/verify-humanagent/scripts/verify-humanagent.sh drive \
  --run-dir /Volumes/extension/tmp/humanagent/verify-local \
  --evidence-dir /Volumes/extension/tmp/humanagent/evidence-local
```

For full V2 WASM WebUI Playwright end-to-end empirical verification (composer, workspace create/rename, sidebar panels, approvals drawer, inline HITL `[ask]` approve & reject flows, GFM/Mermaid/doc-chip rendering, and desktop/mobile zero-overflow):

```sh
pnpm run e2e:ui:v2   # alias: pnpm run e2e:mia:rust
pnpm run verify:empirical   # self-proof + e2e:ui:v2
```

If the global playwright module is missing, the script reports `VERIFY_UNREACHABLE: playwright module not found` instead of silently passing.

## Evidence

- Evidence root (must stay outside `--run-dir` so it survives cleanup): `/Volumes/extension/tmp/humanagent/evidence-<run_id>/`.
- Captured proof pairs action, resulting status, cross-process survival, and read-only second-view state:
  - `health.json`, `nodes.json`, `workspaces_initial.json`: daemon liveness and zero-host-leak isolation proof.
  - `cli_ws_create.json`, `workspaces.json`, `cli_projects.json`, `cli_status.json`: CLI workspace onboarding, project query, status query, and HTTP/CLI parity proof.
  - `reject_implicit.json` (`403`), `reject_empty_chat.json` (`400`), `reject_terminal_resume.json` (`400`), and `permission_boundary.json`: fail-closed inbound & cross-project PDP/PEP boundary proof with negative side-effect readbacks.
  - `hitl_task_created.json`, `approvals_pre_crash.json`, `doctor_after_crash.json`, `hitl_after_crash.json`, `approvals_inbox.json`, `hitl_approve_response.json`, `hitl_task_journal.json`: full HITL `[ask]` interrupt -> `SIGKILL` daemon crash -> Append-Only WAL Boot Recovery -> human approval -> terminal completion audit trail.
  - `sse_probe.txt` and `sse_replay.txt`: `/api/events?sinceSeq=<cursor>` incremental frame replay and `stream.caught_up` proof.
  - `compact_report.json` and `packed_retry_journal.json`: `humanagent-rs compact --days 0` cold archive `.pack.jsonl.idx` packing and transparent HTTP `/api/tasks/{id}/journal` byte-offset readback proof.
  - `swarm_board.json`, `project_center_overview.json`, `project_center_graph.json`, `state_snapshot.json`, `ui_index.html`, `ui_ha_ui.wasm`, `ui_version.json`: CQRS projections and V2 WASM UI bundle proof.
  - `manifest.json`: all 8 verified feature IDs, pre/post-crash PIDs, HTTP statuses, CLI exit codes, and artifact list.

## Cleanup

Stop only the exact PID recorded in `server.pid` (never `pkill` or `killall`), remove `--run-dir`, and confirm `--evidence-dir` still exists with `manifest.json`:

```sh
./.agents/skills/verify-humanagent/scripts/verify-humanagent.sh cleanup \
  --run-dir /Volumes/extension/tmp/humanagent/verify-local \
  --evidence-dir /Volumes/extension/tmp/humanagent/evidence-local
```

Cleanup must never delete `--evidence-dir`. Run cleanup after both passing and failing verification runs so no process, port, or scratch directory leaks.

## Helpers

Executable script: [scripts/verify-humanagent.sh](scripts/verify-humanagent.sh) (`chmod 0755`).

- `launch [--run-dir DIR] [--bin PATH]`: start isolated `humanagent-rs serve --provider fake --port 0`, write `server.pid` and `base_url`, wait until ready.
- `doctor --run-dir DIR`: read-only liveness, `/api/health`, `/api/workspaces`, and writability check.
- `drive --run-dir DIR --evidence-dir EDIR`: execute all 8 public HTTP/SSE/CLI feature journeys (including PDP/PEP boundaries, `SIGKILL` crash recovery, and cold archive compaction) and write proof artifacts + `manifest.json`.
- `cleanup --run-dir DIR [--evidence-dir EDIR]`: terminate recorded PID only, remove `DIR`, assert PID exited and proof survives.
- `self-proof [--bin PATH]`: run `launch -> doctor -> drive -> cleanup` end-to-end with failure trap cleanup (wired as `pnpm run verify:self-proof`).
