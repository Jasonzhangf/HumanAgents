# Workspace and chat routing

Workspace and chat routing lets a user onboard isolated code workspaces, route tasks and natural-language requests to externally addressable coordinators (`global:ceo` and `<projectId>:explicit`), and enforce fail-closed rejection on internal execution roles.

## Sub-features

- `ws-onboard-and-list` creates a workspace via CLI/HTTP and exposes seeded `globalProjects` plus registered project agent scopes in `GET /api/workspaces`.
- `chat-and-project-submit` routes `POST /api/chat` (`global:ceo`) and `POST /api/tasks` (`<projectId>:explicit`) to terminal `succeeded` state with persisted chat conclusion readback.
- `fail-closed-inbound-gate` rejects external `POST /api/tasks` targeting internal roles (`<projectId>:implicit` -> HTTP `403`) and blank `POST /api/chat` payloads (HTTP `400`) with zero phantom tasks.

## How to get to it (user POV)

- Onboard a workspace via `+ Workspace` in the WebUI or `humanagent-rs workspace create --mkdir`, then send a message to `global:ceo` or `<projectId>:explicit`.
- Call `GET /api/workspaces`, `POST /api/chat`, `GET /api/chat/history`, and `POST /api/tasks` over HTTP.
- Attempt a malformed or internal-role submission to observe HTTP `400`/`403` rejection without state mutation.

## Driving it with verify-humanagent.sh

Preconditions:

- Isolated server is running via `verify-humanagent.sh launch --run-dir <run_dir>`.
- `verify-humanagent.sh doctor --run-dir <run_dir>` exits `0`.

- **Onboard and discover workspace.** `verify-humanagent.sh drive` creates `VerifyProj` at `<run_dir>/sample-ws` and captures `workspaces.json` (HTTP `200`) containing both `globalProjects` and the new project ID.
- **Verify fail-closed boundaries.** `drive` posts an external task targeting `<proj_id>:implicit` (`reject_implicit.json`, HTTP `403`) and an empty chat body (`reject_empty_chat.json`, HTTP `400`).
- **Submit chat and project work.** `drive` posts `"verify-humanagent smoke check"` to `POST /api/chat` (`global:ceo`) and a `[retry]` task to `<proj_id>:explicit`, confirming both reach `succeeded` and `chat_history.json` records `isTaskConclusion: true`.

## Gotchas

- Direct external creation targeting internal roles (`:implicit`, `:memory`, `:patrol`, or malformed keys) always fails closed with HTTP `403`.
- Do not register `HUMANAGENT_DATA_ROOT` itself as a user code workspace; create a separate subdirectory such as `<run_dir>/sample-ws`.
- Keep `--evidence-dir` outside `--run-dir` so `workspaces.json` and `chat_history.json` survive cleanup.
