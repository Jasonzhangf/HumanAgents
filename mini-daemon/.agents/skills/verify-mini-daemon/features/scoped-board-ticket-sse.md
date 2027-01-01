# Unified scoped board, non-blocking ticket, auto-routing, and SSE byte-cap

Verifies Dimension 8: `humanagent-mini` enforces unified scoped swarm boards (`project` vs `global`), code-fence/inline-backtick-safe `@mention` and `Screenshot:` parsing, non-blocking ticket transitions with automated `@issuer` return notices, `Lead -> Worker -> Verifier -> Lead` completion auto-routing, and compact byte-capped SSE replay frames.

## Sub-features

- `project.swarm_post` and `agent.add_board`: strips fenced code blocks and inline backticks before extracting `@mentions`, parses `Screenshot: <path> | <caption>` lines, keeps `progress` silent without `@mentions`, isolates `scope=project` from `scope=global`, and filters by `all`/`assign_done`/`mentions_me` (`agentKey` matching both `proj:role` and `role`), `since`, and `seqs`.
- `bug.dispatch_ticket`, `agent.add_ticket`, and `ticket.{triage,update,audit,resolve,reject}`: non-blocking lifecycle via `NonBlockingTicketChip` with zero ERP refusal, stamping `returnedToIssuerAt` and posting automatic `@issuer` return notices to both scoped board and `agent-inbox.json`.
- Live worker and reviewer multi-turn settlement invoking `route_swarm_completion` via `ScopedBoardRouteChip` to notify `@<project>:explicit` on the project board.
- Compact `task.updated` SSE frames, `Gap -> resync` recovery, and `SseReplayRing` byte-budget (`SSE_REPLAY_RING_MAX_BYTES`) eviction verification.

## How to get to it (user POV)

Post board messages via `POST /api/op/project/{project_id}` (`project.swarm_post`) or `POST /api/op/agent/{agent_key}` (`agent.add_board`), read filtered views via `GET /api/projects/{project_id}/swarm-board`, dispatch/resolve tickets via `POST /api/op/bug/{id}` and `POST /api/op/ticket/{id}`, and inspect `/api/events` SSE frames and `<data-root>/agent-inbox.json`.

## Driving it with verify-mini-daemon.sh

Run `bash .agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh --mode dim8` from the `mini-daemon` root and inspect `.agents/skills/verify-mini-daemon/evidence/dim8_board_ticket_sse.json`.

## Gotchas

- `kind: "progress"` without `@mentions` must NOT enqueue wakeups; only interrupt-capable kinds (`assign`, `done`, `question`, `blocker`, `status`) or explicit `@mentions` trigger `agent-inbox.json` wakeups.
- `board` and `ticket` domains are fully active — zero endpoints may return `501 DEFERRED_DOMAIN`.
