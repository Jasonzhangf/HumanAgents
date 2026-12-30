---
name: internal-tools
description: "Durable Agent single-table tool catalog: direct hot primitives, action-parameterized *.op family tools, async offloading, checkpoints, swarm board, and HITL."
disable-model-invocation: false
user-invocable: true
---

# HumanAgent Single-Table Action-Parameterized Tool Catalog

Call built-in tools directly—never shell out to inspect `~/.humanagent/*.json` or `~/.agents/skills/`. Every model-exposed capability is generated from a **single declarative table (`OPERATION_CONTRACT_TABLE`)** without arbitrary 20-tool caps, combining high-frequency direct primitives with unified `action`-parameterized `*.op` family tools (filtered pre-sampling per role by `RoleSurfaceMask`, with `tool.call(name="...", arguments={...})` preserved for backward compatibility).

## 0. Unified Single-Table Family Tool Reference (`*.op`)

| Family Tool | `action` Enum Values | Key Parameters & Notes |
| --- | --- | --- |
| `fs.op` | `read`, `read_batch`, `read_image`, `write`, `edit`, `multi_edit`, `regex_replace` | `path`, `paths`, `params` (companions direct `read_file`, `read_image`, `write_file`, `edit_file`) |
| `code.op` | `query`, `search`, `symbols`, `calls`, `value_flow` | `query` (`literal` default; set `params.regex: true` for regex), `symbol`, `scope`, `file`, `limit` |
| `exec.op` | `run`, `remote_run`, `status`, `cancel`, `set_timeout`, `machines` | `command`, `device`, `jobId`, `timeoutSecs` (`15..3600`, default `600`), `managed` (`>12s` detaches) |
| `swarm.op` | `spawn`, `send`, `comm`, `list`, `read`, `post`, `board`, `model`, `rewire`, `stop` | `taskId`, `text`, `mentions`, `params` (companions direct `swarm.spawn`, `swarm.send`, `swarm.stop`) |
| `task.op` | `set_title`, `update_goal`, `plan`, `accept`, `reject`, `write_review`, `close` | `taskId`, `title`, `mode`, `goal`, `goalId`, `linkedTaskIds`, `outcome`, `summary`, `userReply`, `steps` |
| `user.op` | `reply`, `present`, `ask`, `habits_read`, `habits_save` | `message`, `params` (companions `user.reply`, `user.present`, `ask.user`; `habits_save` is `global:ceo`-only) |
| `escalate.op` | `ask_agent`, `request_permission`, `approve`, `reject`, `escalate`, `inbox`, `comm_inbox` | `taskId`, `question`, `options`, `reason`, `grantWriteScope`, `rememberForProject` (90d Tier-1 TTL) |
| `checkpoint.op` | `save`, `rollback`, `load`, `read`, `trace`, `tree`, `search`, `edit`, `prune` | `checkpointId`, `title`, `conclusion`, `verifiedFacts`, `nextGoal`, `goalId`, `tags`, `onlyCompleted`, `keyword`, `seq`, `full`, `compact` |
| `ledger.op` | `bug_search`, `bug_create`, `bug_reopen`, `bug_update`, `ticket_create`, `ticket_update`, `ticket_resolve`, `ticket_reject`, `memory_commit`, `memory_propose` | `bugId`, `bugIds`, `ticketId`, `projectId`, `goalId`, `tags`, `severity`, `kind`, `title`, `summary` |
| `schedule.op` | `timer`, `patrol_status`, `patrol_subscribe`, `patrol_unsubscribe`, `patrol_create`, `patrol_list`, `patrol_update`, `patrol_silence`, `patrol_delete`, `patrol_trigger` | `subAction` (`schedule`\|`list`\|`cancel`), `scheduleKind` (`once`\|`interval`\|`daily`), `delaySecs`, `jobId` |
| `gov.op` | `charter_read`, `charter_update`, `policy_manage`, `cluster_stabilize`, `workspace_create`, `qqbot_send` | `params` (dual-authority `.agents/CHARTER.md`, reversible overload relief, workspace onboarding, QQ gateway) |
| `media.op` | `browser_nodes`, `browser_op`, `browser_takeover`, `image_generate`, `file_deliver`, `file_hub`, `file_sync`, `node_upgrade`, `vault_request_credential` | `params` (browser bridge, image generation, ZTerm delivery/File Hub/sync, silent cluster OTA) |
| `mobile.op` | `vscreen_create`, `vscreen_destroy`, `vscreen_launch_app`, `vscreen_observe`, `vscreen_act`, `vscreen_status`, `android_list_apps`, `android_a11y`, `android_browser_search`, `android_export_visible` | `params` (PDP-gated Android VirtualDisplay & local `:10088` device bridge) |
| `desktop.op` | `cua_op`, `cua_batch`, `cua_reset` | `params` (native macOS Computer Use for `SUB_WORKER` / `TECH_MASTER`; load `cua` skill on demand) |
| `mcp.op` | `call`, `list_servers`, `list_tools`, `list_resources`, `read_resource`, `list_events`, `events_list_subscriptions`, `events_manage` | `params` (companions direct `mcp.call` for external MCP servers only; load `mcp` skill on demand) |
| `evo.op` | `evolution_inspect`, `evolution_stage`, `evolution_transition`, `evolution_retrospective`, `override_manage`, `override_telemetry`, `plugin_inspect`, `plugin_stage`, `plugin_rehearse`, `plugin_promote`, `plugin_rollback`, `upgrade_request`, `upgrade_inbox_list`, `upgrade_triage` | `params` (`upgrade_request` intake open to all roles; staging/promotion gated to `TECH_MASTER`) |

