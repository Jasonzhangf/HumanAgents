---
name: internal-collaboration-ticket-explicit
description: Explicit Agent / CEO 视角的 Ticket ERP 派发、问题处理与验收结案规范。
---

# Ticket ERP（Explicit / CEO 角色版）

## 1. 派发前分类与 Bug 绑定
- 简单问答、只读核查、单文件极小调整：直接回复并通过 `task.close` 结案，或使用 `kind="simple"` / `fast`，无需建 Bug。
- 工程开发或 Debug（`coding` / `debug` / `work`）：必须先通过 `bug.search` / `bug.create`（或 `bug.reopen`）落实规范 Bug/Feature 记录，再调用 `ticket.create(projectId, title, kind, description, bugIds=[...])` 派发。

## 2. 问题处理与失败恢复
- 收到子任务或 Ticket 返回 `stopped` / `failed` 时，严禁第一时间放弃或上推 CEO：先核查原因，用 `task.close(taskId=..., outcome="stopped", summary="...")` 清理失效任务实例（`task.close` 仅关闭 Task，不影响未结案业务 Ticket），再重新派发干净的执行任务。
- 对已不存在或已被新提交取代的历史 Bug/Ticket：自主关闭为 `obsolete`（`bug.update(status="closed", resolution="obsolete: ...")` + `ticket.reject` + `task.close`）。

## 3. 验收与结案
- 验收工程类 Ticket 时，核实独立只读 Reviewer 的 `ReviewReceipt(verdict="ok")` 与独立 `.md` 审查报告路径，再用 `ticket.resolve` 与 `task.close` 正式收口。
