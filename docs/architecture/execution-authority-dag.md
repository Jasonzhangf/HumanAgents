# HumanAgent 全链路任务闭环与执行权守恒 DAG

状态：Current（已与 `crates/ha-runtime` 运行时实现和 25 项可执行 Ontology Gate 对齐）

核心不变量：
1. 任务在 `task.close` 达到 `Closed` 之前，执行权（`current_owner`）始终必须由唯一活跃驱动方持有，不存在无驱动方的静默停机开口。
2. 存在任何在途子任务（含独立 review）或未结案跨项目 Ticket 时，严禁以 `outcome="succeeded"` 提前关闭父任务。
3. 任何子任务、独立 review 或跨项目 Ticket 结案后，无论父任务处于打开还是已关闭状态，都存在唯一的自动唤醒通路驱动责任人继续推进直到 `Closed` 或 `Waiting(user)`。

---

## 组 1：主任务执行权守恒与合法出口 DAG

目的：约束 CEO / 项目显式 Agent 的所有推进与停机出口，封堵纯文本停机、`creator_id="user"` 绕过、过早关闭与踢皮球死循环。

```mermaid
flowchart TD
  Start(["用户输入 / 回复"]):::boundary --> Explicit["CEO / 项目显式 Agent (Running)"]:::action
  Explicit --> ExitGate{"选择出口动作"}:::decision

  ExitGate -->|"task.create / task.handoff"| PingPong{"防踢皮球熔断 (同对>=2 或 累计>=4)"}:::decision
  PingPong -->|"未超限"| Implicit["项目隐式编排 Agent (Running)"]:::action
  PingPong -->|"触发熔断"| WaitUser["Waiting (current_owner = user, 含可点击选项)"]:::data

  ExitGate -->|"ticket.create"| TicketOpen[("跨项目 Ticket Open/InProgress")]:::data
  ExitGate -->|"ask.user(question, options)"| WaitUser

  ExitGate -->|"turn.end / 纯文本"| AuthCheck{"存在在途子任务/Ticket 或 非user的Agent发起人?"}:::decision
  AuthCheck -->|"是 (合法等待回执)"| AwaitCallback[("挂起等待自动唤醒")]:::data
  AuthCheck -->|"否 (无接收方)"| RejectEnd["拒绝静默停机 (提醒2次后自动转 ask.user)"]:::failure
  RejectEnd --> Explicit
  RejectEnd -->|"2次提醒未收口"| WaitUser

  ExitGate -->|"task.close(succeeded)"| CloseGuard{"存在在途子任务 或 未结案Ticket?"}:::decision
  CloseGuard -->|"是 (拒绝过早关闭)"| RejectClose["拒绝 task.close，要求等回执或先显式停止"]:::failure
  RejectClose --> Explicit
  CloseGuard -->|"否 (全部已收口)"| Closed(["Closed (级联关闭 ReadyForReview 子任务)"]):::success

  ExitGate -->|"task.close(stopped/failed)"| Aborted(["Closed (Stopped/Failed)"]):::failure
  WaitUser -->|"人类点击选项或输入 (重置熔断计数)"| Explicit

  classDef boundary fill:#E9EEF5,stroke:#64748B,color:#0F172A,stroke-width:1.5px
  classDef action fill:#E8F1FF,stroke:#2563EB,color:#0F172A,stroke-width:1.5px
  classDef decision fill:#FFF4CC,stroke:#D97706,color:#0F172A,stroke-width:1.5px
  classDef data fill:#F1EAFE,stroke:#7C3AED,color:#0F172A,stroke-width:1.5px
  classDef success fill:#E8F7EE,stroke:#16A34A,color:#0F172A,stroke-width:1.5px
  classDef failure fill:#FDECEC,stroke:#DC2626,color:#0F172A,stroke-width:1.5px
```

---

## 组 2：隐式并发子波次与孤儿待验收自动唤醒 DAG

目的：保证隐式 Agent 拆分的全部子 Worker（含独立 review）完成后，通过 DAG 解锁 + Phase 2 + Phase 3 无缝衔接，绝不落入父任务已关而子任务失联的黑洞。