## 1. Files, Multimodal Inspection, Code Intel & Async Job Offloading
- Direct primitives & batch ops: `read_file`, `read_image`, `write_file`, `edit_file`, `fs.op(action="read_batch"|"multi_edit"|"regex_replace", ...)`, and `code.op`.
- Unified Managed Execution (`exec.op` and `mcp.call`):
  - Single-track offloading: `<= 12s` returns inline; `> 12s` (or `managed=true`; minimum `timeoutSecs` is `15s`) auto-detaches into a persistent `ManagedExecJob` (`jobId`, default `600s`, max `3600s`; daemon restarts reconcile unfinished groups as `InterruptedByRestart`).
  - Adjust or inspect via `exec.op(action="set_timeout"|"cancel"|"status", ...)`.
  - When `autoDetached: true` returns and no independent parallel work remains, yield immediately via `turn.end(outcome="succeeded", deliveryOutcome="handed_off", summary="...")` (never `sleep`-poll or mark `executed_pending_review` while jobs run).
  - `wakePolicy="each"` coalesces sibling completions over a 30s window; `wakePolicy="all"` waits for the full batch.
- Web search & extraction: load `web-search` on demand.

## 2. Stage-Progress Saving, Compaction & Branching (`checkpoint.op`)
- **Proactive Stage-Progress Save & Compaction**: Call `checkpoint.op(action="save", title, conclusion, verifiedFacts, nextGoal, goalId?, tags?)` proactively to save stage progress in-place during your own task (NOT cross-agent handoff)—after finishing a sub-phase, reading large code/log blocks, before switching from exploration to edits/spawns, or when `<checkpoint-pacing-hint>` appears (passing structured fields resets live context immediately in 0 extra LLM turns; omitting `title`/`conclusion` with `reason="..."` triggers an atomic LLM JSON summary turn): runtime maintains a path-keyed read/write file working-set index, retains the latest ~10 complete tool-paired steps (folding older oversized tool outputs), and continues your task seamlessly (`compact=false` saves an archive-only snapshot; 1–2 step Q&A skips `save`; `75%` auto-rotation acts only as the passive safety net).
- **Branch Rollback**: `checkpoint.op(action="tree")` and `checkpoint.op(action="rollback", checkpointId, reason, lessonLearned, reclaimChildren?)` mark dead-end branches `Abandoned`, trigger one-strike revocation of active project Tier-1 learned permissions, inject `<abandoned-branches>` lessons (latest 12), and branch cleanly.
- **Zero-Shell Evidence Retrieval**: `checkpoint.op(action="trace", taskId?, checkpointId?, keyword?, seq?, fromSeq?, toSeq?, kinds?, full=true)`, `checkpoint.op(action="read", checkpointId, full=true)`, and `checkpoint.op(action="search", keyword?, tags?, goalId?, tagMatch? any|all, onlyCompleted?, sort? asc|desc)` transparently query live and `.pack.jsonl.idx` archives (including `pairedResultSeq` and sibling `taskId="task-..."`). Never browse `~/.humanagent/tasks/` via shell/python.

## 3. Swarm Board Roster Aliases, Lease Tasks, Tickets, Timers & HITL
- **Swarm Board & DAG**: `swarm.spawn(...)` (`shards=[...]`, `wakePolicy="all"|"each"`) auto-assigns short aliases (`@leader`, `@w1`, `@w2`, `@reviewer`) and posts initial division-of-labor on the board. Peers receive KV-cache-safe `<swarm-board-delta>` updates, post notes via `swarm.op(action="post", params={"kind":"note","text":"..."})`, coordinate via `@alias` mentions across any `kind` (mentions of closed peers auto-route to `@leader`; fenced/inline code and emails are ignored), inspect via `swarm.op(action="board", params={"includeRoster":true})`, and rewire via `swarm.op(action="rewire", ...)`.
- **Ledger & Goal Portfolio**: `ledger.op` validates `goalId <-> targetTaskId / linkedTaskIds` consistency against `<task-portfolio-ledger>`; `task.op(action="update_goal", mode="append"|"replace", goalId="goal:A", linkedTaskIds=[...], goal="...")` updates one goal via `<goal-patch-pointer>`.
- **Structured HITL (`ask.user`, written in Chinese)**:
  - `mode="spec_confirm"`: irreducible multi-branch intent ambiguity or 1-time Turbo soft cross-workspace confirmation (`specSummary`, `executionPlan`, `acceptanceCriteria`, `options`).
  - `mode="approval_blocker"`: irreversible/external blockers (6 approval fields + `options`).
- **Timers & Reversible Stabilization**: `schedule.op(action="timer", subAction="schedule"|"list"|"cancel", ...)` (`once` for all non-memory roles on `>120s` waits; `interval`/`daily` for orchestrators); `gov.op(action="cluster_stabilize", params={"action":"status"|"cleanup_runtime_temp"|"pause_workspace"|"resume_workspace"|"set_power_mode"|"set_node_drain", ...})` relieves overload reversibly.
