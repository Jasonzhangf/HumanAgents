---
name: internal-collaboration-ticket
description: HumanAgent 业务档案（Bug/Feature）、跨主体协作承诺（Ticket）、执行生命周期（Task）与仅结项单次独立 .md Review 交付验收规范。
---

# HumanAgent 协作承诺、任务编排与交付验收规范

HumanAgent 严格区分四类核心对象的唯一职责：`Bug / Feature` 记录业务档案与解决情况，`Ticket` **仅记录跨项目等独立责任主体之间的协作承诺**，`Task` 记录具体执行生命周期（无票工程任务直接在 `task.created` 持久化 `bugIds`），`ReviewReceipt` 为结项时独立只读 `Reviewer Task` 签发的版本验收证据（同项目内部审查不建 Review Ticket，`L0` 低风险机械验证通过任务自动豁免独立 Reviewer）。

## 1. 角色 × 阶段状态流转表

| 当前阶段 | 责任角色 | 必须主动完成的动作 | 内核准入与验收算子卡控 |
| --- | --- | --- | --- |
| 1. 需求二分与规格确认 | `CEO` / `Explicit` | 普通问答/只读查询直答并 `task.close`；工程需求先快速摸底并调用 `ask.user(mode="spec_confirm", ...)` 与用户确认规格（用户明确“直接开工”除外），再建/绑 `Bug`/`Feature` | `ASK_USER_BRIEF_MODE_TABLE` 与 `SWARM_DISPATCH_ADMISSION_TABLE` 校验结构化要素与 `bugIds` |
| 2. 同项目移交 vs 跨项目建票 | `CEO` / `Explicit` | 同项目移交调用 `swarm.spawn` 投递 `<projectId>:implicit`（不建同项目 Ticket）并 `turn.end` 待命；跨项目委托调用 `ticket.create(projectId="<other>", ...)` 投递对方 `:explicit` | 在途委派未收口期间内核压制伪 `isTaskConclusion` 结案卡；跨项目严禁直连对方 `:implicit` |
| 3. 单轨 Swarm 执行 | `Implicit` -> `Worker` | `L0`（`<=3` 非高危文件）由 Implicit 单兵直办；`L1`/`L2` 并发派发无冲突 `Worker`，所有子任务完成后单轨交回 Leader（`WakeLeader`） | 统一等待图防死锁；子任务文件变更幂等计入父任务 `deliveryVersion` |
| 4. 仅结项单次独立审查 | `Implicit` -> `Reviewer` | `L0` 免派 Reviewer；`L1`/`L2` 仅在**全部切片完成结项时**派发至多 1 次 `task.create(subagentRole="reviewer", ...)`，写入独立 `.md` 报告后 `turn.end(verdict="ok"\|"rejected", reportPath="...")` | 禁止中间切片审查与执行者自签；有效 `verdict="ok"` 回执（`ver > 0 && ver <= current`）在结项收尾期间保鲜有效，消融过期重审死循环 |
| 5. 结构化交付验收 | `Implicit` -> `Explicit` / `CEO` | 由零 IO 纯算子 `adjudicate_engineering_delivery_acceptance` 与六种 `deliveryOutcome` 统一把关 `task.close(succeeded)`、`ticket.resolve`、`system:reconcile` 与 `availableOperations` | 达到 `deliveryOutcome="verified_delivered"`（`L0` 机械验证通过或 `L1`/`L2` 具备有效结项 `ReviewReceipt(verdict="ok")` 与 `.md` 报告）方可结案与 `bug.update(status="resolved")` |
