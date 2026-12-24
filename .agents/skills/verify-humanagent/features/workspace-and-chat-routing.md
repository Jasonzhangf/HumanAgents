# Workspace and chat routing

Workspace and chat routing lets a user discover registered workspaces and submit natural-language requests through the public chat endpoint to a user-facing coordinator (`global:ceo` or `<projectId>:explicit`).

## Sub-features

- `ws-list` lists registered workspaces and enriched agent scopes.
- `chat-submit` sends a user message via `POST /api/chat` and creates or updates a root task.
- `chat-history` exposes persisted conversation history for readback verification.

## How to get to it (user POV)

- Send a message in the WebUI chat composer bound to a project or `global:ceo`.
- Call `GET /api/workspaces` and `POST /api/chat` over HTTP.
- Run `humanagent-rs projects --url <base_url> --json` from the terminal.

## Driving it with verify-humanagent.sh

Preconditions:

- Isolated server is running via `verify-humanagent.sh launch --run-dir <run_dir>`.
- `verify-humanagent.sh doctor --run-dir <run_dir>` exits `0`.

- **Discover workspaces.** Run `verify-humanagent.sh drive --run-dir <run_dir> --evidence-dir <ev_dir>`. `workspaces.json` returns HTTP `200` containing `globalProjects` (seeded `global` control center with `global:ceo`, `global:implicit`, etc.) and the `workspaces` list.
- **Submit chat message.** `drive` posts `{"input":"verify-humanagent smoke check","agentKey":"global:ceo"}` to `/api/chat`. `chat_response.json` returns HTTP `200`.
- **Confirm persisted side effect.** `drive` reads `GET /api/tasks` into `tasks_after.json`. At least one task record exists after the chat submission.
- **Cross-check via CLI.** `drive` runs `humanagent-rs projects --url <base_url> --json`. `cli_projects.exit` is `0` and `cli_projects.json` matches the HTTP workspace list.

## Gotchas

- Direct chat targeting non-user-facing roles (`:implicit` or `:memory`) is intentionally rejected by the kernel.
- Submitting to `/api/chat` with both `input` and `images` empty returns HTTP `400`.
- Keep `--evidence-dir` outside `--run-dir` so `workspaces.json` and `chat_response.json` survive cleanup.
