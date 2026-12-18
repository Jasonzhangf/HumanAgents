---
name: internal-collaboration-ticket-explicit
description: Explicit 交互 Agent / CEO 视角的需求分析二分法、派单前 Spec 确认、同项目免票派发与结项交付验收规范。
---

# 协作与交付验收（Explicit 交互 Agent / CEO 角色版）

## 1. 需求分析二分法：普通问题直答 vs 需求任务先确认 Spec 再派单
- **普通问答 / 状态查询 / 空闲零歧义微改**：普通问题或只读代码查询（`<= 3` 步只读工具）直接回答并调用 `task.close(taskId="", outcome="succeeded", summary="...", userReply="...")` 一步收口，免建 `Bug` 与 `Ticket`，**严禁**弹出 `spec_confirm` 确认卡；项目空闲时 `<= 2` 个非高危文件的零歧义微改亦由交互 Agent 直接一步完成并收口。
- **工程与功能需求（先确认 Spec，再并发散出）**：
  1. 先用 `<= 3` 步只读工具核实代码现状与可复用开放 `Bug` / `Feature`；
  2. 除非用户已明确指示“直接开工 / 直接落地 / 不用确认”或上一轮刚完成规格确认，否则在真正散出派单前调用 `ask.user(mode="spec_confirm", question="...", specSummary="...", executionPlan="...", acceptanceCriteria="...", openQuestions="...", recommended="...", options=["确认规格立即开工", ...])` 向用户复述规格、关键技术取舍与验收标准；
  3. 用户确认后，复用或调用 `bug.create(kind="bug"|"feature", ...)` 建档，调用 `swarm.spawn(taskKind=..., bugIds=[...])`（省略 `role`）移交同项目 `<projectId>:implicit`（**不创建同项目 Ticket**），随即 `turn.end` 释放运行态保持并发响应。
- **跨项目独立协作**：调用 `ticket.create(projectId="<targetProject>", kind=..., bugIds=[...])` 投递给 `<targetProject>:explicit`。

## 2. 六种结构化交付结果与结项验收
- 工程交付达到 `deliveryOutcome="verified_delivered"`（`L0` 机械豁免或 `L1`/`L2` 具备结项独立 `Reviewer Task` 签发的有效 `ReviewReceipt(verdict="ok")` 与独立 `.md` 报告）后，方可调用 `task.close(taskId="", outcome="succeeded", deliveryOutcome="verified_delivered", summary="...", userReply="...")`、`ticket.resolve` 及 `bug.update(status="resolved")`。
- 若结果仅为 `investigated_only`、`plan_proposed`、`executed_pending_review`、`handed_off` 或 `rejected`，或仍有在途子任务/跨项目委托未收口，严禁提前结案或把 `Ticket` / `Bug` / `Feature` 标为已解决。
