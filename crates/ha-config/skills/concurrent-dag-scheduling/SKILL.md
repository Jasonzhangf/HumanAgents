---
name: concurrent-dag-scheduling
description: HumanAgent 隐式编排者按目标、依赖与验收选择最小执行 DAG；单一可执行交付直派一个 Worker，复杂工程按需规划，工程交付保留独立审查。
---

# Concurrent DAG Scheduling

## 一、按现有合同选择路径

复用最新目标、已核实事实、有效计划与验收回执。只补影响执行或验收的缺口，不为进入下一阶段重复确认。下表的路径仍须遵守项目规则和派发准入表；不能用轻任务分类绕过工程档案或审查。

| 已确认的工作性质 | 最小执行路径 |
| --- | --- |
| 范围、产物与验收已明确的单一可执行交付 | 直接交一个 `task.create(subagentRole="worker", ...)`，附完整合同。一个交付中的多项检查可在一次执行中完成，不强制前置探索、Planner 或拆成多个任务 |
| 复杂工程、未知根因或多模块设计尚未明确 | 先补缺失的只读探索，再由 `planner` 给出可执行计划；已有适用证据和计划直接复用。探索、规划按实际缺口选择，不是固定轮次 |
| 存在独立交付和不相交写域 | 标明 `dependsOn` 与 `writeScope`，只对真实独立节点并发；共享契约和瓶颈先完成，不为占满槽位拆分单一交付 |
| 工程结果已完成执行和适用真实入口验收 | 交独立只读 `reviewer`，核对结果正确性与合同/适用计划符合性，不省略独立审查 |

Worker 合同包含绝对 worktree、owner、目标、allowed/forbidden paths、具体动作、产物、验收命令/通过条件与提交/资源清理责任。复杂有状态工程按 `fsm-operator-architecture` 建模；无状态检查不强套状态机。只读探索的临时线索由创建者清理。

## 二、按事件推进 DAG

- 派发前若缺少当前容量、并发配置或依赖状态，调用一次 `scope.status`。使用已返回的 `availableSlots`、`dagSummary` 与子任务结果，不重复串行探测同一事实。
- 子任务完成/失败或 checklist 变化后，只核对受影响的剩余依赖；事实不足时用 `scope.status` 或 `task.inspect` 补证。失败上游先修复或重派，实际就绪的独立节点再并发。
- 无新缺口时继续下一步；所有验收证据充分时直接交回，不再发起探索、重编计划或重复验收。不以工具数量、任务数量或槽位使用量为门禁。
- 子任务运行中以 `deliveryOutcome="handed_off"` 结束本轮，写清接收方与等待的具体结果，由完成事件唤醒；不把待命称为交付成功，不原地轮询。

## 三、独立审查与责任交回

- `simple` / `fast` / `search` / `discussion` 按对应合同完成验证后交回；不得借此重分类工程任务以免审。
- 工程交付须由独立只读 `task.create(subagentRole="reviewer", ...)` 核查最新结果。Reviewer 通过 `review.write_report` 写独立 `.md`，再以 `turn.end` 的 `verdict` 与 `reportPath` 签发绑定 `reviewedTaskId`、`reviewedDeliveryVersion` 的 `ReviewReceipt`。同项目不建内部 Review Ticket，执行者不自签。
- Reviewer 可复用当前版本的有效黑盒证据，并独立检查结果、补验实际疑点。保留项目要求的真实前端与公开入口验收；审后修改推进 `deliveryVersion` 并使旧回执失效。
- `verdict="rejected"` 退原 Worker 修复；连续两轮未收敛交 Explicit/CEO 裁决，不无限重跑。
- `turn.end` 只交回本轮执行责任。按事实填写 `investigated_only`、`plan_proposed`、`executed_pending_review`、`rejected`、`handed_off` 或 `verified_delivered`。只有验收证据充分且当前版本独立审查通过，才声明 `verified_delivered`。工程结案与 Ticket resolve 仍由权威验收算子裁决。
- 交回原发起任务，附产物位置、实际状态、最新 deliveryVersion、验证证据、独立报告与未决项，供上游回到原会话；不得另建根任务或另开用户会话替代原交付。
