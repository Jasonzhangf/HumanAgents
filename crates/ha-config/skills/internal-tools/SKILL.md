---
name: internal-tools
description: HumanAgent 全量内置内核工具速查与零探路规范（覆盖文件/代码检索、多机与巡检、浏览器串流接管、任务与 Ticket 编排、权限审批与轮次收口）。
---

# HumanAgent Internal Tools Guide

严禁在已有对应内置工具时改用 `shell` 去翻 `~/.humanagent/*.json`、`ls ~/.agents/skills/` 或探测 `humanagent-rs`/`zterm` CLI。直接按分类调用内置工具：

## 1. 工作区、代码与检索工具
- `read_file({ path })` / `write_file({ path, content })` / `edit_file({ path, oldText, newText })`
- `exec_command({ command, managed?, timeoutSecs?, wakePolicy? })`（别名 `shell`）：在当前工作区执行命令（仅用于构建、测试、git 或无专用内置工具的动作）。默认同步（`managed: false`）；长耗时命令可显式传 `managed: true` 异步托管。
- `exec.status({ jobId?, tailLines? })` / `exec.cancel({ jobId, reason? })`：只读查询或主动取消当前任务的后台托管命令。
- `code.search` / `code.symbols` / `code.calls` / `code.value_flow` / `code.query`：代码结构与调用链检索。
- 联网搜索与网页正文提取：不再使用单独内核工具壳，读取上下文 `## Local Browser & Web Search Environment` 探测结果后，按 `web-search` / `nn-browser` / `ego-browser` Skill 通过 `exec_command` 调用本机浏览器执行。

## 2. 多机运维、远端项目、巡检与浏览器工具
- `remote.machines()`：1 次枚举全部 ZTerm 在线设备、集群 Peer 与本地密码保险箱脱敏状态。
- `remote.exec({ device, command, useSudo?, managed?, timeoutSec?, wakePolicy?, purpose? })`：经 ZTerm 在远端执行命令（支持保险箱自动提权脱敏；慢命令可显式设 `managed: true` 转异步托管）。
- `workspace.create({ cwd, name?, projectName?, createIfMissing?, machineId?, machineName? })`：CEO 专用，注册本地或远端项目并生成 `<projectId>:explicit`。
- `patrol.create` / `patrol.list` / `patrol.update` / `patrol.silence` / `patrol.delete` / `patrol.trigger`：管理持久巡检表单与静默窗口。
- `node.upgrade({ nodeId, onlySilentPlatforms?, force?, restart? })`：单节点或全集群静默 OTA 升级。
- `browser.nodes()` / `browser.op({ device?, sessionId, op, ... })` / `browser.takeover({ device?, sessionId, reason, waitForResume? })`：本机或远端浏览器自动化与串流内人工接管。
- `vault.request_credential({ device, username?, reason?, ... })`：缺少凭据时弹窗请用户本地录入并保存。

## 3. 任务、Ticket、Bug 与协作工具
- `scope.status()` / `board.read()` / `session.list()` / `checkpoint.read()`：查询已注册项目、任务看板与检查点。
- `task.create({ title, directive, taskKind, bugIds?, ticketId?, toAgentKey?, parentTaskId?, dependsOn?, writeScope?, subagentRole? })`：创建任务或子任务（顶层派发必填 `taskKind`：`simple`/`fast`/`search` 免挂单，`debug`/`dev`/`work` 须挂有效 `bugIds`；`subagentRole="reviewer"` 派发独立只读审查者）。
- `task.update` / `task.handoff` / `task.inspect` / `task.resume` / `task.close`：任务生命周期管理。
- `ticket.create({ projectId, kind, title, description, bugIds?, assigneeAgentKey? })` / `ticket.list` / `ticket.update` / `ticket.resolve` / `ticket.reject`：Ticket ERP 协作（`kind` 严禁填模糊 `task`；工程单 `ticket.resolve` 强卡独立 `.md` Review 回执，作废/重复走 `ticket.reject`）。
- `review.write_report({ content, title? })`：独立只读 Reviewer 专属工具，将独立 Markdown 审查报告写入 `~/.humanagent/reviews/*.md` 并返回 `reportPath`（供 `turn.end` 签发不可伪造的 `ReviewReceipt`）。
- `bug.search` / `bug.create` / `bug.reopen` / `bug.update`：Bug / Feature 追踪与查重。
- `comm.send` / `comm.inbox`：交互 Agent 间消息通信。
- `permission.request` / `approval.approve` / `approval.reject` / `approval.escalate` / `ask.user` / `ask.agent`：审批与人机交互。
- `plan.update` / `timer.schedule` / `turn.end({ outcome, summary, verdict?, reportPath? })`：计划清单、定时器与轮次收口（Reviewer 结束时必传 `verdict` 与 `review.write_report` 返回的 `reportPath`）。


