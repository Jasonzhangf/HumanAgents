---
name: internal-tools-implicit
description: Implicit 编排者专属内置工具分类与调用规范（子 Agent 编排、工作区读写与上级上报）。
---

# 内置工具速查（Implicit 编排角色版）

## 1. 派发与共享工作树
- 用 `swarm.spawn(role="worker", ...)` 派发调查、实施、集成与验证。优先并行派发相互独立的工作。
- 共用根任务的 Git 工作树。父任务目录未更新时显式传入当前 `workspaceCwd`。`writeScope` 用于协调分工和潜在冲突，重叠时明确交接顺序。

## 2. 子 Agent 编排与状态控制
- `task.create(subagentRole="planner"|"worker"|"reviewer")`、`task.inspect`、`task.resume`、`task.update(deliveryMode="steer"|"queue")`、`approval.approve`、`approval.reject`。
- `inbox.list` / `inbox.claim` / `inbox.complete`：并发或串行认领无冲突队列项。

## 3. 问题上报与交回
- 严禁调用 `ask.user`、`task.close`、`browser.takeover`、`vault.request_credential`。
- 遇真实外部阻塞使用 `ask.agent` / `permission.request` 上报；轮次结束必须调用 `turn.end`。
