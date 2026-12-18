---
name: internal-tools
description: HumanAgent 全量内置内核工具速查与零探路规范（覆盖文件/代码检索、多机与全局双轨巡检、浏览器串流接管、单轨异步执行、任务与 Ticket 编排、需求规格确认与轮次收口）。
---

# HumanAgent Internal Tools Guide

严禁在已有对应内置工具时改用 `shell` 去翻 `~/.humanagent/*.json`、`ls ~/.agents/skills/` 或探测 `humanagent-rs`/`zterm` CLI。直接按分类调用内置工具：

## 1. 工作区、代码与单轨 Shell 工具
- `read_file({ path })` / `write_file({ path, content })` / `edit_file({ path, oldText, newText })`
- `exec_command({ command, managed?, timeoutSecs?, wakePolicy? })`（别名 `shell`）：统一单轨工作区命令执行（仅用于构建、测试、git 或无专用内置工具的动作）。默认走 **`5s` 短快窗**：`5s` 内结束直接内联同步返回（零日志落盘开销）；超过 `5s`（或显式传 `managed: true` 跳过快窗 `0ms` 直转）**不杀进程、无损晋升**为后台 `ManagedExecJob` 并返回 `jobId` 与 `initialPreview`。
- `exec.status({ jobId?, tailLines? })` / `exec.cancel({ jobId, reason? })`：跨轮次只读诊断快照或主动取消后台作业（**严禁在同一轮对 `Running` 作业重复调用 `exec.status` 空转轮询**，内核 `EXEC_STATUS_POLL_TABLE` 会直接拦截）。
- `code.search` / `code.symbols` / `code.calls` / `code.value_flow` / `code.query`：代码结构与调用链检索。
- 联网搜索与网页正文提取：不再使用单独内核工具壳，读取上下文 `## Local Browser & Web Search Environment` 探测结果后，按 `web-search` / `nn-browser` / `ego-browser` Skill 通过 `exec_command` 调用本机浏览器执行。

## 2. 多机运维、远端项目、全局双轨巡检与浏览器工具
- `remote.machines()`：1 次枚举全部 ZTerm 在线设备、集群 Peer 与本地密码保险箱脱敏状态。
- `remote.exec({ device, command, useSudo?, managed?, timeoutSec?, wakePolicy?, purpose? })`：经 ZTerm 统一单轨远端命令执行（支持保险箱自动提权脱敏；同样采用 **`5s` 短快窗直返 + 超窗无损转后台 `ManagedExecJob`**，已知长命令可传 `managed: true` 立即返回 `jobId`）。
- `workspace.create({ cwd, name?, projectName?, createIfMissing?, machineId?, machineName? })`：CEO 专用，注册本地或远端项目并生成 `<projectId>:explicit`。
- `patrol.create`（仅 `global:ceo`） / `patrol.list` / `patrol.update` / `patrol.silence` / `patrol.delete`（仅 `global:ceo`） / `patrol.trigger`：管理全局单例持久化巡检（`global:patrol`）。支持双轨执行：配置 `scriptCommand`（如 `"builtin:host-cluster-health"` 或聚合签到/资源/多服务器检查脚本）后，例行周期由内核零 Token 直跑脚本，仅退出码非 0 或输出 `"status":"alert"` 时唤醒 `global:patrol` 诊断，并每 `activeSweepEveryNRounds` 轮逐项目低频主动巡检（与 `global:memory` 共享 `<= 2` 后台并发，前台繁忙自动压降让路）。CEO 可通过 `patrol.update(reclassifyAs="project_timer"|"global_patrol")` 归口历史项目级巡检。
- `node.upgrade({ nodeId, onlySilentPlatforms?, force?, restart? })`：单节点或全集群静默 OTA 升级。
- `browser.nodes()` / `browser.op({ device?, sessionId, op, ... })` / `browser.takeover({ device?, sessionId, reason, waitForResume? })`：本机或远端浏览器自动化与串流内人工接管。
- `vault.request_credential({ device, username?, reason?, ... })`：缺少凭据时弹窗请用户本地录入并保存。

