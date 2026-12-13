---
name: internal-collaboration-ticket
description: HumanAgent 业务档案（Bug/Feature）、独立跨主体协作承诺（Ticket）、执行生命周期（Task）与免子票独立 .md Review 交付验收规范。
---

# HumanAgent 协作承诺、任务编排与交付验收规范

HumanAgent 严格区分四类核心对象的唯一职责：`Bug / Feature` 记录业务档案与解决情况，`Ticket` **仅记录跨项目等独立责任主体之间的协作承诺**，`Task` 记录具体执行生命周期（无票工程任务直接在 `task.created` 持久化 `bugIds`），`ReviewReceipt` 为独立只读 `Reviewer Task` 签发的不可变版本绑定证据（同项目内部审查不建 Review Ticket）。

## 1. 角色 × 阶段状态流转表

| 当前阶段 | 责任角色 | 必须主动完成的动作 | 内核准入与验收算子卡控 |
| --- | --- | --- | --- |
| 1. 接单与分类 | `CEO` / `Explicit` | 区分轻任务（`simple` / `fast` / `search` / `discussion`）与工程任务（`bug` / `debug` / `feature` / `dev` / `work`）；工程任务先 `bug.search` -> `bug.create` / `bug.reopen` | `SWARM_DISPATCH_ADMISSION_TABLE` 强制要求明确 `taskKind`/`kind`，拒绝模糊 `kind="task"` 与关闭态/跨项目不匹配 `bugIds` |
| 2. 同项目移交 vs 跨项目建票 | `CEO` / `Explicit` | 同项目执行直接 `task.create(targetAgent="<proj>:implicit", taskKind=..., bugIds=[...])`（不建同项目 Ticket）；跨项目委托调用 `ticket.create(projectId="<other>", ...)` 投递对方 `:explicit` | 同项目禁止自动铸造合成 Ticket；跨项目严禁直连对方 `:implicit` 或绑跨项目 `parentTaskId` |
| 3. Swarm 编排与执行 | `Implicit` -> `Planner` / `Worker` | 按 `concurrent-dag-scheduling` 选择路径：已明确范围与验收的单一交付直派一个 Worker；复杂工程按项目规则探索/规划，独立 `writeScope` 才并发（全部免内部子票，直接继承 `bugIds`） | 统一等待图在持久化前拒绝死锁环；代码变更自动推进父任务 `deliveryVersion` |
| 4. 免子票独立审查 | `Implicit` -> `Reviewer` | 调用 `task.create(subagentRole="reviewer", ...)`；`Reviewer` 调用 `review.write_report` 写入独立 `.md` 报告后 `turn.end(outcome="succeeded", verdict="ok"|"rejected", reportPath="...", summary="...")` | 内核自动签发绑定 `reviewerTaskId`、`reviewedTaskId`、`reviewedDeliveryVersion` 的 `ReviewReceipt`（禁止执行者自签；审后新改代码自动令旧回执失效） |
| 5. 结构化交付验收 | `Implicit` -> `Explicit` / `CEO` | `turn.end` 仅交回执行责任，不自动 `resolve` 工程 Ticket；由零 IO 纯算子 `adjudicate_engineering_delivery_acceptance` 与六种 `deliveryOutcome` 统一把关 `task.close(succeeded)`、`ticket.resolve`、`system:reconcile` 与 `availableOperations` | 仅 `deliveryOutcome="verified_delivered"` 且最新 `ReviewReceipt(verdict="ok")` 版本新鲜、`.md` 报告有效时才允许工程任务结案、Ticket `resolve` 与 `bug.update(status="resolved")` |
