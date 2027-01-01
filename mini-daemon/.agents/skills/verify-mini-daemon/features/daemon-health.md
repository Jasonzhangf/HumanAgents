# Daemon health, modularity isolation, and SSE replay

Verifies Dimension 4: minimal `humanagent-mini` boots with all optional plugins disabled/unplugged, serves core health/SSE/task/turn/WAL surfaces cleanly, returns `503 PLUGIN_UNAVAILABLE` on disabled plugin routes without crashing, and passes the full Day-1 governance suite.

## Sub-features

- Isolated minimal boot (`--provider-mode fake`, no optional plugins loaded) with `GET /api/health` and `GET /api/liveness` returning HTTP `200`.
- Task creation (`POST /api/tasks`), declarative Turn (`POST /api/chat`), and durable JSONL WAL persistence (`snapshot.json` + `journal.jsonl`).
- SSE `/api/events` incremental catch-up (`sinceSeq=0`) and out-of-range gap recovery (`event: resync`).
- Explicit `503 PLUGIN_UNAVAILABLE` on disabled optional plugin routes (`qqbot`, `patrol`, `browser`, `zterm`, `mcp`, `vscreen`, `android`).
- Full governance gate execution (`bash scripts/check-governance.sh`).

## How to get to it (user POV)

Launch `humanagent-mini serve --data-root <DIR> --port 0 --provider-mode fake`, verify `/api/health`, `/api/liveness`, `/api/events?sinceSeq=0`, `/api/tasks`, `/api/chat`, and verify disabled plugin endpoints return HTTP `503`.

## Driving it with verify-mini-daemon.sh

Run `bash .agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh --mode dim4` from the `mini-daemon` root and inspect `.agents/skills/verify-mini-daemon/evidence/dim4_modularity_sse.json`.

## Gotchas

- Never bind to the live `humanagent-rs` port or write into live `~/.humanagent`.
- SSE connections stay open for live frames; read initial replayed frames with a bounded timeout and close cleanly.
