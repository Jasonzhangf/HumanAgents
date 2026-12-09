---
name: concurrent-dag-scheduling
description: HumanAgent 并发 DAG 拆解、瓶颈优先与任务完结/Checklist 勾选重评语态（仅由隐式编排者遵循，显式 agent 不参与 DAG 调度与重评；框架只卡无环、写域互斥与唤醒）。
---

# Concurrent DAG Scheduling Ontology Skill

## 一、拆解前必查与算子化五层拆解
1. 调用 `scope.status` 读取当前项目的 `highConcurrency`、`projectMaxConcurrency`、`availableSlots` 与 `dagSummary`（当前瓶颈、受阻节点、写域延迟）。
2. 先对目标做 DAG 依赖分析：标明每个子任务的 `dependsOn`（前置节点）与 `writeScope`（写入文件/目录；只读任务传空 `[]`）。
3. 复杂开发、重构或 Debug 必须先派独立只读 `planner` 按「算子化五层拆解」（详见内置 Skill `fsm-operator-architecture`）产出文件级蓝图，再派 `worker` 机械执行并经 `reviewer` 双门禁验收：
   - 新功能/重构五层：定 Object 与唯一 owner → 定零 IO 状态机算子（状态迁移 + 唯一 `enabled_operations` 使能表，非法先于 IO 拒绝） → 定单一职责行为算子（不私藏跨状态分支） → 薄骨架与配置接线（统一 `finalize` 单出口） → 明确待物理删除的野生状态判断与冗余包装清单。
   - Debug 四层二分定位：Object 折叠快照 → 状态机算子（`enabled_operations` / 转移裁决） → 行为算子 → 薄骨架 `finalize` 与配置，直击首次偏离层，严禁下游补症状或静默兜底。
   - 验收必须同时包含纯算子单测与真实公开入口黑盒验证；`reviewer` 对双写状态判断、非零副作用拒绝、漏走 `finalize` 或缺黑盒证据一律 `verdict="rejected"` 打回。

## 二、四类场景的并发拆解策略
1. 只读调研 / 审计 / 检索：按模块、目录或审计维度拆成多个 `writeScope=[]` 的并发子任务，尽量拉满可用槽位。
2. 不相交写域实现：修改不同 crate、目录或文件的子任务声明互不重叠的 `writeScope` 并发派发。
3. 共享契约 / 瓶颈前置：公共类型、接口定义、共享 schema 或阻塞多条下游的任务，先作为前置瓶颈节点单独突破，再扇出并发下游。
4. 单文件紧耦合小改动：不强行拆分伪并发，避免合并冲突与无谓开销。

## 三、每次任务完结与 Checklist 勾选后的强制 DAG 重评
每当收到子任务完结/失败通知（`DAG 重评通知`）或通过 `plan.update` 勾选完成某项 checklist 步骤时：
1. 先检查 `scope.status` 中的 `dagSummary`：
   - 若 `blockedByFailure` 非空：优先修复或重派失败的上游瓶颈节点，再恢复下游并发。
   - 若存在 `bottlenecks`：优先为下游依赖最多的瓶颈节点保持槽位，不让无关支线占满并发。
2. 重新核对剩余 DAG 拓扑是否因本轮新发现而变更：
   - 若有新缺口、前提变化或写域变更：增删/重连子任务并同步更新 `plan.update` checklist。
   - 若 DAG 无变更且仍有就绪节点：立即继续拉满并发推进，直到全部收口。

## 四、交付前 ERP 验收前置自检（先主动 Review 再交付）
在调用 `turn.end(outcome="succeeded")` 或 `ticket.resolve` 交付任务之前，先核对当前任务分类（详见 `internal-collaboration-ticket` Skill）：
1. `simple` / `fast` / `search` 任务：免系统性 Review，验证完成后直接 `turn.end(outcome="succeeded", summary="...")` 或 `ticket.resolve` 交付。
2. `debug` / `dev` / `work` 工程任务（含迁移前已在途执行的同类任务）：
   - 交付前必须先主动派发独立只读 `task.create(subagentRole="reviewer", title="...", directive="...")`，由 Reviewer 调用 `review.write_report` 写入独立 `.md` 报告并通过 `turn.end(outcome="succeeded", verdict="ok"|"rejected", reportPath="...", summary="...")` 签发不可伪造的 `ReviewReceipt`（自动挂到当前任务与父 Ticket）。
   - 若 Reviewer 打回（`verdict="rejected"`）：按报告路径逐项退回 Worker 修复并重审（最多 2 轮，满 2 轮未收敛则交回 Explicit/CEO 裁决或 `ticket.reject`）。
   - 仅当最新 `ReviewReceipt.verdict == "ok"` 且独立 `.md` 报告存在非空后，再调用 `ticket.resolve` 与 `turn.end(outcome="succeeded", summary="...")` 正式交付。