## 3. 任务、Ticket、Bug、单项目定时任务与协作工具
- `scope.status()` / `board.read()` / `session.list()` / `checkpoint.read()`：查询已注册项目、任务看板与检查点。
- `task.create({ title, directive, taskKind, bugIds?, ticketId?, toAgentKey?, parentTaskId?, dependsOn?, writeScope?, subagentRole? })`：创建任务或子任务（顶层派发必填 `taskKind`：`simple`/`fast`/`search` 免挂单，`debug`/`dev`/`work` 须挂有效 `bugIds`；`subagentRole="reviewer"` 仅在 `L1`/`L2` 工程任务全部切片完成后结项时派发单次独立审查者）。
- `task.update` / `task.handoff` / `task.inspect` / `task.resume` / `task.close`：任务生命周期管理。
- `ticket.create({ projectId, kind, title, description, bugIds?, assigneeAgentKey? })` / `ticket.list` / `ticket.update` / `ticket.resolve` / `ticket.reject`：跨项目 Ticket ERP 协作（`kind` 严禁填模糊 `task`；`L1`/`L2` 工程单 `ticket.resolve` 校验结项 `.md` Review 回执，作废/重复走 `ticket.reject`）。
- `review.write_report({ content, title? })`：独立只读 Reviewer 专属工具，将独立 Markdown 审查报告写入 `~/.humanagent/reviews/*.md` 并返回 `reportPath`（供 `turn.end` 签发不可伪造的 `ReviewReceipt`）。
- `bug.search` / `bug.create` / `bug.reopen` / `bug.update`：Bug / Feature 追踪与查重。
- `comm.send` / `comm.inbox`：交互 Agent 间消息通信。
- `ask.user({ mode?, ... })`：单轨人类交互出口（`ASK_USER_BRIEF_MODE_TABLE`）：
  - `mode="spec_confirm"`（派单前需求规格确认）：必填 `specSummary`、`executionPlan`、`acceptanceCriteria` 与 `options`（可选 `openQuestions`、`recommended`）；普通问答严禁调用。
  - `mode="approval_blocker"`（默认，执行受阻或不可逆高危审批）：必填 6 项审批要素（`approvalItem`、`background`、`doneSoFar`、`blocker`、`whyHumanRequired`、`whyAgentCannotDo`）与 `options`。
- `permission.request` / `approval.approve` / `approval.reject` / `approval.escalate` / `ask.agent`：内部权限与上级裁决。
- `timer.schedule({ action?, scheduleKind?, delaySecs?, intervalMinutes?, timeOfDay?, title?, reason?, timerId? })`：既支持单次延时等待（`scheduleKind="once"`，`>120s` 严禁 `sleep`），也承载**单项目周期定时任务**（`scheduleKind="interval"|"daily"`，替代单项目开巡检；支持 `action="list"|"cancel"`）。
- `plan.update` / `turn.end({ outcome, summary, verdict?, reportPath? })`：计划清单与轮次收口（Reviewer 结束时必传 `verdict` 与 `review.write_report` 返回的 `reportPath`）。

## 4. `task.inspect` 主动观测与受阻/无响应子任务处置指南

当派发出去的子任务（`worker`、`reviewer` 或跨 Workspace 任务）出现受阻（`blocked` / `waiting`）或异常长期无回执时，派发者可调用 `task.inspect({ taskId })` 观测 `liveObservation`（`isActivelyRunning`、`isQueued`、`isBlocked`、`idleSeconds`、`blockedReason`、`recentSteps`、`children`、`availableActions`）并自主决策：
- 项目内常规只读核验、构建测试或正常代码修改受阻：`approval.approve({ taskId, note })` 放行；
- 方向偏离或多余旁支：`approval.reject({ taskId, note })` 或 `swarm.send({ taskId, deliveryMode: "steer", message })` 纠偏；
- 真正不可逆高危操作或需人类业务拍板：由显式交互 Agent 通过 `approval.escalate` / `ask.user(mode="approval_blocker", ...)` 交人类裁决。

## 5. 任务间直转（Steer）与看板中断分级
- `Q`（待派发队列）仅供人类在浏览器控制台手动排队编辑使用；任务间通讯、CLI 与巡检触发消息在目标忙碌时直接走 `steer`。
- **Swarm Board 中断分级（`SWARM_BOARD_WAKE_TABLE`）**：`kind="note" | "progress"` 仅静默落板（零唤醒、零惊群）；仅 `kind="question" | "blocker" | "status"` 触发中断唤醒目标成员。

## 6. 单轨异步等待与终结中断聚合投递规范（`exec_command` / `remote.exec`）
- **统一单轨两阶段引擎**：所有本地与远端命令共享同一执行通道——`5s` 内完成直接内联返回；超过 `5s` 仍未结束（或显式设 `managed: true`）不中断实时进程组，自动挂载日志转为后台 `ManagedExecJob` 并返回 `jobId`。
- **立刻休眠释放槽位（严禁轮询）**：一旦命令返回 `managed: true` / `autoDetached: true`，若本轮无其他独立动作，必须立即调用 `turn.end(outcome="succeeded", summary="等待后台命令 <jobId> 终结中断投递")` 挂起释放运行槽位；严禁 `sleep` 或同轮重复调用 `exec.status` 空转轮询。
- **终结中断聚合唤醒（`MANAGED_EXEC_DELIVERY_TABLE`）**：默认 `wakePolicy="each"` 下，仍有同任务兄弟命令在跑时开启 `30s` 合并窗口批量投递，当最后一条运行中命令结束（`remaining_running == 0`）时 `0ms` 立即中断唤醒；若需等本批全部跑完再唤醒可传 `wakePolicy="all"`。
