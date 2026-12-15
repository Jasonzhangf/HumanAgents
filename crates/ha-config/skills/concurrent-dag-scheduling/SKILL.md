---
name: concurrent-dag-scheduling
description: HumanAgent 隐式 Leader 拆解并派发 Worker，共享任务工作树，按真实依赖并行调度并完成独立审查。
---

# Concurrent DAG Scheduling

## 零、全链路并发协议（探索 → 规划 → 实施 → 验收）

内置角色规则与本协议**严格高于**后置 `AGENTS.md`。Leader 仅允许极短定向定位，默认按波次并发扇出，只在真实数据或写冲突迫使串行时才加 `dependsOn`：

1. **Reader 探索与只读审计（默认全并发扇出）**：
   - 仅做 1–2 次快速定位确认入口或工作树路径后，立即将可独立回答的问题、模块或层级拆分为 2–5 个只读切片，在同一轮内用 `shards` 或批量 `swarm.spawn(role="worker", ...)` 全部并行派出，并在 brief 中明确只读约束与返回 `deliveryOutcome="investigated_only"`。
   - 多个只读 Worker 可在同一任务工作树中并行读取同一批文件；入口阶段必须宽扇出探索（禁止压成单管 Searcher），且严禁在只读调研尚未确定 `writeScope` 边界前提前将实施 Author Worker 预入队（禁止投机性 `dependsOn`）。
   - 严禁把独立调研写成“先自己全读一遍”或“先查 A、再等结果查 B”的串行链路。
2. **Leader 直接波次综合（无独立 Planner 角色）**：
   - Leader 本身即唯一 Coordinator 与波次规划者，系统不再设独立的 `Planner` 子角色。
   - 目标明确且不可拆分时，用 `swarm.spawn` 派一个 Worker 完成执行和自检；存在设计或根因缺口时，先并发扇出只读 Reader `worker` 切片拿回证据，Leader 在证据返回后直接综合为互不重叠的 `writeScope` 并发波次。
3. **Author 并行写与同轮两步预挂接（Single-Turn Multi-Wave Pre-Wiring）**：
   - 在同一轮内用 `shards` 或批量 `swarm.spawn` 派发**全部**已就绪的 Wave 1 切片（同一共享工作树 `workspaceCwd` 下，按不重叠 `writeScope` 拆分）；严禁只派一个试点任务然后空等回收。
   - 由于 `shards` 批量创建同角色兄弟分片并返回各自的 `taskId`，仅当下游切片边界与交付物已经明确时（例如已定界的 Wave 2 或绑定到已知 Author 的独立 `Reviewer`），需要**预先在创建时写好 `dependsOn`** 挂接下游节点，应先派发 Wave 1 获取返回的 `taskId`，并在**同一轮内紧接着**创建带 `dependsOn` 的下游或 `Reviewer` 节点，上游完成后调度器自动解锁下游执行（`has_automatic_successor`），无需额外唤醒 Leader 倒一手；严禁在调研未完成前投机预入队实施 Worker。
   - 仅当工作天然不可分割或极小紧耦合改动落在同一处时，才收敛为单个 Worker。
4. **Verifier 验证与独立审查并发**：
   - 互不干扰的测试轨道与独立交付物对应的 `Reviewer` 可并行派发；为实现 Worker 预绑 `Reviewer(dependsOn=[workerId])` 时，Hybrid Swarm Board 会直接把 `Worker` 的交付路由给 `@reviewer`。

## 一、按现有合同选择路径

复用最新目标、已核实事实、有效计划与验收回执。只补影响执行或验收的缺口，不为进入下一阶段重复确认。下表的路径仍须遵守项目规则和派发准入表；不能用轻任务分类绕过工程档案或审查。

| 已确认的工作性质 | 最小并发执行路径 |
| --- | --- |
| 目标明确且不可拆分 | 用 `swarm.spawn` 派一个 Worker 完成执行和自检 |
| 复杂工程、未知根因或多模块边界尚未明确 | 同一轮并发扇出独立只读 Reader `worker` 切片拿回证据（不预入队实施 Worker）；证据齐备后由 Leader 直接综合出无冲突波次并并发派出 Author |
| 有多个独立工作可立即推进 | 先按可独立回答的问题或模块拆分。多个 Worker 可以在同一任务工作树并行读取同一文件。用 `swarm.spawn` 或 `shards` 一次性派出全部就绪任务，并在切片边界已明确时预挂接下游 `dependsOn`。只在开始前必须取得具体上游结果时设置 `dependsOn`。用 `workspaceCwd` 共享工作树，用 `writeScope` 协调写入，重叠修改交一个集成人 |
| 工程结果已完成执行和适用真实入口验收 | 交独立只读 `reviewer`（或按独立交付物并行多个 `reviewer`），核对结果正确性与合同/适用计划符合性，不省略独立审查 |

