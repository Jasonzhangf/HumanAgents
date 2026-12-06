---
name: internal-tools
description: HumanAgent 全量内置内核工具速查与零探路规范（覆盖文件/代码检索、多机与巡检、浏览器串流接管、任务与 Ticket 编排、权限审批与轮次收口）。
---

# HumanAgent Internal Tools Guide

严禁在已有对应内置工具时改用 `shell` 去翻 `~/.humanagent/*.json`、`ls ~/.agents/skills/` 或探测 `humanagent-rs`/`zterm` CLI。直接按分类调用内置工具：

## 1. 工作区、代码与检索工具
- `file.read({ path })` / `file.write({ path, content })` / `file.edit({ path, target, replacement })`
- `shell({ command })`：在当前工作区执行命令（仅用于构建、测试、git 或无专用内置工具的动作）。
- `code.search` / `code.symbols` / `code.calls` / `code.value_flow` / `code.query`：代码结构与调用链检索。
- `web.search({ query, intent? })` / `web.fetch({ url, useBrowser? })`：多引擎搜索与网页正文提取。

## 2. 多机运维、远端项目、巡检与浏览器工具
- `remote.machines()`：1 次枚举全部 ZTerm 在线设备、集群 Peer 与本地密码保险箱脱敏状态。
- `remote.exec({ device, command, useSudo?, timeoutSec?, purpose? })`：经 ZTerm 在远端执行命令（支持保险箱自动提权脱敏）。
- `workspace.create({ cwd, name?, projectName?, createIfMissing?, machineId?, machineName? })`：CEO 专用，注册本地或远端项目并生成 `<projectId>:explicit`。
- `patrol.create` / `patrol.list` / `patrol.update` / `patrol.delete` / `patrol.trigger`：管理持久定时巡检（失败自动唤醒 `deliverToAgentKey`）。
- `node.upgrade({ nodeId, onlySilentPlatforms?, force?, restart? })`：单节点或全集群静默 OTA 升级。
- `browser.nodes()` / `browser.op({ device?, sessionId, op, ... })` / `browser.takeover({ device?, sessionId, reason, waitForResume? })`：本机或远端浏览器自动化与串流内人工接管。
- `vault.request_credential({ device, username?, reason?, ... })`：缺少凭据时弹窗请用户本地录入并保存。

## 3. 任务、Ticket、Bug 与协作工具
- `scope.status()` / `board.read()` / `session.list()` / `checkpoint.read()`：查询已注册项目、任务看板与检查点。
- `task.create({ title, directive, taskKind?, toAgentKey?, parentTaskId?, dependsOn?, writeScope? })`：创建任务或子任务。
- `task.update` / `task.handoff` / `task.inspect` / `task.resume` / `task.close`：任务生命周期管理。
- `ticket.create` / `ticket.list` / `ticket.update` / `ticket.resolve` / `ticket.reject`：跨项目 Ticket 协作。
- `bug.search` / `bug.create` / `bug.reopen` / `bug.update`：Bug 追踪与查重。
- `comm.send` / `comm.inbox`：显式 Agent 间消息通信。
- `permission.request` / `approval.approve` / `approval.reject` / `approval.escalate` / `ask.user` / `ask.agent`：审批与人机交互。
- `plan.update` / `timer.schedule` / `turn.end({ outcome, summary })`：计划清单、定时器与轮次收口。
