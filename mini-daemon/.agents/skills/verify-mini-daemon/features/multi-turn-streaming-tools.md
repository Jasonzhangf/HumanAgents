# Multi-turn streaming agent loop and 21 tool primitives

Verifies Dimension 7: `humanagent-mini` wired to real `plugin-http-llm` (hermetic scripted multi-turn echo mode) executes a live streaming multi-turn loop (`Model -> ToolCall -> ToolExec -> ToolResult -> Model -> turn.end`) with SSE deltas, real filesystem/shell tool execution, WAL `tool_call_id` idempotency dedup, passive HITL `ask.user` + `approval_inbox.resolve`, `swarm.spawn` + `steer`/`stop` checkpointing, and context-pressure compaction.

## Sub-features

- Live SSE streaming events (`reasoning.delta`, `assistant.delta`, `tool.started`, `tool.completed`) broadcast over `/api/events` during a real `plugin-http-llm` multi-turn run.
- Real disk-mutating tool execution (`write_file -> read_file -> exec_command -> turn.end`) inside an isolated workspace.
- Reconcile-Before-Act `tool_call_id` WAL dedup (`tool-idempotency.jsonl`) reusing cached outcomes without double-executing a replayed `tool_call_id`.
- Passive HITL `ask.user` persisting `PendingAsk` + `Waiting` status, resumed cleanly to `Queued` via `POST /api/op/approval_inbox/{id}` (`approval_inbox.resolve`).
- `swarm.spawn` creating a real child task linked via `parentTaskId`, plus mid-run `steer`/`stop` saving a closeout checkpoint and context-pressure threshold triggering `CompressedCheckpoint` rotation.

## How to get to it (user POV)

Stage real `plugin-http-llm` via `POST /api/plugins/plugin-http-llm/stage`, subscribe to `GET /api/events`, submit multi-turn requests via `POST /api/chat` (`multiTurn: true`, `scriptedSteps`), resolve HITL asks via `POST /api/op/approval_inbox/{taskId}`, and inspect persisted workspace files, `tool-idempotency.jsonl`, checkpoints, and child tasks.

## Driving it with verify-mini-daemon.sh

Run `bash .agents/skills/verify-mini-daemon/scripts/verify-mini-daemon.sh --mode dim7` from the `mini-daemon` root and inspect `.agents/skills/verify-mini-daemon/evidence/dim7_multiturn_tools.json`.

## Gotchas

- Use a short isolated data root under `/Volumes/extension/tmp/humanagent/` for Sidecar UDS sockets so macOS `sun_path` stays under 104 bytes.
- Never allow `exec_command` in tests to touch paths outside the isolated temp workspace.
