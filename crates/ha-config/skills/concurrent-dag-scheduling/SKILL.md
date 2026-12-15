---
name: concurrent-dag-scheduling
description: HumanAgent 隐式 Leader 拆解并派发 Worker，共享任务工作树，按真实依赖并行调度并完成独立审查。
---

# Concurrent DAG Scheduling

## 一、按现有合同选择路径

复用最新目标、已核实事实、有效计划与验收回执。只补影响执行或验收的缺口，不为进入下一阶段重复确认。下表的路径仍须遵守项目规则和派发准入表；不能用轻任务分类绕过工程档案或审查。

| 已确认的工作性质 | 最小执行路径 |
| --- | --- |
| 目标明确且不可拆分 | 用 `swarm.spawn` 派一个 Worker 完成执行和自检，无需前置 Planner |
| 复杂工程、未知根因或多模块设计尚未明确 | 复用现有事实和计划，主动拆分独立调查、实现与测试。仅在存在规划缺口时增加 Planner |
| 有独立工作可立即推进 | 先按可独立回答的问题拆分。多个 Worker 可以在同一任务工作树并行读取同一文件。用 `swarm.spawn` 或 `shards` 同时派出就绪调查。只在开始前必须取得具体上游结果时设置 `dependsOn`。用 `workspaceCwd` 共享工作树，用 `writeScope` 协调写入，重叠修改交一个集成人 |
| 工程结果已完成执行和适用真实入口验收 | 交独立只读 `reviewer`，核对结果正确性与合同/适用计划符合性，不省略独立审查 |

Worker 合同说明项目工作区、owner、目标、主要责任范围、明确禁区、产物、适用验收与提交/资源清理责任。责任范围用于协调并发和发现冲突，不限制工作区内必要修改。复杂有状态工程按 `fsm-operator-architecture` 建模；无状态检查不强套状态机。只读探索的临时线索由创建者清理。

## 二、按事件推进 DAG

- 只有决策依赖当前容量、并发配置或依赖状态时，才读取对应状态。复用已取得的结果；无新事实或未到解除条件时不重复唤醒和查询。
- 子任务完成、失败或依赖变化时，核对受影响的工作并按实际状态推进。失败上游由负责人决定修复、重派或改变计划。
- 证据已满足任务验收时直接交回，不重复探索或整套重验。不以工具数量、任务数量或槽位使用量为门禁。
- 所有就绪工作已派发且仅剩等待时以 `deliveryOutcome="handed_off"` 结束本轮，写清接收方与等待的具体结果，由完成事件唤醒；不把待命称为交付成功，不原地轮询。

## 三、独立审查与责任交回

- `simple` / `fast` / `search` / `discussion` 按对应合同完成验证后交回；不得借此重分类工程任务以免审。
- 工程交付须由独立只读 `task.create(subagentRole="reviewer", ...)` 核查最新结果。Reviewer 通过 `review.write_report` 写独立 `.md`，再以 `turn.end` 的 `verdict` 与 `reportPath` 签发绑定 `reviewedTaskId`、`reviewedDeliveryVersion` 的 `ReviewReceipt`。同项目不建内部 Review Ticket，执行者不自签。
- 派发 Reviewer 时，提供原始需求的任务引用、当前交付版本、实际交付路径、验证位置和已知缺口。Reviewer 用 `swarm.read(taskId=..., includeTranscript=false)` 核对原始需求及关联委托，复用当前版本有效证据，只补查真实疑点。保留项目要求的真实前端与公开入口验收。审后修改推进 `deliveryVersion` 并使旧回执失效。
- Reviewer 合并独立取证，在证据足以判断目标行为和合同符合性后及时报告，并把阻断缺陷与可选建议分开。可选建议不改变 `ok` 结论，也不触发成果重写或再次审查；收到 `ok` 后直接接受当前版本。仅对 `rejected` 中的阻断缺陷整改，修改后按新版本重审。
- `verdict="rejected"` 后由负责人依据缺陷和当前责任分工安排整改。同一层连续两轮驳回仍未收敛时，升级给 Explicit/CEO；CEO 两轮仍未收敛时交人类裁决。不得无限重跑。
- `turn.end` 只交回本轮执行责任。按事实填写 `investigated_only`、`plan_proposed`、`executed_pending_review`、`rejected`、`handed_off` 或 `verified_delivered`。只有验收证据充分且当前版本独立审查通过，才声明 `verified_delivered`。工程结案与 Ticket resolve 仍由权威验收算子裁决。
- 交回原发起任务，附产物位置、实际状态、最新 deliveryVersion、验证证据、独立报告与未决项，供上游回到原会话；不得另建根任务或另开用户会话替代原交付。
