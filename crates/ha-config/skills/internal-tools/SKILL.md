---
name: internal-tools
description: "Durable Agent tool catalog: Progressive Disclosure, Sync-to-Async offloading, Context Checkpoints, Structured HITL, and Invalid Action Masking."
disable-model-invocation: false
user-invocable: true
---

# HumanAgent Durable Runtime Tools Guide

已有内置工具时优先直接调用，不改用 `shell` 探测 `~/.humanagent/*.json` 或 `~/.agents/skills/`。动作空间遵循 `tool-schema-v2` 通用直调原语（含一级工具 `plan.update` 以及 `read_file`、`write_file`、`edit_file`、`code.op`、`exec.op`、`user.reply`、`user.present`、`ask.user`、`task.close`、`task.op`、`turn.end`、`checkpoint.op`、`swarm.spawn`、`swarm.send`、`swarm.stop`、`escalate.op`、`ledger.op`、`schedule.op`、`mcp.call`、`qqbot.send`；独立读查直接走原生并行工具调用，不再经 `tool_help` 或 micro-DAG 包装）与 `Invalid Action Masking`（采样前按角色掩码物理屏蔽越权动作）。

## 1. 文件、代码检索与异步卸载（`Sync-to-Async Job Offloading`）
- `read_file` / `write_file` / `edit_file` & `code.search` / `code.symbols` / `code.calls` / `code.value_flow` / `code.query`
- `read_image({ path })`（单次多模态读图，后续轮次保留路径占位保护 KV-Cache）& `image.generate(...)`（详见 `image-generation` Skill）
- 统一长耗时托管引擎（覆盖 `exec_command`、`remote.exec`、`browser.takeover`、`browser.op`、`mcp.call`、`cua.op`/`cua.batch`、`image.generate`、`node.upgrade`、`file.deliver(send)`、`file.hub(put|pull)`、`file.sync(publish|pull)`、`vscreen.create`/`launch_app`/`observe`/`act`）：
  - 单轨卸载引擎：`<= 12s` 内联同步返回；`> 12s`（或显式传 `managed=true`；请勿传 `timeoutSecs=5` 试图脱管，最小总超时 `15s`）自动卸载为持久化 `ManagedExecJob` 返回 `jobId` 与超时上限（默认 `600s`、最大 `3600s`；守护进程重启后未完进程组自动标记 `InterruptedByRestart` 并对账唤醒）。
  - 运行中可通过 `exec.set_timeout({ jobId, timeoutSecs })` 调整超时（或 `exec.cancel({ jobId })` 取消）；唤醒后通过 `exec.status({ jobId })` 读取状态与 `logTail`。
  - 返回 `autoDetached: true` 且无其他独立动作时，立即调用 `turn.end(outcome="succeeded", deliveryOutcome="handed_off", summary="...")` 执行 `Run-to-Yield` 让出槽位（在途作业未完时严禁传 `executed_pending_review` 或原地 `sleep`/轮询）。
  - `wakePolicy="each"`（默认）对同任务并发兄弟作业启用 30s 合并唤醒窗；传 `wakePolicy="all"` 等整批完成一次性唤醒。
- 联网检索与浏览器：按需读取 `web-search` Skill。

## 2. 上下文检查点与分支回溯（`Context Checkpointing & Branching`）
- **水位感知与主动交接 Check-in**：每轮工具返回尾部 `[执行信息 | ... | 上下文=X%(...)]` 会报告实时上下文水位，并在 `>=45%`（提醒）/`>=62%`（紧急）或 Worker 长链多步（`>=15` 步且 `>=30%`）时显式提示主动压缩。每当工作阶段告一段落或达到水位阈值时，主动调用 `checkpoint.op(action="save", title, conclusion, verifiedFacts, artifacts?, nextGoal?)` 提交高质量交接（1–2 步简单问答或只读查询无需额外 save，直接 `turn.end`/`task.close` 收口即可）。
- `checkpoint.op(action="save", title, conclusion, verifiedFacts, artifacts?, nextGoal?)`：生成四段式交接 checkpoint（事实核定总结与 `verifiedFacts`/`artifacts`、系统自动从流水提取的带 `seq` 文件/代码/命令查询历史、回查说明、以及 `trace`/`read` 查询命令），并保留项目/任务目标与最近已完成的几步（默认 3 步，`CheckpointTail` 持久化，跨重启保留），配合 `Context-Pressure Checkpoint Rotation`（默认 `75%` 水位）自动兜底释放窗口。在 `>=5` 次工具调用后禁止空泛保存（`verifiedFacts` 为空且 `conclusion` 过短会被拒绝）。
- `checkpoint.op(action="tree")` / `checkpoint.op(action="rollback", checkpointId, reason, lessonLearned, reclaimChildren?)`（兼容旧别名 `"load"`）：探索受阻时标记旧分支为 `Abandoned` 并从祖先节点分出新分支；仅注入精简 `<abandoned-branches>` 教训（最近 12 条），不自动回滚工作区磁盘文件，需配合 `git diff` 对齐。
- `checkpoint.op(action="trace", taskId?, checkpointId?, keyword?, seq?, fromSeq?, toSeq?, kinds?, full=true)` / `checkpoint.op(action="read", checkpointId, full=true)` / `checkpoint.op(action="search", keyword)`：压缩后需要搜证或核对精确行号、命令与报错原文时，优先先看交接中的查询历史与已核验事实，再用 `trace` 按 `keyword`/`seq`/`kinds` 回查流水（按 `tool.call` 的 `seq` 回读会自动附带 `pairedResultSeq`，支持 `.pack.jsonl.idx` 冷归档透明回读）；查兄弟/前任任务流水直接传 `taskId="task-..."`，禁止用 shell/python 手翻 `~/.humanagent/tasks/`，禁止盲猜或重复通读/重跑重型命令。

