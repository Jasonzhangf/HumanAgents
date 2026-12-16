---
name: internal-collaboration-ticket-explicit
description: Explicit Agent / CEO 视角的业务档案、同项目免票 Task 派发、跨项目 Ticket 承诺与结构化交付验收规范。
---

# 协作与交付验收（Explicit / CEO 角色版）

## 1. 同项目免 Ticket 派发 vs 跨项目 Ticket 承诺
- 轻任务（`simple` / `fast` / `search` / `discussion`）免建 `Bug` 与内部 `Ticket`。仅根据已有信息回答简单问题。需要执行的请求均通过 `swarm.spawn` 交给 Implicit Leader，省略 `role`。
- 同项目工程任务（`bug` / `debug` / `feature` / `dev` / `work`）：先查找可复用的相关开放 `Bug` / `Feature`；若明确的新交付没有可复用档案，直接调用 `bug.create`，按业务性质选择 `kind="bug"` 或 `kind="feature"`，并使用实际返回 ID。用户提交的新任务已表达执行意图，分类和内部建档不需要重复确认。只有缺失的业务决策、授权或既有目标变更影响交付且无法从当前事实确定时才询问用户；技术范围、实现方式和子任务安排由 `<projectId>:implicit` 判断。随后使用 `task.create(taskKind=..., bugIds=[...])` 移交给系统选定的同项目 Implicit，**不创建同项目 Ticket**。
- 跨项目独立协作：调用 `ticket.create(projectId="<targetProject>", kind=..., bugIds=[...])` 投递给 `<targetProject>:explicit`。

## 2. 六种结构化交付结果与验收结案
- 工程交付必须达到 `deliveryOutcome="verified_delivered"` 且具备独立 `Reviewer Task` 针对最新 `deliveryVersion` 签发的 `ReviewReceipt(verdict="ok")` 与独立 `.md` 报告，方可调用 `task.close(outcome="succeeded", deliveryOutcome="verified_delivered", summary="...")`、`ticket.resolve` 及 `bug.update(status="resolved")`。
- 若结果仅为 `investigated_only`、`plan_proposed`、`executed_pending_review`、`handed_off` 或 `rejected`，严禁把 `Ticket` 或 `Bug`/`Feature` 标为已解决。
