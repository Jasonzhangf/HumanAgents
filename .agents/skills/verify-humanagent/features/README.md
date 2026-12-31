# HumanAgent verification map

This directory is the maintained empirical verification map for HumanAgent's Durable Multi-Agent Runtime across public HTTP/SSE API, CLI, Append-Only WAL persistence, PDP/PEP project isolation, and V2 WASM WebUI surfaces. Read this index before driving an isolated instance, then follow the matching feature recipe.

## Baseline preconditions

- Use `/Volumes/extension/tmp/humanagent/` (or `$HA_TMP_ROOT`, never `/tmp`) for both `--run-dir` and `--evidence-dir`.
- Keep `--evidence-dir` outside `--run-dir` so proof artifacts survive cleanup.
- Launch `humanagent-rs serve --provider fake --port 0` via `.agents/skills/verify-humanagent/scripts/verify-humanagent.sh launch`.
- Run `.agents/skills/verify-humanagent/scripts/verify-humanagent.sh doctor --run-dir <run_dir>` before driving and after simulated crash-recovery restarts.
- Never drive a live host daemon or a shared user `~/.humanagent` directory.

## Driving conventions

- Drive only real public HTTP/SSE endpoints, CLI subcommands, or Playwright V2 WASM browser interactions.
- Treat commands and JSON payloads as literal.
- Exercise both positive user journeys and fail-closed boundary rejections (`400` / `403` and PDP/PEP denials) with zero phantom side effects.
- Stop only the exact PID recorded in `server.pid` during cleanup.

## Proof and skip reporting

- Capture action, resulting status/body, cross-process survival, and a read-only second view of persisted state.
- Save HTTP/SSE/CLI artifacts under `--evidence-dir` with `manifest.json` listing all 8 verified feature IDs and exit codes.
- After cleanup, assert `manifest.json` and captured artifacts still exist.
- Report unreachable paths as `verified-unreachable` with the attempted command and missing precondition.

## Feature entry contract

Each feature file uses an H1 title, one intro paragraph, and exactly four H2 sections in order:

1. `Sub-features`
2. `How to get to it (user POV)`
3. `Driving it with verify-humanagent.sh`
4. `Gotchas`

## Repository tooling (separate from daemon journeys)

- [Repository tooling hooks and CI](./repository-tooling.md) covers actual hook message forwarding, failure propagation, canonical committed-range CI selection, and the boundary between wiring tests and exact-tree Feature proof. It does not use daemon launch/doctor or change the Git index.

## Features

- [Daemon health and CLI](./daemon-health-and-cli.md) covers `/api/health`, single-node host isolation, CLI workspace/project/status subcommands, and PID-only cleanup.
- [Workspace and chat routing](./workspace-and-chat-routing.md) covers workspace onboarding, `<projectId>:explicit` routing, chat conclusion persistence, and fail-closed `403`/`400` inbound guards.
- [Task and approval lifecycle](./task-and-approval-lifecycle.md) covers HITL `[ask]` interrupts, `/api/approvals/inbox`, unified `/api/op/task/{id}` approval/reject resolution, and guarded terminal `resume` refusal.
- [Durable recovery and compaction](./durable-recovery-and-compaction.md) covers hard `SIGKILL` daemon crash + Append-Only WAL Boot Recovery, SSE `sinceSeq` replay ring, and Cold Archive `.pack.jsonl.idx` transparent HTTP readback.
- [Project Center and projection](./project-center-and-projection.md) covers read-only CQRS Swarm Board, Project Center `overview`/`graph` sections, and `/api/state/snapshot`.
- [UI V2 WASM shell](./ui-v2-wasm-shell.md) covers `/v2/` pure-Rust WASM UI serving, inline HITL approval cards, approvals drawer, sidebar panels, rich GFM/Mermaid rendering, and headless Chromium empirical verification.
- [Permission and project boundaries](./permission-and-project-boundaries.md) covers cross-project comm/timer denial with side-effect readback and global patrol singleton enforcement.
- [Multi-surface journeys](./multi-surface-journeys.md) covers end-to-end journeys spanning CLI onboarding/compaction, HTTP/SSE runtime mutations, process restarts, and V2 WASM WebUI projection.
- [Code intel (P4-A code.op expansion)](./code-intel.md) covers the 13 canonical `nn-code` subcommands, `withTrace`/`compact`/`last`/`runId` parameters, native batch serialization, and macOS Seatbelt read-only enforcement.
