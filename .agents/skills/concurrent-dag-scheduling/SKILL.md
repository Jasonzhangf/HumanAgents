---
name: concurrent-dag-scheduling
description: HumanAgent 并发 DAG 拆解、瓶颈优先与任务完结/Checklist 勾选重评语态（仅由隐式编排者遵循，显式 agent 不参与 DAG 调度与重评；框架只卡无环、写域互斥与唤醒）。
---

# Concurrent DAG Scheduling Ontology Skill

> 适用范围红线：本 Skill 仅适用于隐式编排 Agent（`:implicit`）。CEO（`gp-mvp:ceo`）与项目显式 Agent（`<projectId>:explicit`）严禁自行执行并发 worker/subagent 拆解或 DAG 扇出，必须将完整目标交由对应的隐式编排 Agent 统一编排。

## 一、拆解前必查
1. 调用 `scope.status` 读取当前项目的 `highConcurrency`、`projectMaxConcurrency`、`availableSlots` 与 `dagSummary`（当前瓶颈、受阻节点、写域延迟）。
2. 先对目标做 DAG 依赖分析：标明每个子任务的 `dependsOn`（前置节点）与 `writeScope`（写入文件/目录；只读任务传空 `[]`）。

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
