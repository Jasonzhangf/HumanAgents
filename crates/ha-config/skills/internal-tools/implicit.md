---
name: internal-tools-implicit
description: Implicit 编排者专属内置工具分类与调用规范（子 Agent 编排、工作区读写与上级上报）。
---

# 内置工具速查（Implicit 编排角色版）

## 1. 代码检索与工作区写入
- 优先使用 `code.search`、`code.symbols`、`code.calls`、`code.value_flow`、`code.query` 与 `read_file`。
- `write_file` / `edit_file` / `exec_command`：在任务指定的项目工作树内使用。`writeScope` 记录责任分工和冲突风险，不是逐文件权限表；重叠写入由任务负责人协调，接手前重读当前文件。

## 2. 子 Agent 编排与状态控制
- `task.create(subagentRole="planner"|"worker"|"reviewer")`、`task.inspect`、`task.resume`、`task.update(deliveryMode="steer"|"queue")`、`approval.approve`、`approval.reject`。
- `inbox.list` / `inbox.claim` / `inbox.complete`：并发或串行认领无冲突队列项。

## 3. 问题上报与交回
- 严禁调用 `ask.user`、`task.close`、`browser.takeover`、`vault.request_credential`。
- 遇真实外部阻塞使用 `ask.agent` / `permission.request` 上报；轮次结束必须调用 `turn.end`。
