---
name: internal-collaboration-ticket
description: HumanAgent Ticket ERP 状态流转、角色分工与门禁验收规范（明确 CEO / 显式 / 隐式 / Worker / Reviewer 在派发、执行、独立 .md Review、打回返工、交付验收与存量迁移各阶段的必填字段、前置动作与可选路径）。
---

# HumanAgent Ticket ERP 协作与状态流转规范

HumanAgent 的 Ticket 是覆盖跨项目与项目内交付的 ERP 工单系统：内核在每个状态迁移口做被动硬校验（缺必填字段或类型不匹配时直接拒绝并给出可选下一步），各角色在当前状态下按本 Skill 主动执行对应动作，推进工单进入下一阶段。

## 1. 角色 × 阶段 ERP 状态流转表

| 当前阶段 | 责任角色 | 进入下一步前必须主动完成的动作 | 内核卡控字段 | 可选路径 / 分支 |
| --- | --- | --- | --- | --- |
| 1. 接单与分类 | `CEO` / `Explicit` | 先判断请求属于「免挂单轻任务」还是「工程开发/排障」，再查重 `bug.search` / `ticket.list` | `kind` / `taskKind` 必填；严禁使用模糊 `kind="task"` | A. 简单问答/快速小改/只读调研/讨论 -> `simple` / `fast` / `search` / `discussion`（免挂 `bugIds`）<br>B. Bug/排障/需求/开发/工程 -> 先建或复用未关闭 Bug/Feature，再挂 `bugIds` |
| 2. 建单与派发 | `CEO` / `Explicit` | 跨项目或跨角色建单调 `ticket.create`；本项目内派发调 `task.create` | `bug`/`debug` 须挂未关闭 `BUG-*`；`feature` 须挂未关闭 `FEAT-*`；`dev`/`work` 须挂有效未关闭 `BUG-*` 或 `FEAT-*`（无效 ID 严禁静默丢弃） | A. 新任务 -> 严格按分类与 `bugIds` 派发<br>B. 已有存量旧单（迁移前 `kind="task"` 且未关闭）-> 显式传既有 `ticketId` 续办（免重新补挂单）<br>C. 仅跨项目沟通同步 -> 用 `comm.send` |
| 3. 执行编排 | `Implicit` / `Planner` / `Worker` | 在独占 worktree 按 `fsm-operator-architecture` 五层拆解（Object → 零 IO 状态机算子与 `enabled_operations` → 行为算子 → 薄骨架单出口 `finalize` + 冗余消融；Debug 按四层二分定位根因），完成纯算子单测与真实入口黑盒验证 | 子任务遵循 `writeScope` 与 `dependsOn` | A. `simple` / `fast` / `search` -> 完成后直接 `turn.end(succeeded)` / `ticket.resolve`<br>B. `debug` / `dev` / `work` -> 交付前必须先进入阶段 4（主动派独立 Reviewer） |
| 4. 交付前独立审查 | `Implicit` 发起 -> `Reviewer` 执行 | `Implicit` 在交付前主动调用 `task.create(subagentRole="reviewer", ...)`；`Reviewer` 只读核查代码与证据（门禁 1：结果正确性 + 算子/状态机唯一真源/零兜底/单出口/黑盒证据；门禁 2：计划符合度与旧分支消融），先调用 `review.write_report(content, title?)` 生成独立 `.md` 报告，再调用 `turn.end` | 仅 `Reviewer` 可调用 `review.write_report`；`Reviewer` 的 `turn.end(succeeded)` 必须显式传 `verdict`（`ok` / `rejected`）与匹配 `review.write_report` 的独立 `.md` `reportPath`（严禁内联文本或引用无关 `.md`） | 内核自动签发不可伪造的 `ReviewReceipt`（含 `reviewTicketId`、模型、`verdict`、摘要与 `.md` 路径）并写入父任务日志与 `tickets.jsonl` 父/根 Ticket |
| 5. 审查打回返工 | `Implicit` | 当最新回执为 `verdict="rejected"` 时，读取回执中的 `.md` 报告路径逐项修复，修复后重新派发 `Reviewer` 复核 | 最新 `ReviewReceipt` 为 `rejected` 时禁止 `turn.end(succeeded)` / `ticket.resolve` | A. 第 1–2 轮打回 -> 退回 Worker 修复并重审<br>B. 满 2 轮未收敛或发现上游阻断 -> 退回 `Explicit` / `CEO` 或 `ticket.reject` |
| 6. 交付验收与结案 | `Implicit` -> `Explicit` / `CEO` | 核对 Ticket 上挂载的 `reviewReceipts`（Review 子单号、结论 `ok`、独立 `.md` 报告与实测证据），然后收口 | `debug` / `dev` / `work` 的 `turn.end(succeeded)`、`ticket.resolve`、`task.close(succeeded)` 强校验最新 `ReviewReceipt.verdict == "ok"` 且 `.md` 文件存在非空；摘要必填 | A. 正常结案 -> `ticket.resolve` + 显式 `bug.update(status="resolved", ...)` + `task.close`<br>B. 重复/过时/放弃 -> `ticket.reject(reason="...")` + `bug.update(status="closed", resolution="obsolete: ...")`<br>C. 仅关闭过程子任务保留业务 Ticket -> `task.close(taskId=..., outcome="stopped", summary="...")`（`task.close` 仅关闭 Task，业务 Ticket 保持开放以供重派） |