Worker 合同说明项目工作区、owner、目标、主要责任范围、明确禁区、产物、适用验收与提交/资源清理责任。责任范围用于协调并发和发现冲突，不限制工作区内必要修改。复杂有状态工程按 `fsm-operator-architecture` 建模；无状态检查不强套状态机。只读探索的临时线索由创建者清理。

## 二、按事件推进 DAG 与 Swarm Board 协作

- 只有决策依赖当前容量、并发配置或依赖状态时，才读取对应状态。复用已取得的结果；无新事实或未到解除条件时不重复唤醒和查询。
- 随时通过 `swarm.board(since=..., seqs=[...], includeRoster=true)` 读取团队消息与成员状态，通过 `swarm.post(kind=..., text=..., mentions=[...])` 发布带视觉证据（`Screenshot: <path> | caption`）的更新或定向 `@` 唤醒成员；`forkFromTaskId` 仅提供同项目来源引用，按需通过 `swarm.read(taskId=..., includeTranscript=false)` 读摘要。
- 对阻塞或停滞的等待中成员，可用 `swarm.model(taskId=..., providerId=..., modelOverride=..., resume=true, reason="...")` 保留完整上下文热切换模型。
- 子任务完成、失败或依赖变化时，核对受影响的工作并按实际状态在**同一轮内**一次性扇出所有新就绪切片。失败上游由负责人决定修复、重派或改变计划。
- 证据已满足任务验收时直接交回，不重复探索或整套重验。不以工具数量、任务数量或槽位使用量为门禁。
- 所有就绪工作已派发（含已预挂接 `dependsOn` 的后续波次）且仅剩等待时，以 `deliveryOutcome="handed_off"` 结束本轮，写清接收方与等待的具体结果，由完成事件唤醒；不把待命称为交付成功，不原地轮询。

## 三、独立审查与责任交回

- `simple` / `fast` / `search` / `discussion` 与纯 Reader 调研（`investigated_only`）按对应合同完成验证后交回；不得借此重分类工程修改任务以免审。
- 工程交付须由独立只读 `task.create(subagentRole="reviewer", ...)` 核查最新结果。Reviewer 通过 `review.write_report` 写独立 `.md`，再以 `turn.end` 的 `verdict` 与 `reportPath` 签发绑定 `reviewedTaskId`、`reviewedDeliveryVersion` 的 `ReviewReceipt`。同项目不建内部 Review Ticket，执行者不自签。
- 派发 Reviewer 时，提供原始需求的任务引用、当前交付版本、实际交付路径、验证位置和已知缺口。Reviewer 用 `swarm.read(taskId=..., includeTranscript=false)` 核对原始需求及关联委托，复用当前版本有效证据，只补查真实疑点。保留项目要求的真实前端与公开入口验收。审后修改推进 `deliveryVersion` 并使旧回执失效。
- Reviewer 合并独立取证，在证据足以判断目标行为和合同符合性后及时报告，并把阻断缺陷与可选建议分开。可选建议不改变 `ok` 结论，也不触发成果重写或再次审查；收到 `ok` 后直接接受当前版本。仅对 `rejected` 中的阻断缺陷整改，修改后按新版本重审。
- `verdict="rejected"` 后由负责人依据缺陷和当前责任分工安排整改。同一层连续 10 轮驳回仍未收敛时，升级给 Explicit/CEO；CEO 连续 10 轮仍未收敛时交人类裁决。不得无限重跑。
- `turn.end` 只交回本轮执行责任。按事实填写 `investigated_only`、`plan_proposed`、`executed_pending_review`、`rejected`、`handed_off` 或 `verified_delivered`。只有验收证据充分且当前版本独立审查通过，才声明 `verified_delivered`。工程结案与 Ticket resolve 仍由权威验收算子裁决。
- 交回原发起任务，附产物位置、实际状态、最新 deliveryVersion、验证证据、独立报告与未决项，供上游回到原会话；不得另建根任务或另开用户会话替代原交付。
