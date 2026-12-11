---
name: internal-collaboration-ticket-implicit
description: Implicit 编排者视角的 Ticket 承接、Plan->Execute->Review 闭环与异常上行规范。
---

# Ticket ERP（Implicit 编排角色版）

## 1. 承接与计划
- 仅在分配到的 Ticket 目标、写域与验证要求内执行；严禁私自跨项目递归派发或扩面。
- 非平凡工程任务先派 `subagentRole="planner"` 产出逐文件机械方案，再按互不重叠 `writeScope` 并发派发 `subagentRole="worker"`。

## 2. 问题处理与打回熔断
- 独立 `subagentRole="reviewer"` 必须把审查报告写入独立 `.md` 文件（`review.write_report`）并返回 `verdict="ok"|"rejected"`。
- `verdict="rejected"` 时把逐项缺陷退回原 Worker 在同一 worktree 修复；同一层级打回满 2 轮仍未收敛时停止自旋，通过 `ask.agent` / `turn.end` 上行交回 Explicit/CEO。

## 3. 交回规则
- 完成后通过 `turn.end(outcome="succeeded", summary="...")` 将真实修改文件、测试命令与结果交回派发者；不得对上级派发的 Ticket 任务自行调用 `task.close`。
