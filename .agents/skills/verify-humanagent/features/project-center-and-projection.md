# Project Center and projection

Project Center and projection provides read-only CQRS views of workspaces, Swarm Board lanes, and task status projections across desktop and mobile WebUI clients.

## Sub-features

- `projection-workspaces` serves project and agent session summaries from `GET /api/workspaces`.
- `projection-swarm-board` serves read-only board lanes from `GET /api/projects/{project_id}/swarm-board`.
- `ui-assets` serves `docs/ui/` ES modules without requiring a separate frontend build server.

## How to get to it (user POV)

- Open the isolated server URL in a browser to inspect Overview, Board, and Graph tabs.
- Run `pnpm run e2e:mia:rust` for automated Playwright WebUI checks.
- Query `GET /api/workspaces` or `GET /api/projects/{project_id}/swarm-board` over HTTP.

## Driving it with verify-humanagent.sh

Preconditions:

- Isolated server is running with `--ui-root <repo>/docs/ui` and `doctor` exits `0`.
- For Playwright runs, global `playwright` package is installed.

- **Verify projection endpoint.** Run `verify-humanagent.sh drive --run-dir <run_dir> --evidence-dir <ev_dir>`. `workspaces.json` returns HTTP `200` with valid workspace JSON.
- **Verify WebUI syntax.** Run `pnpm run test:ui:syntax` to confirm all `docs/ui/*.js` ES modules parse cleanly and pass style/export checks.
- **Verify full browser flow.** Run `pnpm run e2e:mia:rust` to execute the 5-gate Playwright journey against an isolated fake-provider server.

## Gotchas

- `docs/ui/` is a pure read-only projection; UI modules must never embed business FSM裁决 logic.
- Always pass `--ui-root "$PWD/docs/ui"` when launching from a source checkout so stale `~/.humanagent/ui` assets are not served.
- Cleanup removes the temporary `--run-dir`; inspect proof files inside `--evidence-dir`.