```mermaid
flowchart TD
  ImpStart(["隐式编排 Agent 接收任务"]):::boundary --> Split["拆分子波次 task.create (subagentRole + writeScope互斥 + dependsOn)"]:::action
  Split --> Worker["并发子 Worker / 独立 Reviewer (Running)"]:::action
  Worker --> WorkerExit{"子任务结束方式"}:::decision

  WorkerExit -->|"turn.end / task.handoff"| ChildRFR[("ReadyForReview / Succeeded / Failed")]:::data
  WorkerExit -->|"permission.request"| ChildBlk[("Blocked (current_owner = creator_id)")]:::data

  ChildRFR --> DagReeval["notify_dag_reevaluation: 解锁下游 dependsOn 子任务"]:::action
  DagReeval --> AnomalyScan{"inspect_task_anomalies 自动唤醒扫描"}:::decision
  ChildBlk --> AnomalyScan

  AnomalyScan -->|"Phase 2: 父任务未关闭 且 全部子波次结束"| WakeParent["自动入队唤醒父任务 (附完整子波次回执)"]:::action
  WakeParent --> ImpResume(["父任务继续推进或交回 Explicit"]):::success

  AnomalyScan -->|"Phase 3: ReadyForReview 且 无打开父任务 (顶层或父已关闭)"| OwnerCheck{"current_owner 为 CEO / Explicit?"}:::decision
  OwnerCheck -->|"是"| WakeOwner["自动入队唤醒 CEO / Explicit 汇报并收口"]:::action
  WakeOwner --> OwnerResume(["CEO / Explicit 执行 ticket.resolve / ask.user / task.close"]):::success
  OwnerCheck -->|"否 (仍归属 Implicit)"| DiagFlag[("启动诊断/scope.status 暴露 orphan_ready_for_review")]:::failure

  AnomalyScan -->|"Phase 1: 磁盘 Running/Queued 但不在活跃池"| OrphanAlert["通知 holder 与 creator 恢复或重派"]:::failure

  classDef boundary fill:#E9EEF5,stroke:#64748B,color:#0F172A,stroke-width:1.5px
  classDef action fill:#E8F1FF,stroke:#2563EB,color:#0F172A,stroke-width:1.5px
  classDef decision fill:#FFF4CC,stroke:#D97706,color:#0F172A,stroke-width:1.5px
  classDef data fill:#F1EAFE,stroke:#7C3AED,color:#0F172A,stroke-width:1.5px
  classDef success fill:#E8F7EE,stroke:#16A34A,color:#0F172A,stroke-width:1.5px
  classDef failure fill:#FDECEC,stroke:#DC2626,color:#0F172A,stroke-width:1.5px
```

---

## 组 3：跨项目 Ticket 挂单、结案与兜底回调 DAG

目的：保证跨项目挂单（如 CEO -> 目标项目 Explicit）在目标项目完成 `ticket.resolve` / `ticket.reject` 后，即使原发起任务已关闭，仍能 100% 唤醒发起方收口。

```mermaid
flowchart TD
  TktStart(["发起方调用 ticket.create"]):::boundary --> TktRec[("Ticket = Open (记录 from_task_id 与 linked_task_id)")]:::data
  TktRec --> TargetExp["自动创建并入队目标项目 Explicit Triage 任务"]:::action
  TargetExp --> TargetExec["目标项目接单 (in_progress) 并派发本项目 Implicit 执行与 Review"]:::action
  TargetExec --> TktDone{"目标项目结案 (ticket.resolve / ticket.reject)"}:::decision

  TktDone --> CloseTriage["自动关闭目标项目 linked_task_id Triage 任务"]:::action
  CloseTriage --> OriginCheck{"发起方 from_task_id 仍未关闭?"}:::decision

  OriginCheck -->|"是"| WakeOrigin["注入 task.input 并立即入队唤醒 from_task_id"]:::action
  OriginCheck -->|"否 (已关闭或缺失)"| SpawnCb["自动创建并入队 [Ticket 结案回调] 任务给 from_agent_key"]:::action

  WakeOrigin --> OriginResume(["发起方继续推进并向用户汇报/收口"]):::success
  SpawnCb --> OriginResume

  classDef boundary fill:#E9EEF5,stroke:#64748B,color:#0F172A,stroke-width:1.5px
  classDef action fill:#E8F1FF,stroke:#2563EB,color:#0F172A,stroke-width:1.5px
  classDef decision fill:#FFF4CC,stroke:#D97706,color:#0F172A,stroke-width:1.5px
  classDef data fill:#F1EAFE,stroke:#7C3AED,color:#0F172A,stroke-width:1.5px
  classDef success fill:#E8F7EE,stroke:#16A34A,color:#0F172A,stroke-width:1.5px
  classDef failure fill:#FDECEC,stroke:#DC2626,color:#0F172A,stroke-width:1.5px
```

