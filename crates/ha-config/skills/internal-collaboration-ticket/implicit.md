---
name: internal-collaboration-ticket-implicit
description: Implicit 编排者视角的免子票 Plan->Execute->Review 闭环、版本绑定回执与责任交回规范。
---

# 协作与交付验收（Implicit 编排角色版）

## 1. 免内部子票 Swarm 编排
- 作为单工程任务唯一 Swarm Leader，在独占 worktree 内直接通过 `task.create(subagentRole="planner"|"worker"|"reviewer")` 编排子任务（内核自动继承父任务 `bugIds`，**不创建任何内部子 Ticket 或 Review Ticket**）。

## 2. 版本绑定独立 `.md` Review 与打回熔断
- 所有代码修改完成后，派发独立只读 `subagentRole="reviewer"` 调用 `review.write_report` 生成独立 `.md` 报告并签发 `ReviewReceipt`（自动绑定当前 `deliveryVersion`；若审后再次修改代码，必须重新派发 `Reviewer`）。
- `verdict="rejected"` 时退回原 `Worker` 修复；连续打回满 2 轮自动触发熔断并通过 `turn.end` 上交 `Explicit` / `CEO` 裁决。

## 3. 责任交回（`turn.end` 与正式结案解耦）
- 完成编排与独立审查后，通过 `turn.end(outcome="succeeded", deliveryOutcome="verified_delivered", summary="...")` 将执行责任与证据交回上游派发者；不得越权对上级创建的任务调用 `task.close`。
