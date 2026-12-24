---
name: verify-humanagent
description: "Empirical verification skill for HumanAgent (HTTP/SSE API, CLI, and V2 WASM WebUI): isolated launch, read-only health doctor, real user-path driving, persistent proof capture, and safe PID-only cleanup."
disable-model-invocation: true
user-invocable: true
---

# Verify HumanAgent

Verifies HumanAgent's `Durable Execution Harness` (`humanagent-rs` server, CLI, and `docs/ui/` projection) through isolated public entry points. Always follow the `Launch -> Doctor -> Drive -> Evidence -> Cleanup` loop.

## Launch

Build `humanagent-rs` once (or pass `--bin <path>`) and start an isolated instance with zero host daemon cross-talk. The helper writes the isolated sandbox under `/Volumes/extension/tmp/humanagent/verify-<run_id>/` (never `/tmp`), binds `--port 0`, disables ZTerm daemon and cluster discovery, and waits for `GET /api/health` and `GET /api/workspaces` to return HTTP 200.

```sh
./.agents/skills/verify-humanagent/scripts/verify-humanagent.sh launch \
  --run-dir /Volumes/extension/tmp/humanagent/verify-local
```

Optional `--bin /path/to/humanagent-rs` skips rebuilding when a release or debug binary is already built.

## Doctor

Run this single read-only check before the first drive, on every fresh session, and after any failed drive:

```sh
./.agents/skills/verify-humanagent/scripts/verify-humanagent.sh doctor \
  --run-dir /Volumes/extension/tmp/humanagent/verify-local
```

Doctor verifies: (1) recorded PID in `server.pid` is alive, (2) `GET /api/health` returns HTTP 200 with `"ok": true`, (3) `GET /api/workspaces` returns HTTP 200, and (4) the isolated `data/` directory is writable.

## Drive

Drive mapped features documented under [`features/README.md`](features/README.md) strictly through public HTTP and CLI interfaces (never internal setters or backdoors):

```sh
./.agents/skills/verify-humanagent/scripts/verify-humanagent.sh drive \
  --run-dir /Volumes/extension/tmp/humanagent/verify-local \
  --evidence-dir /Volumes/extension/tmp/humanagent/evidence-local
```

For full V2 WebUI Playwright end-to-end verification against the isolated fake provider (it launches its own isolated server through `verify-humanagent.sh launch`, opens `/v2/`, submits a chat message, checks the real task conclusion card, and asserts plain progress replies render without conclusion chrome):

```sh
pnpm run e2e:ui:v2   # alias: pnpm run e2e:mia:rust
pnpm run verify:empirical   # self-proof + e2e:ui:v2
```

If the global playwright module is missing, the script reports `VERIFY_UNREACHABLE: playwright module not found` instead of silently passing.

## Evidence

- Evidence root (must stay outside `--run-dir` so it survives cleanup): `/Volumes/extension/tmp/humanagent/evidence-<run_id>/`.
- Captured proof pairs action, resulting state, and side-effect readback:
  - `health.json`: `GET /api/health` status and node identity JSON.
  - `workspaces.json`: seeded workspace projection from `GET /api/workspaces`.
  - `chat_request.json` and `chat_response.json`: `POST /api/chat` action payload and HTTP response (including `task.taskId`).
  - `tasks_after.json`: read-only second view via `GET /api/tasks`.
  - `task_detail.json` and `task_journal.json`: `GET /api/tasks/{id}` terminal status and `GET /api/tasks/{id}/journal` append-only entries.
  - `chat_history.json`: `GET /api/chat/history?agentKey=global%3Aceo` persisted user message plus task conclusion record.
  - `approvals_inbox.json`, `swarm_board.json`, `state_snapshot.json`: projection and approval-inbox readbacks.
  - `ui_index.html`, `ui_ha_ui.wasm`, `ui_version.json`, `sse_probe.txt`: `/v2/` shell HTML, wasm magic, bundle version compatibility, and `/api/events` SSE frame.
  - `cli_projects.json` and `cli_projects.exit`: `humanagent-rs projects --url <base_url> --json` output and exit code.
  - `permission_boundary.json`: cross-project comm/timer denial reasons, same-project timer allow readback, and global patrol singleton denial evidence.
  - `manifest.json`: feature IDs, per-feature `featureChecks` (with `contractTestsOnly` for paths not empirically driven and `browserEmpiricalChecks` for paths proven by `e2e:ui:v2`), HTTP statuses, exit codes, and artifact list.
- The V2 browser flow writes its own evidence dir with `manifest.json` and `v2_ui_screenshot.png`.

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
- `drive --run-dir DIR --evidence-dir EDIR`: execute public HTTP + CLI user paths and write proof artifacts + `manifest.json`.
- `cleanup --run-dir DIR [--evidence-dir EDIR]`: terminate recorded PID only, remove `DIR`, assert PID exited and proof survives.
- `self-proof [--bin PATH]`: run `launch -> doctor -> drive -> cleanup` end-to-end with failure trap cleanup (also wired as `pnpm run verify:self-proof`).