## 2. 工具选型速查

| 场景 | 必用工具 | 目标对象 | 说明 |
| --- | --- | --- | --- |
| 跨项目显式 Agent 间沟通、同步进度 | `comm.send` | `<targetProjectId>:explicit` 或 `global:ceo` | 同步信息与协商，不直接侵入对方代码 |
| 派发免挂单轻任务 | `ticket.create`（`kind="simple"\|"fast"\|"search"\|"discussion"`）或 `task.create`（`taskKind="simple"\|"fast"\|"search"`） | 目标项目显式或本项目隐式 | 免挂 `bugIds` 与系统性 Review |
| 派发工程开发/排障任务 | 先 `bug.search` -> `bug.create`，再 `ticket.create`（`kind="bug"\|"debug"\|"feature"\|"dev"\|"work"`, `bugIds=[...]`）或 `task.create`（`taskKind="debug"\|"dev"\|"work"`, `bugIds=[...]`） | 目标项目显式或本项目隐式 | 派发入口强制校验单号存在、未关闭且类型匹配 |
| 独立只读审查产报告 | `review.write_report({ content, title? })` + `turn.end({ outcome: "succeeded", verdict, reportPath, summary })` | 仅 `SubagentRole::Reviewer` | 严禁内联代替报告；内核自动回写 `ReviewReceipt` 到 Ticket |
| 交付收口或退单作废 | `ticket.resolve({ ticketId, summary })` / `ticket.reject({ ticketId, reason })` | 对应 Ticket | 工程单 `ticket.resolve` 强卡独立 `.md` Review 回执；作废/重复走 `ticket.reject` |
| 权限不足或遇到外部阻断 | `permission.request` | 自动沿发起链路逐层上报 | 上级有权限直接 `approval.approve` / `approval.reject`；不可自决时 `approval.escalate` |

## 3. 存量任务迁移策略（升级不中断在途任务）

1. 已派发且正在运行的任务不会被派发门禁打断，可继续执行并正常派生内部 `worker` / `reviewer`。
2. 迁移前已创建且尚未关闭的旧 `kind="task"` Ticket，允许显式 Agent 传入既有 `ticketId` 继续派发推进，不强制补建 Bug 单；但所有新建派发严格走新分类与 `bugIds` 校验。
3. 在途工程任务执行完毕准备交付（`turn.end(succeeded)` / `ticket.resolve` / `task.close`）时，若尚未有独立 `.md` Review 回执，门禁会拒绝交付并明确提示缺失字段与可选动作——此时隐式 Agent 应按本 Skill 阶段 4 主动派发独立 `reviewer` 生成 `.md` 报告并取得 `verdict="ok"` 回执，随后即可顺利结案。

## 4. 跨项目封装红线

1. 严禁越权直接修改其他项目的代码目录、直接访问其他项目的 `:implicit`，或将其他项目任务混入本项目的 Board。
2. 跨项目协作一律挂单到目标项目的 `<projectId>:explicit`，由目标项目显式 Agent 自行拆解、执行并在结案后回传。

## Swarm 统一表驱动编排契约（Leader + Worker 动态多 Swarm）
- **团队拓扑（`Leader + Worker`）**：默认 `Explicit`（或 `CEO`）即为主 `Leader`，直接 `swarm.spawn(role="worker" | "reviewer" | "planner", writeScope=[...], workspaceCwd=...)` 并行带队后 `turn.end` 让出推理槽位进入 `Idle`；多独立并发任务时 `swarm.spawn(role="lead", ...)` 指认新二级 `Sub-Leader` 带队执行并汇总回传（最大深度=2，禁 `Lead -> Lead` 套娃）。
- **Swarm 四原语（同表 `aliases` 兼容）**：`swarm.spawn`、`swarm.send`、`swarm.list`、`swarm.read`。轮次入口自动出队核销收件箱注入 `<swarm-updates>`；独立 Reviewer `.md` `ReviewReceipt` 仅在结案唯一出口（`ticket.resolve` / `task.close(outcome="succeeded")`）卡控。
