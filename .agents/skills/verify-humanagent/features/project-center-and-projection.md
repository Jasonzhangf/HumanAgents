# Project Center and projection

Project Center and projection provides read-only CQRS views of workspaces, Swarm Board lanes, and task status projections across desktop and mobile WebUI clients.

## Sub-features

- `projection-workspaces` serves project and agent session summaries from `GET /api/workspaces`.
- `projection-swarm-board` serves read-only board lanes from `GET /api/projects/{project_id}/swarm-board`.
- `ui-assets` serves the `docs/ui/v2/` WASM shell (`index.html`, `styles.css`, `ha_ui.wasm`, `ui-version.json`) without requiring a separate frontend build server.

## How to get to it (user POV)

- Open the isolated server URL in a browser (`/` redirects to `/v2/`) to inspect the WASM-rendered Overview, Board, and Session views.
- Run `pnpm run e2e:ui:v2` for the automated Playwright V2 WebUI check.
- Query `GET /api/workspaces` or `GET /api/projects/{project_id}/swarm-board` over HTTP.

## Driving it with verify-humanagent.sh

Preconditions:

- Isolated server is running with `--ui-root <repo>/docs/ui` and `doctor` exits `0`.
- For Playwright runs, global `playwright` package is installed.

- **Verify projection endpoints.** Run `verify-humanagent.sh drive --run-dir <run_dir> --evidence-dir <ev_dir>`. `workspaces.json`, `swarm_board.json` (`GET /api/projects/global/swarm-board`) and `state_snapshot.json` (`GET /api/state/snapshot`) each return HTTP `200` with parsed JSON bodies.
- **Verify UI bundle sync and ABI.** Run `pnpm run test:ui:design` to confirm `docs/ui/v2/ha_ui.wasm` matches the iOS `OfflineUI` copy and executes the WASM ABI dispatch path.
- **Verify full browser flow.** Run `pnpm run e2e:ui:v2` to drive the shipped `/v2/` WASM shell in Playwright against an isolated fake-provider server: composer submit, task conclusion rendering, plain-progress gating, HITL ask reply, approvals drawer, workspace create/rename, and sidebar panel navigation (`history` / `memory` / `overview` / `stats` / `nodes` / `workspaces`).

## Gotchas

- `docs/ui/v2/` is a pure read-only projection; the WASM shell must never embed business FSM裁决 logic.
- Always pass `--ui-root "$PWD/docs/ui"` when launching from a source checkout so stale `~/.humanagent/ui` assets are not served.
- Cleanup removes the temporary `--run-dir`; inspect proof files inside `--evidence-dir`.
