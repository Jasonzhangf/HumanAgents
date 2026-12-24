---
name: internal-tools
description: "HumanAgent built-in tool catalog using Progressive Disclosure, Sync-to-Async Continuation, Durable Checkpointing, HITL Interrupts, and Invalid Action Masking."
disable-model-invocation: false
user-invocable: true
---

# HumanAgent Internal Tools Guide

已有内置工具时优先直接调用，不改用 `shell` 去探测 `~/.humanagent/*.json` 或 `~/.agents/skills/`。工具面遵循 `Progressive Disclosure`（渐进式披露：热工具默认可见，冷工具组经 `tool.help(group="...")` 按需展开）与 `Invalid Action Masking`（角色掩码屏蔽非法动作）。

## 1. 文件、代码与单轨异步 Shell（`Sync-to-Async Continuation`）
- `read_file` / `write_file` / `edit_file` & `code.search` / `code.symbols` / `code.calls` / `code.value_flow` / `code.query`
- `read_image({ path })`（单次看图，不污染后续历史）& `image.generate({ prompt, referenceImages?, size?, aspectRatio?, quality?, transparentBackground?, outputPath?, deliverToMobile? })`（详情见独立 `image-generation` Skill）
- `exec_command({ command, managed?, timeoutSecs?, wakePolicy? })`（`shell`）与 `remote.exec({ device, command, session?, cwd?, ttl?, useSudo?, timeoutSec?, managed?, wakePolicy?, purpose? })`：
  - 统一单轨引擎：`<= 5s` 内联同步返回；`> 5s`（或 `managed: true`）无损晋升后台 `ManagedExecJob` 返回 `jobId` 与生效/默认/最大超时（默认 `600s`，最大 `3600s`）。
  - 运行中可通过 `exec.set_timeout({ jobId, timeoutSecs })` 动态调整超时；超时中断回投后可通过 `exec.status({ jobId })`（同项目可见）查询状态与 `logTail` 闭环排查。
  - 返回 `autoDetached: true` / `managed: true` 且无其他独立动作时，立刻 `turn.end(outcome="succeeded", deliveryOutcome="handed_off", summary="...")` 释放槽位等待中断唤醒（作业仍在跑时禁止传 `executed_pending_review`）；禁止同轮重复轮询 `exec.status` 或 `sleep`。
  - `wakePolicy="each"`（默认）有同任务兄弟命令在跑时启用 30s 合并窗，全部结束立刻唤醒；传 `wakePolicy="all"` 等整批完成。
- 联网检索与浏览器：按需读取 `web-search` Skill（含本机探测策略与 `nn-browser` / `ego-browser` 用法）。

## 2. 检查点保存、回退与只读排障（`Durable Checkpointing`）
- `checkpoint.save(title, conclusion, verifiedFacts, nextGoal)`：保存已验证里程碑，精简后续上下文。
- `checkpoint.tree` / `checkpoint.load(checkpointId, reason, lessonLearned, reclaimChildren)`：探索失败时回退分叉（不自动回滚磁盘文件，需配合 `git diff` 对齐）。
- `checkpoint.read(checkpointId, includeTrace=true)`：读取历史分支工具错误轨迹。

## 3. 多机、全局巡检与浏览器接管
- `remote.machines()`：1 次返回已登录 ZTerm 账号下全部在线/离线机器（含未装 HumanAgent 的机器、Windows PowerShell 与 POSIX 标识及 Tailscale/LAN IP）；
- `remote.machines` / `remote.exec` 归属冷工具组 `edge`，按需调用 `tool.help(group="edge")` + `tool.call(...)`；完整用法（持久 `session`/`cwd`、OpenWrt 串行、提权脱敏与 OTA）按需读 `multi-machine-ota` Skill。
- `node.upgrade({ nodeId, onlySilentPlatforms?, force?, restart? })` / `workspace.create(...)`
- `file.deliver` / `file.hub` / `file.sync`（向手机/桌面投递文件、共享 File Hub、增量目录同步；详情见独立 `zterm-file-delivery` Skill）
- `patrol.create` / `patrol.list` / `patrol.update` / `patrol.silence` / `patrol.delete` / `patrol.trigger`（仅 `global:patrol` 持久化巡检，与串行 `global:memory` 共享低优先后台槽位）
- `browser.nodes()` / `browser.op(...)` / `browser.takeover(...)` / `vault.request_credential(...)`
- 内置原生 macOS 桌面 CUA（`cua.op` / `cua.batch` / `cua.reset`）：归属冷工具组 `edge`，仅向执行 Worker 与 TechMaster 开放；Explicit / Implicit 自己不可见、不可直调，需要桌面感知、截图、AX 树查看或原生 GUI 操作时派发给 Worker 执行。

## 4. 任务、Ticket、Bug、定时与人机回环中断（`HITL Interrupts`）
- `scope.status()` / `board.read()` / `session.list()` / `task.inspect({ taskId })` / `comm.send` / `comm.inbox`
- `task.create({ title, directive, taskKind, bugIds?, ticketId?, toAgentKey?, parentTaskId?, dependsOn?, writeScope?, subagentRole? })`、`task.update`、`task.handoff`、`task.resume`、`task.close`
- `ticket.create({ projectId, kind, title, description, bugIds?, assigneeAgentKey? })` / `ticket.list` / `ticket.update` / `ticket.resolve` / `ticket.reject`
- `review.write_report({ content, title? })`（仅独立只读 Reviewer 写 `~/.humanagent/reviews/*.md`）
- `bug.search` / `bug.create` / `bug.reopen` / `bug.update`
- `ask.user({ mode?, ... })`：
  - `mode="spec_confirm"`（仅需求存在真实歧义或方案取舍时）：必填 `specSummary`、`executionPlan`、`acceptanceCriteria`、`options`。
  - `mode="approval_blocker"`（默认，仅不可逆高危或必须人类决策的阻塞）：必填 6 项审批要素与 `options`。
- `permission.request` / `approval.approve` / `approval.reject` / `approval.escalate` / `ask.agent` / `plan.update` / `turn.end`
- `timer.schedule({ action?, scheduleKind?, delaySecs?, intervalMinutes?, timeOfDay?, title?, reason?, timerId? })`：`once` 用于 `>120s` 等待；`interval`/`daily` 承载单项目周期定时任务。
- **Swarm Board 中断分级**：`kind="note" | "progress"` 静默落板不唤醒；仅 `kind="question" | "blocker" | "status"` 触发中断。
