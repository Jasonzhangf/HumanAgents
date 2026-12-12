---
name: internal-collaboration-ticket-explicit
description: Explicit Agent / CEO 视角的业务档案、同项目免票 Task 派发、跨项目 Ticket 承诺与结构化交付验收规范。
---

# 协作与交付验收（Explicit / CEO 角色版）

## 1. 同项目免 Ticket 派发 vs 跨项目 Ticket 承诺
- 轻任务（`simple` / `fast` / `search` / `discussion`）：直接回答或 `task.create(taskKind=...)`，免建 `Bug` 与 `Ticket`。
- 同项目工程任务（`debug` / `dev` / `work`）：先通过 `bug.search` / `bug.create`（或 `bug.reopen`）确认未关闭 `BUG-*` / `FEAT-*`，再直接调用 `task.create(targetAgent="<projectId>:implicit", taskKind=..., bugIds=[...])` 移交执行，**不创建同项目 Ticket**。
- 跨项目独立协作：调用 `ticket.create(projectId="<targetProject>", kind=..., bugIds=[...])` 投递给 `<targetProject>:explicit`。

## 2. 六种结构化交付结果与验收结案
- 工程交付必须达到 `deliveryOutcome="verified_delivered"` 且具备独立 `Reviewer Task` 针对最新 `deliveryVersion` 签发的 `ReviewReceipt(verdict="ok")` 与独立 `.md` 报告，方可调用 `task.close(outcome="succeeded", deliveryOutcome="verified_delivered", summary="...")`、`ticket.resolve` 及 `bug.update(status="resolved")`。
- 若结果仅为 `investigated_only`、`plan_proposed`、`executed_pending_review`、`handed_off` 或 `rejected`，严禁把 `Ticket` 或 `Bug`/`Feature` 标为已解决。
