---
name: internal-collaboration-ticket
description: "HumanAgent Durable Execution collaboration model covering Bug/Feature archives, cross-project Tickets, Task execution lifecycle, Single-Owner Liveness, and Version-Bound ReviewReceipt verification."
disable-model-invocation: false
user-invocable: true
---

# HumanAgent 协作、任务与交付验收规范

> 架构语义：`Durable Execution`（持久化执行）、`Single-Owner Liveness`（执行权守恒）、`Orchestrator-Workers`、`Maker-Checker`（独立只读签发 `ReviewReceipt`）与 `PDP / PEP Separation`（统一表引擎裁决）。

四类对象的唯一职责：`Bug / Feature` 记录业务档案；`Ticket` 仅记录跨项目独立主体间的协作承诺；`Task` 记录具体执行生命周期（同项目工程任务直接在 `task.created` 绑定可选 `bugIds`）；`ReviewReceipt` 为结项时独立只读 Reviewer 签发的版本绑定验证证明（`Version-Bound Verification Attestation`，`L0` 低风险机械验证通过任务豁免）。

| 阶段 | 角色 | 核心动作 | PDP 内核门禁约束 |
| --- | --- | --- | --- |
| 1. 需求分流与确认 | `CEO` / `Explicit` | 普通问答直答并 `task.close`；需求清晰直接派发；仅存在真实歧义或高风险取舍时触发 HITL Interrupt：`ask.user(mode="spec_confirm", ...)` | `bugIds` 为可选追踪项（`ArchiveRequirement::None`，无需前置 `bug.search` / `bug.create`；显式传入非法 ID 仍 Fail-Closed 拒绝） |
| 2. 同项目 vs 跨项目 | `CEO` / `Explicit` | 同项目用 `swarm.spawn` 移交 `<projectId>:implicit`（不建同项目 Ticket）并 `turn.end`；跨项目委托用 `ticket.create(projectId="<other>", ...)` 发给对方 `:explicit` | 跨项目禁止直连 `:implicit`；在途委派未收口时不发提前结案卡 |
| 3. 单轨执行 | `Implicit` -> `Worker` | `L0`（`<=3` 非高危文件）Implicit 单兵直办；`L1`/`L2` 按 `writeScope` 并发派发 `Worker`，完成后统一回流 Leader（`WakeLeader`） | 变更幂等计入 `deliveryVersion`；遇两次连续失败即停并上报 |
| 4. 结项单次审查 | `Implicit` -> `Reviewer` | `L0` 豁免；`L1`/`L2` 在全部切片通过验证后派发最多 1 次只读 Reviewer，`review.write_report` 写 `.md` 后 `turn.end(verdict, reportPath)` | 禁止中间切片审查与自审自签 |
| 5. 交付结算 | `Implicit` -> `Explicit`/`CEO` | 仅当 `deliveryOutcome="verified_delivered"` 时允许 `task.close(succeeded)`、`ticket.resolve` 与 `bug.update(status="resolved")` | 非 `verified_delivered` 拒绝标为已解决 |
