---
name: internal-tools
description: "Durable Agent tool catalog: 21 hot primitives, cold-bridge tool.call, Sync-to-Async offloading, milestone Checkpoints (tags/goalId), HITL, and masking."
disable-model-invocation: false
user-invocable: true
---

# HumanAgent Durable Runtime Tools Guide

Call built-in tools directly—never shell out to inspect `~/.humanagent/*.json` or `~/.agents/skills/`. `tool-schema-v2` exposes **21 universal hot primitives** (`read_file`, `read_image`, `write_file`, `edit_file`, `code.op`, `exec.op`, `user.reply`, `user.present`, `ask.user`, `task.op`, `turn.end`, `checkpoint.op`, `swarm.spawn`, `swarm.send`, `swarm.stop`, `escalate.op`, `ledger.op`, `schedule.op`, `mcp.call`, `qqbot.send`, `tool.call`) filtered pre-sampling by role `Invalid Action Masking`, while authorized Layer-2 cold tools route through `tool.call(name="...", arguments={...})`.

## 1. Files, Multimodal Inspection, Code Intel & Async Job Offloading
- Direct hot primitives: `read_file`, `read_image`, `write_file`, `edit_file`, and `code.op(action="search"|"symbols"|"calls"|"value_flow"|"query")`.
- Unified Managed Execution (`exec.op` and `mcp.call`):
  - Single-track offloading: `<= 12s` returns inline; `> 12s` (or `managed=true`; minimum `timeoutSecs` is `15s`) auto-detaches into a persistent `ManagedExecJob` (`jobId`, default `600s`, max `3600s`; daemon restarts reconcile unfinished groups as `InterruptedByRestart`).
  - Adjust or inspect via `exec.op(action="set_timeout"|"cancel"|"status", ...)`.
  - When `autoDetached: true` returns and no independent parallel work remains, yield immediately via `turn.end(outcome="succeeded", deliveryOutcome="handed_off", summary="...")` (never `sleep`-poll or mark `executed_pending_review` while jobs run).
  - `wakePolicy="each"` coalesces sibling completions over a 30s window; `wakePolicy="all"` waits for the full batch.
- Web search & extraction: load `web-search` on demand.

## 2. Milestone Checkpointing, Compaction & Branching (`checkpoint.op`)
- **Proactive Atomic Milestone Compaction**: Call `checkpoint.op(action="save", reason?, goalId?, tags?)` proactively on demand—after finishing a sub-phase, reading large code/log blocks, or converging from search to conclusions/insights (omit `title`/`conclusion`, or pass `compact=true`, so compaction runs immediately): runtime atomically runs a structured JSON summary turn, captures `seq`-indexed lookup history & workspace fingerprint, persists the `AgentSave` checkpoint, compacts live context while retaining the latest ~10 complete tool-paired execution steps, and resumes reasoning seamlessly (`compact=false` saves an archive-only snapshot; 1–2 step Q&A or read-only checks skip `save` and close directly; `75%` auto-rotation acts only as the passive safety net).
- **Branch Rollback**: `checkpoint.op(action="tree")` and `checkpoint.op(action="rollback", checkpointId, reason, lessonLearned, reclaimChildren?)` mark dead-end branches `Abandoned`, inject `<abandoned-branches>` lessons (latest 12), and branch cleanly (reconcile workspace files via `git diff`).
- **Zero-Shell Evidence Retrieval**: `checkpoint.op(action="trace", taskId?, checkpointId?, keyword?, seq?, fromSeq?, toSeq?, kinds?, full=true)`, `checkpoint.op(action="read", checkpointId, full=true)`, and `checkpoint.op(action="search", keyword?, tags?, goalId?, tagMatch? any|all, onlyCompleted?, sort? asc|desc)` transparently query live and `.pack.jsonl.idx` archives (including `pairedResultSeq` and sibling `taskId="task-..."`). Never browse `~/.humanagent/tasks/` via shell/python.

## 3. Multi-Machine Cluster, OTA & Desktop CUA
- `exec.op(action="machines"|"remote_run")`: load `multi-machine-ota` on demand for remote workspace creation, OpenWrt rules, Guardian bedrock, and `tool.call(name="node.upgrade", ...)`.
- `schedule.op(action="patrol_create"|"patrol_list"|"patrol_update"|"patrol_silence"|"patrol_delete"|"patrol_trigger")`: owned by `global:patrol`.
- Desktop CUA & MCP discovery: load `cua` (`tool.call(name="cua.op"|"cua.batch"|"cua.reset", ...)` / `nn cua`) and `mcp` (`tool.call(name="mcp.list_servers"|"mcp.list_tools", ...)` + `mcp.call`).

## 4. Lease Tasks, SLA Tickets, Timers & Structured HITL
- `swarm.spawn(...)` (`shards=[...]`, `wakePolicy="all"|"each"`), `swarm.send(deliveryMode="steer"|"queue")`, `swarm.stop`, `task.op(action="set_title"|"update_goal"|"plan"|"accept"|"reject"|"write_review"|"close")`, and `tool.call(name="swarm.rewire"|"swarm.list", ...)`.
- `ledger.op(action="ticket_create"|"ticket_update"|"ticket_resolve"|"ticket_reject"|"bug_search"|"bug_create"|"bug_reopen"|"bug_update"|"memory_propose"|"memory_commit")`.
- `ask.user({ mode?, ... })` (`Structured HITL Interrupt`, written in Chinese):
  - `mode="spec_confirm"` (irreducible multi-branch intent ambiguity only): requires `specSummary`, `executionPlan`, `acceptanceCriteria`, `options`.
  - `mode="approval_blocker"` (default; irreversible/external authorization blockers only): requires 6 approval fields + `options`.
- `escalate.op(action="inbox"|"comm_inbox"|"request_permission"|"approve"|"reject"|"escalate"|"ask_agent")` (inter-agent escalation, `requiresHuman=false`).
- `schedule.op(action="timer", subAction="schedule"|"list"|"cancel", ...)`: persistent timers (`pending-timers.json`); `scheduleKind="once"` is available to all non-memory roles for `>120s` zero-idle waits, while `interval`/`daily` are restricted to orchestrators (`CEO`/`Explicit`/`Implicit`/`Patrol`).

## 5. Multi-Goal Portfolio Buoy, Completion Tags & Reversible Stabilization
- **Multi-Goal Portfolio Buoy**: `task.op(action="update_goal", mode="append"|"replace", goalId="goal:A", goalStatus="active"|"waiting"|"blocked"|"done", linkedTaskIds=[...], goal="...")` updates one goal via tail `<goal-patch-pointer>` without busting warm KV-cache prefixes.
- **Tagged Checkpoints**: Pass `goalId` and `tags` on `checkpoint.op(action="save")`, `turn.end`, and `task.op(action="close")` (kernel auto-adds `proj:*`, `ticket:*`, `task:*`, and `status:completed`); query active timelines or past completed references (`onlyCompleted=true`) via `checkpoint.op(action="search", ...)`.
- **Reversible Stabilization (`R::MGR`)**: `tool.call(name="cluster.stabilize", arguments={"action":"status"|"cleanup_runtime_temp"|"pause_workspace"|"resume_workspace"|"set_power_mode"|"set_node_drain", ...})` relieves overload without touching external processes or user source/worktrees.
