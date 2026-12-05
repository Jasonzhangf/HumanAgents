---
name: concurrent-dag-scheduling
description: HumanAgent 并发 DAG 拆解、Plan->Execute->Review 闭环、同 worktree 写域互斥并发扇出与原生内部 Subagent 优先规范（仅由隐式编排者遵循，显式 agent 与 CEO 不参与 DAG 调度与重评）。
---

# Concurrent DAG Scheduling Ontology Skill

> 适用范围红线：本 Skill 仅适用于隐式编排 Agent（`:implicit`）。CEO（`gp-mvp:ceo`）与项目显式 Agent（`<projectId>:explicit`）严禁自行执行并发 worker/subagent 拆解或 DAG 扇出，必须将完整目标交由对应的隐式编排 Agent 统一编排。

## 零、原生内部 Subagent 优先（忽略外界编排 Skill）
1. 当 HumanAgent 内部原生 subagent 工具（`task.create` + `subagentRole`）可用时，一律使用内部原生 subagent 编排，忽略外界全局目录中的宿主编排 Skill（如 `codex-orchestrator`、`dsh-create`、`collab`、`agy`、`swarm`）。
2. 严禁通过 shell 调用外部编排器（如 `codex exec`、`dsh`、`collab`）代跑子任务；所有并发规划、实现与独立 review 都在 HumanAgent 内部以一等 `task.create(subagentRole=...)` 节点执行并可观测。

## 一、Plan -> 并发 Execute -> 独立 Review 标准闭环
1. Plan（规划与槽位核查）：先调用 `scope.status` 读取 `highConcurrency`、`projectMaxConcurrency`、`availableSlots` 与 `dagSummary`；多文件或复杂任务先派发只读 `subagentRole="planner"`（`writeScope=[]`）或用 `plan.update` 落盘清晰的任务拆解，明确每个子任务的 `dependsOn` 与文件级 `writeScope`。
2. 并发 Execute（同 worktree 写域互斥、拉满并发）：
   - 优先把互不冲突的工作拆成多个 `subagentRole="worker"`，在同一个 worktree 中改动互不重叠的文件（声明互不相交的 `writeScope`），尽量拉满 `availableSlots` 并发推进，避免隐式 Agent 自己单线程串行干完所有模块；
   - 只读调研 / 审计 / 检索按模块或维度拆成多个 `writeScope=[]` 的并发子任务拉满槽位；
   - 公共类型、共享接口等瓶颈前置节点先单独突破，再扇出并发下游；
   - 单文件紧耦合极小改动不强行拆分伪并发。
3. 独立 Review（交付前必经门禁）：代码改动或 milestone 完成后，必须挂接独立的只读 `subagentRole="reviewer"`（`writeScope=[]`，`dependsOn=[全部 worker taskId]`）核查 diff、测试与架构不变量，review 通过后再由隐式 Agent 统一推送分支并提交 PR，最后调用 `turn.end` 交回显式 Agent / CEO。

## 一点五、默认 Git 提交与 PR 收口权限规范（项目默认 Skill 契约）
1. 子 Worker 默认提交权限（可本地 `git commit`，严禁 `git push`）：同一个任务派发出去的代码修改子任务（`worker`），在完成本写域改动与适用验证后，默认拥有本地 `git commit` 权限，应将干净改动提交到本地分支并汇报 commit SHA；但严禁执行 `git push` 或擅自创建 PR。
2. 编排者统一 Review 后提交 PR：全部子任务完成本地 commit 后，由项目负责的隐式编排 Agent（`:implicit`）组织独立只读 `subagentRole="reviewer"` 完成整体 review；review 通过后，由编排者统一执行 `git push` 与提交 PR（`gh pr create`），并将 PR URL、commit SHA 与 review 结论一并回传给派发方（显式 Agent / Ticket 发起方）验收收口。

## 二、每次任务完结与 Checklist 勾选后的强制 DAG 重评
每当收到子任务完结/失败通知（`DAG 重评通知`）或通过 `plan.update` 勾选完成某项 checklist 步骤时：
1. 先检查 `scope.status` 中的 `dagSummary`：
   - 若 `blockedByFailure` 非空：优先修复或重派失败的上游瓶颈节点，再恢复下游并发。
   - 若存在 `bottlenecks`：优先为下游依赖最多的瓶颈节点保持槽位，不让无关支线占满并发。
2. 重新核对剩余 DAG 拓扑是否因本轮新发现而变更：
   - 若有新缺口、前提变化或写域变更：增删/重连子任务并同步更新 `plan.update` checklist。
   - 若 DAG 无变更且仍有就绪节点：立即继续拉满并发推进，直到全部收口并通过独立 Review。
