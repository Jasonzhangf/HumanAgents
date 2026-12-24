# Durable recovery and compaction

Durable recovery and compaction proves HumanAgent's core Durable Multi-Agent Runtime guarantees across real OS process crashes, SSE disconnects, and historical disk compaction.

## Sub-features

- `wal-crash-boot-recovery` replays Append-Only JSONL WAL journals after an abrupt `SIGKILL` daemon crash on the same `HUMANAGENT_DATA_ROOT`, preserving workspaces, completed checkpoints, and live HITL `waiting` approvals without split-brain or data loss.
- `sse-since-seq-replay` replays missed monotonic event frames from the 2048-frame ring buffer via `GET /api/events?sinceSeq=<cursor>` and terminates catch-up with `stream.caught_up`.
- `cold-archive-transparent-readback` packs closed historical task directories into `<archive_root>/<YYYY-MM>/<project>.pack.jsonl` + `.pack.jsonl.idx` via `humanagent-rs compact --days 0` while preserving transparent O(1) byte-offset readback on `GET /api/tasks/{id}/journal`.
- `repeat-tool-advisory-reminder` tracks consecutive identical `(operation, canonical_arguments)` calls via `REPEAT_TOOL_CLASS_TABLE` / `REPEAT_TOOL_THRESHOLD_TABLE` / `REPEAT_TOOL_TRANSITION_TABLE`, emitting non-blocking `TransientPrompt::RepeatToolReminder` notices at `[3, 5, 8]` without interrupting tasks or polluting KV prefix.
- `normal-run-spill-persistence` persists overflowing tool outputs under `<playgroundDir>/.ha-tmp/spills/` with recoverable file pointers in normal runs (`save_success_logs = false`) via `TOOL_OUTPUT_SPILL_POLICY_TABLE`, explicitly skipping read tools (`fs.read`, `file.read`, `read_file`) to prevent `read -> spill -> read` loops (`[G10a]`).
- `checkpoint-recent-quote-and-omission-backoff` appends a compact `<recent-messages>` plain-text quote (middle-cut to 2048/1536/448 chars, omitting failed tool calls) to rotated checkpoints, omits oldest tool-pair-safe spans up to `MAX_SUMMARY_OMISSIONS` when auxiliary summaries exceed budget, and pauses auto-summary via `COMPACTION_PRESSURE_BACKOFF_TABLE` after `TooLarge` or repeated failures.
- `fitted-output-cap-and-truncation-retry` ephemerally fits outbound `max_tokens` to remaining context headroom (`evaluate_fitted_output_cap`) without mutating config, converts truncated `provider.incomplete` (`max_output_tokens`) into `ModelEvent::Completed { finish_reason }`, logs `model.output_truncated_retry`, discards the partial response, forces a checkpoint rotation, and retries cleanly (`[G10b]`).
- `active-turn-inactivity-timeout-and-atomic-conclusion` evaluates active turns via `ACTIVE_TURN_TIMEOUT_POLICY_TABLE` using `max(active_started_at, last_activity_at)` for the 1800s inactivity limit plus a 14400s (`HA_TURN_ABSOLUTE_MAX_SECS`) absolute ceiling (`[G7a]` forbids `DeadlineGuardKind::ActiveTurn` in `deadline_guard.rs`), and serializes `append_task_conclusion_chat_with_meta` under `conclusion_chat_append_lock` so concurrent `deadline_guard` and `finalize_turn` paths persist strictly one conclusion card.

## How to get to it (user POV)

- Restart or recover `humanagent-rs serve` against an existing `--data-root` after an unexpected process termination and observe in-flight approvals and sessions intact.
- Reconnect an SSE client to `GET /api/events?sinceSeq=<last_id>` (or `Last-Event-ID` header) to receive missed updates without full page reload.
- Run `humanagent-rs compact --days <N> --data-root <dir>` and open historical task traces via `GET /api/tasks/{id}/journal`.

## Driving it with verify-humanagent.sh

Preconditions:

- Isolated server is launched via `verify-humanagent.sh launch --run-dir <run_dir>` with `--evidence-dir` outside `<run_dir>`.

- **Hard crash and WAL boot recovery.** While `<hitl_tid>` is parked in `waiting` with `pendingApproval`, `verify-humanagent.sh drive` sends `SIGKILL` to `pidBeforeCrash`, relaunches `humanagent-rs` on `<run_dir>/data` under `pidAfterCrashRecovery`, runs `doctor` (`doctor_after_crash.json`), and asserts `hitl_after_crash.json` plus `approvals_inbox.json` preserve the exact pending approval.
- **SSE cursor replay.** `drive` captures `sse_probe.txt` sequence cursor before approval resolution, resolves the approval, then streams `GET /api/events?sinceSeq=<cursor>` into `sse_replay.txt` and asserts `id:` frames plus `"kind":"stream.caught_up"`.
- **Cold archive pack and readback.** `drive` runs `humanagent-rs compact --days 0 --data-root <run_dir>/data` (`compact_report.json`), verifies hot `data/tasks/<retry_tid>` was removed and `*.pack.jsonl.idx` was created, then queries `GET /api/tasks/<retry_tid>/journal` (`packed_retry_journal.json`, HTTP `200`) and asserts `task.retry` entries are transparently returned.

## Gotchas

- `humanagent-rs compact --days 0` packs only tasks in `stage == "closed"` whose `updatedAt` timestamp is strictly earlier than the compaction cutoff; wait at least 1 second after task closure when testing `--days 0`.
- `acquire_runtime_lock` automatically reclaims a stale `runtime.lock` once the crashed PID is confirmed dead (`! kill -0 <pid>`).
- When a client lags past the 2048-frame SSE replay ring, `/api/events?sinceSeq=` emits a `snapshot` frame with `"resync": true` instead of `stream.caught_up`.
