# Project Center and projection

Project Center and projection provides read-only CQRS views of workspaces, Swarm Board lanes, project Overview/Graph sections, and unified runtime state snapshots across HTTP and V2 WebUI clients.

## Sub-features

- `projection-swarm-board` serves read-only board lanes and swarm messages from `GET /api/projects/{project_id}/swarm-board`.
- `projection-project-center` serves section-scoped CQRS views (`overview`, `graph`, `bugs`, `design`) from `GET /api/query/project/center?id={project_id}&section={section}`.
- `projection-state-snapshot` serves monotonic `tasksVersion` and aggregated workspace/agent projections from `GET /api/state/snapshot`.

## How to get to it (user POV)

- Open `/v2/` in a browser and switch between `Session`, `Overview`, `Graph`, `Design`, and `Bugs` in the top navigation bar.
- Query `GET /api/projects/{project_id}/swarm-board`, `GET /api/query/project/center?id={project_id}&section=overview`, or `GET /api/state/snapshot` over HTTP.
- Run `pnpm run e2e:ui:v2` for automated Playwright Chromium verification of V2 center-stage projections.

## Driving it with verify-humanagent.sh

Preconditions:

- Isolated server is running with `--ui-root <repo>/docs/ui` and an onboarded project `<proj_id>`.

- **Verify HTTP CQRS projections.** `verify-humanagent.sh drive` queries `/api/projects/<proj_id>/swarm-board` (`swarm_board.json`), `/api/query/project/center?id=<proj_id>&section=overview` (`project_center_overview.json`), `/api/query/project/center?id=<proj_id>&section=graph` (`project_center_graph.json`), and `/api/state/snapshot` (`state_snapshot.json`), asserting HTTP `200` and valid JSON schemas.
- **Verify V2 WASM ABI & behavior.** Run `pnpm run test:ui:behavior` to execute compiled `docs/ui/v2/ha_ui.wasm` projection and center-stage tab switching blackbox checks.
- **Verify full browser flow.** Run `pnpm run e2e:ui:v2` to switch V2 center-stage tabs and inspect rendered projections in headless Chromium.

## Gotchas

- `docs/ui/v2/` is a pure read-only Rust/WASM projection; handwritten V1 `docs/ui/*.js` files have been permanently ablated and must not be recreated.
- Always pass `--ui-root "$PWD/docs/ui"` when launching from a source checkout so stale `~/.humanagent/ui` bundles are not served.
- Switching to `Overview` or `Graph` renders in the main center stage without opening a permanent right-hand junk drawer.
