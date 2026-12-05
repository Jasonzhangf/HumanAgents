# 并发 Subagent 事件订阅、零槽位待机与无死锁状态机 DAG

状态：Approved（已绑定 `ha_operators::dag_sched_op::validate_and_evaluate_wait_subscription` 与第 30 项 Rust 本体门禁 `gate_concurrent_subagent_wait_subscription_deadlock_free`）

核心目标：当并发执行的 Subagent / Agent 需要等待其他 Agent 或 Subagent 的启动（`started`）或完成（`completed`）信号时，通过事件订阅立刻释放模型推理与并发槽位进入零消耗待机（Standby），在目标信号触发或异常终止时自动唤醒恢复，且在数学上严格无死锁。

---

## 组 1：并发 Subagent 事件订阅、零槽位待机与自动唤醒状态机 DAG

目的：描述 Subagent 发起订阅、原子防丢唤醒检查、释放槽位待机以及按事件自动唤醒恢复的完整生命周期。

```mermaid
flowchart TD
  Run(["Subagent 正在推理执行 (Running, 占用1槽位)"]):::boundary --> SubCall["调用 task.subscribe(targetIds, signal=started|completed, join=all|any)"]:::action
  SubCall --> Acyclic{"统一 Wait-For 图无环校验 (dependsOn U subscriptions)?"}:::decision

  Acyclic -->|"检测到环路 / 自环"| RejectCycle["立即拒绝 ERR_WAIT_CYCLE_DETECTED (保持 Running 改写计划)"]:::failure
  RejectCycle --> Run

  Acyclic -->|"无环 (DAG 成立)"| AtomicCheck{"原子检查目标当前状态 (Check-Before-Sleep)"}:::decision

  AtomicCheck -->|"目标已满足 (AlreadySatisfied)"| InstantResume["不进入待机，直接返回 triggeredBy 继续推理"]:::success
  InstantResume --> Run

  AtomicCheck -->|"必需目标已失败/停止/缺失 (UpstreamFailed)"| FailFast["立即返回失败目标清单，禁止无限等待"]:::failure
  FailFast --> Run

  AtomicCheck -->|"目标仍在途 (Standby)"| SaveCkpt[("保存 Checkpoint + 写入 WaitSubscription")]:::data
  SaveCkpt --> ReleaseSlot["释放并发槽位 (active.remove + drain_queue 立即放行排队生产者)"]:::action
  ReleaseSlot --> Standby[("Standby 零消耗待机 (不推理 / 不占槽位)")]:::data

  Standby -->|"目标发射 started / completed 且满足 join_mode"| WakeOk["移除订阅并高优入队唤醒 (附目标结果摘要)"]:::action
  WakeOk --> Resumed(["恢复 Running 继续推进直至 turn.end"]):::success

  Standby -->|"目标异常 Failed / Stopped / Archived"| WakeFail["上游失败传播：立即唤醒处理失败或降级"]:::failure
  WakeFail --> Resumed

  Standby -->|"巡检兜底检测到目标失联/终结"| WakeFail

  classDef boundary fill:#E9EEF5,stroke:#64748B,color:#0F172A,stroke-width:1.5px
  classDef action fill:#E8F1FF,stroke:#2563EB,color:#0F172A,stroke-width:1.5px
  classDef decision fill:#FFF4CC,stroke:#D97706,color:#0F172A,stroke-width:1.5px
  classDef data fill:#F1EAFE,stroke:#7C3AED,color:#0F172A,stroke-width:1.5px
  classDef success fill:#E8F7EE,stroke:#16A34A,color:#0F172A,stroke-width:1.5px
  classDef failure fill:#FDECEC,stroke:#DC2626,color:#0F172A,stroke-width:1.5px
```

---

## 组 2：四类并发死锁封口与无死锁不变量矩阵

| 死锁 / 活锁模式 | 典型场景 | 硬防线与算子机制 | 验证 Gate |
| --- | --- | --- | --- |
| 1. 环形等待死锁（Wait-For Cycle） | `A` 订阅 `B`、`B` 静态依赖 `C`、`C` 订阅 `A`，或自环 `A -> A` | 在统一有向图 `G = depends_on ∪ active_subscriptions` 上做 DFS 环路检测，成环当场返回 `CycleRejected` | `gate_concurrent_subagent_wait_subscription_deadlock_free` |
| 2. 丢失唤醒（Lost Wakeup Race） | `B` 在 `A` 提交订阅前 1ms 已经完成，导致 `A` 永远等不到事件 | 锁内原子执行 Check-Before-Sleep：目标已满足 `Started`/`Completed` 时直接返回 `AlreadySatisfied`，不入待机 | `gate_concurrent_subagent_wait_subscription_deadlock_free` |
| 3. 僵尸生产者永眠（Dead Producer） | `A` 等待 `B.completed`，但 `B` 失败、被急停或归档 | `All` 模式任一目标失败/停止/缺失，或 `Any` 模式全部目标死掉时，立即触发 `UpstreamFailed` 唤醒 + 巡检兜底 | `gate_concurrent_subagent_wait_subscription_deadlock_free` |
| 4. 并发槽位饥饿死锁（Slot Starvation） | 8 个任务全占满项目槽位并在等第 9 个排队中的生产者 `B` | 进入 `Standby` 时必须先保存 Checkpoint、释放 `active` 槽位并立即调用 `drain_queue()`，确保生产者永远有槽位可跑 | `validate_and_evaluate_wait_subscription` + 调度器零槽位约束 |