## 3. 多机集群、排空热升级与桌面感知（`Cluster, Staged Drain OTA & CUA`）
- `exec.op(action="machines" | "remote_run")`（对应底层 `remote.machines` / `remote.exec`）：完整跨机与 `Staged Drain OTA` / `LKG Rollback` 规范按需读取 `multi-machine-ota` Skill。
- `node.upgrade({ nodeId, onlySilentPlatforms?, force?, restart? })` / `workspace.create(...)`
- `file.deliver` / `file.hub` / `file.sync`（跨端投递与增量同步，详见 `zterm-file-delivery` Skill）
- `patrol.create` / `patrol.list` / `patrol.update` / `patrol.silence` / `patrol.delete` / `patrol.trigger`（归属 `global:patrol` `Dual-Track Reconciliation Sentinel` 单例，与串行 `global:memory` 共享低优先后台容量）
- `browser.nodes()` / `browser.op(...)` / `browser.takeover(...)` / `vault.request_credential(...)`
- 原生 macOS 桌面 CUA（`cua.op` / `cua.batch` / `cua.reset`）：通过 `Invalid Action Masking` 仅向 `Scoped Leaf Worker` 与 `TechMaster` 开放；Coordinator / Orchestrator 需委托 `Worker` 执行 GUI/AX/截图任务。

## 4. 租约任务、跨项目 SLA Ticket、定时器与结构化 HITL 中断
- `scope.status()` / `board.read()` / `session.list()` / `task.inspect({ taskId })`（显式停滞探针 `InspectStall`） / `comm.send` / `comm.inbox({ seqs?, sinceSeq?, fromAgent?, keyword?, compact?, full?, offset?, limit?, charOffset?, charLimit? })` / `inbox.list`（别名 `inbox.read`，支持 `ids`/`category`/`status`/`priority`/`keyword`/`refTaskId` 批量直读与防溢写分页；禁 shell 手翻 `agent-inbox.json` 或 `.ha-tmp/spills/`）
- `task.create(...)` / `swarm.spawn(...)` / `swarm.send(deliveryMode="steer"|"queue")` / `swarm.rewire` / `swarm.stop` / `task.handoff` / `task.resume` / `task.close`
- `ticket.create({ projectId, kind, title, description, bugIds?, assigneeAgentKey? })` / `ticket.list` / `ticket.update` / `ticket.resolve` / `ticket.reject`
- `review.write_report({ content, title? })`（仅独立只读 Reviewer 签发版本绑定 `.md` 报告）
- `bug.search` / `bug.create` / `bug.reopen` / `bug.update`
- `ask.user({ mode?, ... })`（`Structured HITL Interrupt`）：
  - `mode="spec_confirm"`（仅真实需求歧义或方案权衡）：必填 `specSummary`、`executionPlan`、`acceptanceCriteria`、`options`。
  - `mode="approval_blocker"`（默认，仅不可逆高危或必须人类授权的阻塞）：必填 6 项审批要素与 `options`。
- `permission.request` / `approval.approve` / `approval.reject` / `approval.escalate` / `ask.agent`（内部 Agent 间请示，`requiresHuman=false`） / `plan.update` / `turn.end`
- `timer.schedule(...)` / `schedule.op(action="timer", ...)`：持久化定时器（跨重启保留于 `pending-timers.json`）。所有非记忆角色（含 `Worker`/`Reviewer`/`Auditor`/`TechMaster`）均可为自身任务创建、查看与取消一次性延迟唤醒（`scheduleKind="once"`，用于 `>120s` 零空转等待）；`interval`/`daily` 周期调度仅限 `CEO`/`Explicit`/`Implicit`/`Patrol` 编排角色。
- **Swarm Board 中断分级**：`kind="note" | "progress"` 静默落盘不唤醒；仅 `kind="question" | "blocker" | "status"` 触发事件唤醒。
