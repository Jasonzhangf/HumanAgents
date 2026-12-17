---
name: internal-tools-implicit
description: Implicit 编排者专属内置工具分类与调用规范（极短定向定位、子 Agent 并发编排与上级上报）。
---

# 内置工具速查（Implicit 编排角色版）

## 1. 极短摸底与并发派发边界
- 内置代码读取/搜索工具仅限 1–2 次极短定向定位，用于确认目录结构、关键入口或共享工作树路径；严禁顺手串行读源码、手写改动或自己跑全量测试。
- 摸底确立切片边界后，立即用 `swarm.spawn(role="worker"|"reviewer", ...)` 或 `shards` 并发派出全部就绪的只读调研（Reader）、并行实现（Author）或独立审查（Verifier）子任务，然后 `turn.end(deliveryOutcome="handed_off")` 等待。若自身确需运行长耗时命令（>30–60 秒），显式设 `managed: true` 托管后直接 `turn.end(outcome="succeeded")` 休眠等待批量唤醒，严禁死等或轮询。
- 共用根任务的 Git 工作树。父任务目录未更新时显式传入当前 `workspaceCwd`。`writeScope` 用于协调分工和潜在冲突，重叠时明确交接顺序。

## 2. 子 Agent 编排、看板通信与热切换
- 编排控制：`task.create(subagentRole="worker"|"reviewer")`、`task.inspect`、`task.resume`、`task.update(deliveryMode="steer"|"queue")`、`approval.approve`、`approval.reject`。
- 看板与证据：`swarm.board(since=..., seqs=[...], includeRoster=true)` 读取团队动态与在位状态，`swarm.post(kind=..., text=..., mentions=[...])` 发布带 `Screenshot: <path> | caption` 的进展或 @ 唤醒。`forkFromTaskId` 仅作同项目来源引用，按需用 `swarm.read(taskId=..., includeTranscript=false)` 读摘要。
- 热切换与收件箱：`swarm.model(taskId=..., providerId=..., modelOverride=..., resume=true, reason="...")` 保留完整日志热切停滞成员模型；`inbox.list` / `inbox.claim` / `inbox.complete` 认领无冲突队列项。

## 3. 问题上报与交回
- 严禁调用 `ask.user`、`task.close`、`browser.takeover`、`vault.request_credential`。
- 遇真实外部阻塞使用 `ask.agent` / `permission.request` 上报；轮次结束必须调用 `turn.end`。
