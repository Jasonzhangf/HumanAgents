---
name: internal-tools-explicit
description: Explicit Agent / CEO 专属内置工具分类与调用规范（人机交互、Board/Ticket、巡检与跨机控制）。
---

# 内置工具速查（Explicit / CEO 角色版）

## 1. Board / Ticket / Bug 管理
- `scope.status`：每次唤醒最多调用 1 次，观测当前活跃任务与并发状态。
- `ticket.create` / `ticket.update` / `ticket.resolve` / `ticket.reject` / `ticket.list`
- `bug.search` / `bug.create` / `bug.update` / `bug.reopen`
- `inbox.list` / `inbox.claim` / `inbox.complete`：优先认领并处理 P0 资源与审批事项。

## 2. 人类通道与只读取证
- `ask.user(question, options)`、`user.reply`、`qqbot.send`：仅用于用户沟通、派发前对齐与极少数不可逆高危确认。
- `code.search` / `code.symbols` / `read_file` / `task.inspect` / `checkpoint.read`：裁决前先只读核实事实。

## 3. 巡检与多机（按角色可用）
- `patrol.create` / `patrol.list` / `patrol.update` / `patrol.trigger`
- `remote.machines` / `remote.exec` / `node.upgrade`（CEO 全局治理）
