---
name: internal-collaboration-ticket
description: "Durable Agent collaboration contract: Bug/Feature ledger, cross-project SLA Tickets, Single-Owner Lease Tasks, and Version-Bound ReviewReceipt."
disable-model-invocation: false
user-invocable: true
---

# HumanAgent 分层协作、单主租约与版本绑定验收规范

> 架构语义：`Durable Multi-Agent Runtime`（持久化多智能体运行时）、`Single-Owner Lease & Epoch Fencing`（单主执行租约与纪元围栏）、`Coordinator -> Orchestrator -> Scoped Worker` 分层拓扑、`Version-Bound Verification Attestation`（版本绑定独立签收 `ReviewReceipt`）与 `PDP / PEP Separation`（唯一表引擎裁决）。

四类领域对象的唯一职责：`Bug / Feature` 记录持久业务档案；`Ticket` 严格收敛为跨项目独立主体间的 SLA 协作契约；`Task` 承载域内具体执行租约生命周期（同项目工程直接在 `task.created` 按需绑定可选 `bugIds`）；`ReviewReceipt` 为结项时独立只读 Reviewer 绑定 `deliveryVersion` 签发的核验回执（`L0` 低风险机械验证通过任务豁免）。

| 阶段 | 角色 | 核心动作 | PDP 内核门禁约束 |
| --- | --- | --- | --- |
| 1. 需求分流与确认 | `Supervisor (CEO)` / `Coordinator (Explicit)` | 普通问答直答并 `task.op(action="close")`；需求清晰直派；仅存在真实歧义或高危取舍时触发 `Structured HITL Interrupt`：`ask.user(mode="spec_confirm", ...)` | `bugIds` 为可选追踪项（`ArchiveRequirement::None`，无需前置 `ledger.op(action="bug_search"|"bug_create")`；显式传入非法 ID 仍 Fail-Closed 拒绝） |
| 2. 域内 Task vs 跨项目 Ticket | `Supervisor` / `Coordinator` | 同项目用 `swarm.spawn` 移交单一 `<projectId>:implicit`（`Multi-Orchestrator Burst Fan-Out` 仅在 `berserkMode=true` 时开启，严禁建同项目 Ticket）并 `turn.end`；跨项目用 `ledger.op(action="ticket_create", projectId="<other>", ...)` 发给对方 `:explicit` | 跨项目禁止直连 `:implicit`；在途委派未收口时不发提前结案卡 |
| 3. 单轨并发扇出执行 | `Orchestrator (Implicit)` -> `Scoped Worker` | `L0`（`<=3` 非高危文件）Orchestrator 直办；`L1`/`L2` 按 `writeScope` 单轮并发扇出 `Worker`，完成后经幂等事件回流 Orchestrator（`WakeLeader`） | 变更幂等推进 `deliveryVersion`；连续两次失败立即 Fail-Fast 停手并上报 |
| 4. 版本绑定单次核验 | `Orchestrator` -> `Reviewer` | `L0` 豁免；`L1`/`L2` 在全部切片通过验证后派发最多 1 次只读 Reviewer，`task.op(action="write_review")` 写 `.md` 后 `turn.end(verdict, reportPath)` | 受 `Handoff Loop Circuit Breaker`（10 轮上限）保护，禁止中间切片审查与自审自签 |
| 5. 交付验收结算 | `Orchestrator` -> `Coordinator` / `Supervisor` | 仅当 `deliveryOutcome="verified_delivered"` 时由 `adjudicate_engineering_delivery_acceptance` 放行 `task.op(action="close", outcome="succeeded")`、`ledger.op(action="ticket_resolve")` 与 `ledger.op(action="bug_update", status="resolved")` | 非 `verified_delivered` 严禁标为已解决 |
