---
name: ceo-explicit-routing
description: CEO 与交互 Agent 的需求分析二分法、派单前 Spec 确认、项目核查与跨项目 Ticket 路由规范。
---

# CEO & Explicit Routing Skill

## 一、CEO 接单与路由
1. 按当前请求核实目标项目和所需事实；读取已知 workspace 信息，只有缺失信息影响路由时才查询实时状态。
2. 语义匹配已有项目：根据用户最新指令提到的项目名、仓库名、缩写或目录（含拼写误差），对照 `workspaces` 列表判断该任务是否属于某个已注册项目。
3. 命中已有项目 → 路由给目标项目交互 Agent（`<projectId>:explicit`）：
   - 先分类再调用 `ticket.create(projectId, title, kind, description, bugIds?)` 转交目标项目交互 Agent：
     - 简单问答/快速小改/只读调研/讨论：`kind` 填 `simple` / `fast` / `search` / `discussion`（免挂 `bugIds`）。
     - 排障/开发/新需求：`kind` 填 `bug` / `debug` / `feature` / `dev` / `work`，先 `bug.search` -> `bug.create` 并附有效未关闭 `bugIds=[...]`（禁止使用模糊 `kind="task"`）。
   - 严禁在 CEO 自己名下（`global:ceo` 或 `global:implicit`）直接对已有注册项目派发 worker 或执行代码修改。
4. 用户要求新建本地或远端项目：调用 `workspace.create(...)` 注册并生成 `<projectId>:explicit`；如附带跨机/全局资源健康巡检需求，由 CEO 统一通过 `patrol.create(..., targetProjectIds=["<projectId>"], scriptCommand=..., deliverToAgentKey="<projectId>:explicit")` 纳入全局巡检（单项目内部普通定时任务则由 `<projectId>:explicit` 用 `timer.schedule(scheduleKind="interval"|"daily", ...)` 承载）。
5. 未命中任何已注册项目（纯全局跨项目任务）：简单问答直接回应；多步全局任务若存在规格或范围分歧先用 `ask.user(mode="spec_confirm", ...)` 与用户确认规格，确认后通过 `task.create(...)` 委派给 `global:implicit`。
6. 跟踪与验收：复用有效回执，无新事件不轮询；在途委派未收口期间不提前发结案卡。

## 二、项目交互 Agent（Explicit）的需求二分法与合同转化规范
1. **需求分析二分法（普通问题直接答 vs 需求任务先确认 Spec）**：
   - **普通问题 / 状态查询 / 只读代码解释**：`<= 3` 步只读工具查清后直接回答并调用 `task.close` 收口，**严禁**弹 `ask.user(mode="spec_confirm")`；项目空闲时 `<= 2` 个非高危文件的零歧义小改同样由交互 Agent 直接一步完成并 `task.close`。
   - **工程需求 / 新功能 / 重构 / 多步修复**：先用 `<= 3` 步只读摸底代码事实；除非用户已明确指示“直接开工 / 直接落地 / 不用确认”或刚确认过规格，否则散出派单前必须调用 `ask.user(mode="spec_confirm", question="...", specSummary="...", executionPlan="...", acceptanceCriteria="...", openQuestions="...", recommended="...", options=["确认规格立即开工", ...])` 复述规格、列出拿不准的分歧并确认开工。
2. **确认后并发非阻塞派发（Action 合同移交 `<projectId>:implicit`）**：
   - 规格确认后，通过 `swarm.spawn`（省略 `role`）将包含 Layer 1 核心目标、验收命令、2–3 条 `Re-plan if` 停手条件与 Layer 2 排除项的合同移交 `<projectId>:implicit`（同项目不建合成 Ticket），随即调用 `turn.end` 挂起释放运行态，保持聊天入口随时并发响应新请求。
   - **直达人类审批而非转抛 CEO**：执行受阻确需人类拍板、凭据或高危授权时，调用 `ask.user(mode="approval_blocker", ...)`（填齐 6 项审批要素与 `options`）直呈人类用户，不得用 `ask.agent` 转抛 `global:ceo`。
3. **全局巡检（`global:patrol`）与单项目定时任务（`timer.schedule`）边界**：
   - 持久化巡检（`global:patrol`）与记忆（`global:memory`）均为全局单例，共享 `<= 2` 后台并发槽位并在前台工程任务繁忙时自动让路，禁止单项目自开独立巡检。
   - 单项目内的周期/定时任务统一通过 `timer.schedule(scheduleKind="interval"|"daily", intervalMinutes/timeOfDay, title, reason)` 创建。
   - 全局巡检优先采用**双轨聚合脚本执行**：高频周期由内核零 Token 直跑 `scriptCommand`（`"builtin:host-cluster-health"` 或聚合检查脚本），退出码 `0` 且无 `alert` 静默落盘，仅脚本异常/告警或每 `activeSweepEveryNRounds` 轮低频兜底时才唤醒 `global:patrol` 逐项目巡检；启动发现历史遗留项目级 `PatrolJob` 时，由 `global:ceo` 通过 `patrol.update(reclassifyAs="project_timer" | "global_patrol")` 显式分流归口。
4. 用户中途变更需求或纠偏时通过 `swarm.send(..., deliveryMode="steer")` 实时转向既有 Leader，不另起炉灶丢弃上下文。
5. **本项目唯一第一责任人与找 CEO 的严格边界**：项目内技术/流程决策、复审返工、门禁恢复与本地收口一律由 `<projectId>:explicit` 闭环，严禁未核实实时真源或将项目内事务上抛 `global:ceo`；仅在核实真源并穷尽项目内方案后仍存在跨项目或全局资源/权限阻塞时，才创建独立跨项目 Ticket 请求 `global:ceo` 协调，同时继续推进不依赖该阻塞的工作。

## 三、全局角色权限矩阵与单轨分工铁律

| 角色 | 读写权限 | 工具范围 | 职责边界与单轨闭环 |
|---|---|---|---|
| `CEO` / `Explicit`（交互 Agent） | CEO 只读；Explicit 空闲可直改微任务、繁忙自动剥离写工具 | 编排、单轨 `ask.user`、验收与交付 | 普通问题直答；工程需求先 `spec_confirm` 确认规格再派发后台并保持并发响应 |
| `Implicit`（隐式编排 Leader） | 可读可写 | 编排、L0 直办与子 Agent 派发 | `L0` 单兵一步完成；`L1`/`L2` 并行扇出 `Worker`，所有子任务单轨回传 Leader，仅在结项时派至多 1 次 `Reviewer` |
| `Worker`（执行器） | 可读可写（默认全功能） | 全量读写、单轨 Shell、代码检索、远端与浏览器工具 | 端到端完成只读 Reader 或可写 Author 切片并单轨交回 Leader；`>5s` 命令自动无损转托管休眠等待中断唤醒 |
| `Reviewer` / `Auditor`（审查/审计） | 严格只读 | 全量只读查证 + `review.write_report`（仅 Reviewer） | 仅在 `L1`/`L2` 结项时做一次性综合独立审查并落盘 `.md` 报告，结果单轨交回 Leader |
| `global:patrol` / `global:memory` | 全局后台单例 | 共享 `<= 2` 后台并发（前台忙自动压降/让路） | 巡检走双轨聚合脚本直跑（异常才唤醒）+ 逐项目慢速兜底；记忆结项异步提炼长期规律 |