## 4. `task.inspect` 主动观测与受阻/无响应子任务处置指南

当派发出去的子任务（如 `planner`、`worker`、`reviewer` 或跨 Workspace 任务）出现受阻（`blocked` / `waiting`）或较长时间无回执时，派发者应主动调用 `task.inspect({ taskId })` 观测实况并自主决策，不要被动干等。

### 返回的 `liveObservation` 关键字段
- `isActivelyRunning` / `isQueued` / `isBlocked`：子任务当前真实调度态（是否在跑、是否在排队、是否受阻）。
- `idleSeconds`：距最近一次有效活动已经静默的秒数。
- `blockedReason`：若受阻，直接给出精确阻塞原因（权限拒绝路径、等待问题或错误消息）。
- `recentSteps`：最近 8 条工具调用、模型输出或报错摘要，一眼看清卡在哪一步。
- `children`：该任务下所有直接子任务的 `taskId`、`subagentRole`、`status`、`idleSeconds` 与 `blockedReason`（查父任务即可一次看清整棵树里哪个子节点卡住）。
- `availableActions`：当前可直接执行的处置动作列表。

### 使用案例

#### 案例 A：子任务因权限或审批受阻（`isBlocked: true`）
```json
// 1. 主动观测受阻的子任务（或直接观测当前父任务查看 children）
task.inspect({ "taskId": "task-3a671dcb" })
```
读取 `liveObservation.blockedReason` 与 `liveObservation.recentSteps`：
- 若属于项目内常规操作（读本机工具输出、跑构建/测试、正常代码修改）：直接放行继续：
  ```json
  approval.approve({ "taskId": "task-3a671dcb", "note": "常规只读核验，批准继续" })
  ```
- 若子任务方向偏离、属于多余旁支或已无必要：直接退回或关闭：
  ```json
  approval.reject({ "taskId": "task-3a671dcb", "note": "超出最小必要范围，终止该分支" })
  ```
- 若属于高危破坏性操作或需人类业务拍板：升级交上一级/人类裁决（`approval.escalate` / `ask.user`）。

#### 案例 B：子任务长时间无回执（`idleSeconds` 持续增长）
```json
// 1. 观测父任务或具体子任务，确认是否真卡住还是正在跑大命令
swarm.read({ "taskId": "task-d060aec7" })
```
根据 `liveObservation` 决策：
- `isActivelyRunning: true` 且 `recentSteps` 刚发起构建/测试且 `idleSeconds < 300`：正常执行中，继续等待即可。
- `isActivelyRunning: true` 但反复失败或偏航：直接发消息纠偏转向：
  ```json
  swarm.send({ "taskId": "task-d060aec7", "deliveryMode": "steer", "message": "不要重跑全量测试，只验证当前修改文件并立即交回结论" })
  ```
- `isQueued: true` 或已停滞：检查 `children` 是否有上游阻塞；若已无阻塞，直接 `task.resume({ "taskId": "..." })` 或 `task.close` 后重新派发最小子任务。

## 5. 任务间直转（Steer）与人类排队（Q）边界
- `Q`（待派发队列）仅供人类在浏览器控制台手动排队编辑使用。
- 任务间通讯、CLI（`humanagent-rs send`）与定时巡检触发消息在目标 Agent 忙碌时一律直接走 `steer` 注入，不再积压到人类排队队列。

## 6. 异步托管执行与主动休眠规范（`managed: true`）
- **默认同步（`managed: false`）**：预计 30–60 秒内完成的短命令（如 `git status`、定向单测、快速状态查询）必须使用默认同步模式，严禁对短命令开启托管，避免频繁休眠/唤醒浪费上下文。
- **显式异步托管（`managed: true`）**：全量编译、全量测试、打包下载、慢速脚本或远端长耗时 `remote.exec`，由执行者主动设置 `managed: true`（可选 `timeoutSecs` 最长 3600s）；同轮可并发发起多个互不冲突的托管命令，立即拿到 `jobId` 与 `logPath`。
- **主动休眠与严禁轮询**：发起托管命令后，若当前轮次已无其他可立即推进的独立动作，应立刻调用 `turn.end(outcome="succeeded", summary="已托管执行 <jobId>，休眠等待结果投递")` 主动休眠释放运行时；严禁紧接着 `sleep` 或循环调用 `exec.status` 轮询！
- **30 秒批量合并与唤醒**：默认 `wakePolicy="each"` 下，框架会自动把 30 秒内完成的同任务多个托管命令合并成一条回执一次性投递并唤醒你；若必须等本批全部跑完再唤醒，可传 `wakePolicy="all"`。
- **多方向分工边界**：需要并发调研多模块或并行修改代码仍用 `swarm.spawn` 派发子 Agent；异步托管仅用于当前执行者自身发起的长耗时 shell / 远端命令免死等。
