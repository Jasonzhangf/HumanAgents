# Ontology: 并发 Subagent 事件订阅、零槽位待机与无死锁 DAG

- 日期：2026-12-04
- 权威设计图：[docs/architecture/concurrent-subagent-standby-dag.md](../../docs/architecture/concurrent-subagent-standby-dag.md)
- 唯一算子 owner：`crates/ha-operators/src/dag_sched_op.rs`（`validate_and_evaluate_wait_subscription`）
- 可执行门禁：`crates/ha-runtime/tests/ontology_gates.rs`（`gate_concurrent_subagent_wait_subscription_deadlock_free`）

## 核心不变量

1. 零推理零槽位待机：并发 Subagent 依赖其他 Agent/Subagent 的 `started` 或 `completed` 信号时，通过事件订阅（`join_mode = all | any`）保存 Checkpoint 并立刻释放并发槽位进入 `Standby`，绝不空转轮询推理，也不占用项目并发槽位。
2. 统一 Wait-For 图严格无环：静态 `depends_on` 与动态 `WaitSubscription` 合并为统一 Wait-For 图，任何新增订阅成环（含自环与跨静态/动态混合环）均在提交瞬间返回 `CycleRejected`。
3. 原子防丢唤醒（Check-Before-Sleep）：订阅校验时若目标已达到 `Started` 或 `Completed`，直接返回 `AlreadySatisfied`，绝不进入休眠。
4. 失败传播防永眠：当目标进入 `Failed`、`Stopped` 或 `Archived`/缺失，若导致 `All` 无法达成或 `Any` 无存活候选，立即返回 `UpstreamFailed` 唤醒订阅者处理。
