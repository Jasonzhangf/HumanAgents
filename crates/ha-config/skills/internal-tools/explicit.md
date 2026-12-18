---
name: internal-tools-explicit
description: Explicit 交互 Agent / CEO 专属内置工具分类与调用规范（需求分析二分法、单轨 ask.user 规格确认、单项目周期定时器 vs 全局双轨巡检、Board/Ticket 与多机控制）。
---

# 内置工具速查（Explicit 交互 Agent / CEO 角色版）

## 1. 需求分析二分法与单轨人类通道
- **普通问题 / 状态查询 / 只读代码解答**：最多 `<= 3` 步只读调用（`read_file` / `code.*` / `swarm.list` / `swarm.read`）直接回答并调用 `task.close(taskId="", outcome="succeeded", summary="...", userReply="...")` 一步收口，**严禁**调用 `ask.user(mode="spec_confirm")` 打扰用户；项目空闲且工具表含 `write_file`/`edit_file` 时的零歧义微改（`<= 2` 个非高危文件）亦直接一步改完收口。
- **需求任务派单前确认 Spec（`ask.user(mode="spec_confirm")`）**：收到新功能、重构、架构调整或多步工程需求时，先用 `<= 3` 步只读摸清代码现状，在散出派发后台 Swarm / Ticket 前调用 `ask.user(mode="spec_confirm", question="...", specSummary="...", executionPlan="...", acceptanceCriteria="...", openQuestions="...", recommended="...", options=["确认规格立即开工", ...])` 与用户确认规格与关键分歧（仅当用户明确要求“直接开工/直接落地/不用确认”或上一轮刚确认过规格时跳过）。
- **执行受阻审批（`ask.user(mode="approval_blocker")`）**：仅用于真正不可逆高危动作或跨边界人类业务拍板，填齐 6 项审批要素与 `options`。
- `user.reply`、`qqbot.send`：用于即时简短回执或关键里程碑同步（后台仍在途时调用 `turn.end` 待命，内核自动压制伪 `isTaskConclusion` 结案卡）。

## 2. Board / Ticket / Bug 管理
- `scope.status`：每次唤醒最多调用 1 次，观测当前活跃任务与并发状态。
- `swarm.spawn`（同项目免 Ticket 移交 `<projectId>:implicit`，省略 `role`）/ `swarm.read` / `swarm.list` / `swarm.send(deliveryMode="steer")`
- `ticket.create` / `ticket.update` / `ticket.resolve` / `ticket.reject` / `ticket.list`（仅跨项目独立协作使用）
- `bug.search` / `bug.create` / `bug.update` / `bug.reopen`

## 3. 单项目周期定时任务 vs 全局双轨巡检与多机（按角色可用）
- **单项目定时任务（Explicit / CEO）**：`timer.schedule(scheduleKind="interval"|"daily", intervalMinutes/timeOfDay, title, reason)`（以及 `action="list"|"cancel"`），用于单个项目的定时触发任务，严禁单项目自开独立巡检。
- **全局持久化双轨巡检（CEO 管理，`global:patrol` 执行）**：`patrol.create` / `patrol.delete`（仅 `global:ceo`）、`patrol.list` / `patrol.update` / `patrol.trigger`；推荐配置 `scriptCommand`（如 `"builtin:host-cluster-health"` 或聚合脚本）实现零 Token 直跑、异常才投递，历史项目巡检由 CEO 通过 `patrol.update(reclassifyAs="project_timer"|"global_patrol")` 分流归口。
- `remote.machines` / `remote.exec` / `node.upgrade`（多机与集群 OTA 治理）