---

## 全状态推进与封口核对表

| 状态 / 场景 | 历史开口（已封堵） | 现行框架硬门禁 / 自动推进机制 | 下一合法驱动方 |
| --- | --- | --- | --- |
| 父任务 `task.close(succeeded)` | 子任务（含独立 review）仍在途时允许父任务关闭 | `live_child_ids` 与 `live_outgoing_ticket_ids` 非空时直接拒绝关闭 | 在途子任务 / Ticket 回执 |
| 子任务进入 `ReadyForReview` 且父任务已关闭 | Phase 2 跳过已关闭父任务，Phase 3 仅看顶层任务，导致失联 | Phase 3 覆盖顶层任务与父任务已关闭/终态/缺失的 `ReadyForReview` 任务 | 自动入队唤醒 `CEO` / `Explicit` |
| 人类发起任务（`creator_id="user"`）调用 `turn.end` | 将 `"user"` 误判为可静默交回的发起人，绕过 `ask.user` 与 `task.close` | 仅非 `"user"` 的 Agent 发起人允许 `turn.end` 交回；对人类必须走 `ask.user` 或 `task.close` | 人类点击选项或终态 `Closed` |
| 跨项目 `ticket.resolve` / `ticket.reject` | 原 `from_task_id` 已关闭时只发聊天记录不唤醒 | 原任务未关闭时直接唤醒原任务；已关闭或缺失时自动创建回调任务入队唤醒 `from_agent_key` | 发起方 Agent 汇报与收口 |
| 同对 Agent 反复交接 | A <-> B 无限踢皮球 | 同对 `>= 2` 次或累计 `>= 4` 次自动熔断转 `Waiting(user)` 带选项 | 人类拍板并重置计数 |
| 显式 Agent / CEO 单 Runtime 边界 | 多个 Ticket 或 `comm.send` 同时拉起多个显式 Runtime | `drain_queue` 强制 CEO/Explicit/Memory 并发 `= 1`，`comm.send` 合并到已有单 Runtime；仅 `:implicit` 可多并发 | 1 个显式入口路由 -> N 个隐式并发 |
| 非显式 Agent 人机入口隔离 | 用户在隐式/记忆视图误发消息 | UI 隐藏 `#chat-form` 展示只读栏，后端 `/api/chat` 硬拒绝非显式直聊 | 全部用户输入仅经 CEO / Explicit |
| 单次派发往前完成 | 历史路径任务被重复派发第二份 | `task.create` / `ticket.create` 拦截同项目同标题在途重复派发；方向正确则往前做完 | 唯一在途任务向前收口 |
| Worker 提交与编排者 PR 分工 | Worker 私自 push 或无权限 commit | 默认 Skill 约定 Worker 可本地 `git commit` 禁 `git push`，编排者组织独立 review 后统一 `git push` + `gh pr create` | 编排者统一 PR -> 显式验收 |
| 待用户审批视觉提醒 | 待审批任务静默在左侧栏易遗漏 | 左侧项目行与 Agent 行在 `waitingCount > 0` 时琥珀色闪动提示，同时显式 Agent 聊天流输出清晰汇报 | 用户点击选项或审批继续 |
| 任务结案自动激活记忆 Agent | 结案后记忆 Agent 一直空闲 | `task.close` / `ticket.resolve` 自动创建独立 `[记忆审计]` 任务交 `<proj>:memory` 扫描架构、Skill 与记忆并自闭 | 记忆审批面板由用户裁决 |
