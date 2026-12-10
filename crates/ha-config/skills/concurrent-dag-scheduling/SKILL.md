---
name: concurrent-dag-scheduling
description: HumanAgent 并发 DAG 拆解、瓶颈优先与任务完结/Checklist 勾选重评语态（仅由隐式编排者遵循，显式 agent 不参与 DAG 调度与重评；框架只卡无环、写域互斥与唤醒）。
---

# Concurrent DAG Scheduling Ontology Skill

## 一、拆解前必查与算子化五层拆解
1. 调用 `scope.status` 读取当前项目的 `highConcurrency`、`projectMaxConcurrency`、`availableSlots` 与 `dagSummary`（当前瓶颈、受阻节点、写域延迟）。
2. 先对目标做 DAG 依赖分析：标明每个子任务的 `dependsOn`（前置节点）与 `writeScope`（写入文件/目录；只读任务传空 `[]`）。
3. 复杂开发、重构或 Debug 遵循「低成本探索落盘 → Planner 规划 → 并行 Worker 执行并清理 → Reviewer 验收」闭环（详见 `fsm-operator-architecture`）：
   - 先派便宜的只读探索 `worker`（`taskKind="search"`）收集 Object/DAG/Ontology/状态表线索并落盘至 `<worktree>/.ha-scratch/explore-<slug>.md`；再交由 `planner` 读取线索按「每项目标配唯一 `table_engine`、先画图再填静态 `const TRANSITIONS` 表、Debug 优先查状态表」输出文件级机械蓝图，避免浪费昂贵的 Planner 模型做海量搜索。
   - 执行 `worker` 按蓝图在互不重叠 `writeScope` 并发落地、跑通纯查表单测与真实入口黑盒验证，并在提交前清理 `.ha-scratch/` 临时文件；`reviewer` 对手写状态机/双写判断、未授权 fallback、漏走 `finalize` 或缺黑盒证据一律 `verdict="rejected"` 打回。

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
