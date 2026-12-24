# HumanAgent verification map

This directory is the maintained empirical verification map for HumanAgent's public HTTP/SSE API, CLI, and WebUI surfaces. Read this index before driving an isolated instance, then follow the matching feature recipe.

## Baseline preconditions

- Use `/Volumes/extension/tmp/humanagent/` for both `--run-dir` and `--evidence-dir` (never `/tmp`).
- Keep `--evidence-dir` outside `--run-dir` so proof artifacts survive cleanup.
- Launch `humanagent-rs serve --provider fake --port 0` via `.agents/skills/verify-humanagent/scripts/verify-humanagent.sh launch`.
- Run `.agents/skills/verify-humanagent/scripts/verify-humanagent.sh doctor --run-dir <run_dir>` before driving.
- Never drive a live host daemon or a shared user `~/.humanagent` directory.

## Driving conventions

- Drive only real public HTTP endpoints, CLI commands, or Playwright WebUI interactions.
- Treat commands and JSON payloads as literal.
- Keep implementation details out of feature maps; record only user paths, stable handles, commands, and observable proof.
- Stop only the exact PID recorded in `server.pid` during cleanup.

## Proof and skip reporting

- Capture action, resulting status/body, and a read-only second view of persisted state.
- Save HTTP/CLI artifacts under `--evidence-dir` with `manifest.json` listing feature IDs and exit codes.
- After cleanup, assert `manifest.json` and captured artifacts still exist.
- Report unreachable paths as `verified-unreachable` with the attempted command and missing precondition.

## Feature entry contract

Each feature file uses an H1 title, one intro paragraph, and exactly four H2 sections in order:

1. `Sub-features`
2. `How to get to it (user POV)`
3. `Driving it with verify-humanagent.sh`
4. `Gotchas`

## Features

- [Workspace and chat routing](./workspace-and-chat-routing.md) covers seeded workspace discovery and `POST /api/chat` routing to user-facing agents.
- [Task and approval lifecycle](./task-and-approval-lifecycle.md) covers task creation/listing, journal inspection, and HITL interrupt/approval contracts.
- [Project Center and projection](./project-center-and-projection.md) covers read-only CQRS board/projection views and WebUI rendering.
- [Daemon health and CLI](./daemon-health-and-cli.md) covers `/api/health`, `humanagent-rs projects`, and isolated lifecycle cleanup.
- [UI V2 WASM shell](./ui-v2-wasm-shell.md) covers `/v2/` serving, `ha_ui.wasm`/`ui-version.json`, and real-browser chat conclusion chrome gating.
- [Permission and project boundaries](./permission-and-project-boundaries.md) covers cross-project comm/timer denial with side-effect readback and global patrol singleton enforcement.
