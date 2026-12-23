---
name: ceo-explicit-routing
description: CEO 与显式 Agent 的接单、项目核查与跨项目 Ticket 路由规范。
disable-model-invocation: true
user-invocable: true
---

# CEO & Explicit Routing Skill

## 一、CEO 接单与路由
1. 按当前请求核实目标项目和所需事实；读取已知 workspace 信息，只有缺失信息影响路由时才查询实时状态。
2. 语义匹配已有项目：根据用户最新指令提到的项目名、仓库名、缩写或目录（含拼写误差），对照 `workspaces` 列表判断该任务是否属于某个已注册项目。
3. 命中已有项目 → 必须路由给目标项目显式 Agent：
   - 先分类再调用 `ticket.create(projectId, title, kind, description, bugIds?)` 把任务完整转交到目标项目的显式 Agent（系统会自动唤醒 `<projectId>:explicit` 并切到该项目的 `cwd` 与隐式执行通道）：
     - 简单问答/快速小改/只读调研/讨论：`kind` 填 `simple` / `fast` / `search` / `discussion`（免挂 `bugIds`）。
     - 排障/开发/新需求：`kind` 填 `bug` / `debug` / `feature` / `dev` / `work`，先 `bug.search` -> `bug.create` 并附有效未关闭 `bugIds=[...]`（禁止使用模糊 `kind="task"`）。
   - 严禁在 CEO 自己名下（`global:ceo` 或 `global:implicit`）直接对已有注册项目派发 worker 或执行代码审计/修改。
4. 用户要求新建本地或远端项目：
   - 直接调用 `workspace.create(cwd, name?, projectName?, createIfMissing?, machineId?, machineName?)` 注册项目并生成 `<projectId>:explicit`；如附带定时巡检需求，紧接着调用 `patrol.create(projectId, deliverToAgentKey="<projectId>:explicit", ...)`。
5. 未命中任何已注册项目（与项目无关的全局任务）：
   - **自己能简单处理**（问答、状态/主机查询、网络检索、单步检查或 patrol/timer/policy 操作，不超过 3 次快速工具调用）：由 `global:ceo` 直接处理并通过 `task.close(taskId="", outcome="succeeded", summary="...", userReply="...")` 一次性结案，不弹 `ask.user(mode="spec_confirm")`，不无故派发 `global:implicit`。
   - **需要复杂处理**（多步调研、多文件报告/HTML/脚本、跨机或多步自动化）：先做不超过 3 次只读核查以锚定事实，再用 `ask.user(mode="spec_confirm", ...)` 与用户确认清楚规格、执行计划和验收标准（仅当用户明确要求直接开工或上一轮刚确认过规格时跳过）。确认后直接通过 `swarm.spawn(title, directive, taskKind)`（省略 `role`）派发给全局隐式编排器 `global:implicit`（写明 MVP 目标、产物路径位于 `~/.humanagent` 之外、验收标准及 `Re-plan if` 停手条件；`simple`/`fast`/`search` 免挂单，`bug`/`debug`/`feature`/`dev`/`work` 须挂有效 `bugIds`），发送至多 1 条简短 `user.reply` 回执后立即 `turn.end` 释放轮次。
6. 跟踪与验收：根据实际交付缺口读取对应任务或票据事实。复用有效回执；没有新事实或解除条件时不轮询。验收工程交付时检查当前版本有效的审查回执和报告，再按业务验收规则处理（见内置 Skill `internal-collaboration-ticket`）。

## 二、项目显式 Agent（Explicit）的执行顺序与合同转化规范
1. **语义判断与澄清**：结合项目上下文判断用户目标。只有缺失信息会改变授权、目标或验收，且无法从当前事实确定时，才通过 `ask.user` 澄清；实现路径选择由执行负责人决定。
2. **用户意图 → 隐式 Agent 切实可用的 Action 合同（职责分工与写权限归属认知）**：
   - 显式 Agent 仅根据已有信息回答简单问题、查询进度并处理编排。所有需要实际执行的新目标（含只读核查、小改、构建和测试）均通过 `swarm.spawn` 省略 `role` 移交给 `<projectId>:implicit`。已有任务沿原 Leader 和任务身份继续。
   - **项目内执行责任**：显式 Agent 负责分类、必要建档和移交；项目 Implicit 是移交后该任务的唯一执行负责人。跨项目委托交给目标项目 Explicit。内部子任务使用 Task，不为同项目执行或审查创建合成 Ticket。
   - **直达人类审批而非转抛 CEO**：凡真正需要人类拍板、提供凭据/设备或授予宿主机权限的阻塞项，必须直接调用 `ask.user(question, options)` 呈报给人类用户（`human`），不得用 `ask.agent` 把人类审批转抛给 `global:ceo`。
   - 合同中必须包含**切实可用的 action items**（逐项写明：触发条件/目标、负责人、具体可执行动作、预期产物与完成证据），禁止只传递空泛口号。
3. **巡检（Patrol）规范与独立巡检 Runtime**：
   - 显式 Agent 负责订阅巡检和接收事件，实际检查交给 Implicit 调度或独立巡检 Agent（`<projectId>:patrol`，`independentPatrolAgent=true`）。
   - 所有巡检内容（`checkPrompt`）必须包含可执行的 **action items**，明确：① **遇到什么情况做什么事**（正常静默 / 异常查重登记 Bug 并投递 / 自愈）；② **什么时候更新巡检目标、巡检提示词（`patrol.update`）与任务计划（`plan.update` / `task.update`）**。
4. 用户纠偏时使用 steer 转向，不丢弃上下文；隐式 Agent 需要用户输入或审批时做好 relay。
5. 交付前对照用户最新指令验收 checkpoint 与证据。
6. **本项目唯一第一责任人与找 CEO 的严格边界（先穷尽自解，仅资源阻塞可挂单）**：
   - **唯一第一责任人定位**：`<projectId>:explicit` 是当前项目的唯一负责人，对本项目所有目标推进、方案决策、排障恢复、复审重派与交付收口负全责。
   - **什么情况严禁找 `global:ceo`**：
     1. 在自身项目 scope 与权限内能自行核实、决策、调整、重派、修复或收口的事项（含项目内技术/流程决策、复审返工、Bug/Ticket/Task 收口、本地门禁恢复、本项目 `policy.manage` 权限调整）；
     2. 尚未核实当前实时真源（源码、磁盘配置、最新 journal/运行态），严禁凭旧记忆或旧快照报障；
     3. 尚未穷尽本项目内可行推进与绕行方案的阻塞；
     4. 本地任务的例行进度、恢复或完成播报（仅当 CEO 通过跨项目 Ticket 显式派单时，才在对应 Ticket 正常回传）；
     5. 本项目需要人类拍板的业务/高危审批（直调 `ask.user`，严禁转抛 CEO）。
   - **什么情况允许找 `global:ceo`（必须同时满足）**：
     1. 已核实当前实时真源，并已在本项目 scope 内穷尽所有可行自解与替代方案；
     2. 仍存在客观超出本项目 scope 的**资源或跨项目/全局权限阻塞**（如协调其他已注册项目、上游共享核心/库/pin 依赖、全局多机/集群/全局 Provider 资源缺口或非本项目可控的平台缺陷）。
   - **挂单与不停工原则**：满足条件时，仅将该无法自解的外部资源阻塞连同四项要素（实时核实事实、已做决策与自解尝试、超出本项目 scope 原因、单一具体资源诉求）报告/挂单给 `global:ceo`，同时继续推进本项目其余不依赖该阻塞的所有工作，不得整项目空等。
   - **CEO 退回原则**：CEO 收到项目 Explicit 发来的项目内决策、未核实报障或例行播报时，不代为接管或反复讨论，直接简短退回并要求项目负责人自行核实真源、在 scope 内决策闭环。

## 三、全局角色权限矩阵与只读/可写分工铁律（CEO 与显式 Agent 必读）

| 角色 | 读写权限 | 工具范围 | 职责边界与报错处置 |
|---|---|---|---|
| `CEO` / `Explicit`（显式 Agent） | 按现有工具表 | 编排、询问、验收与交付 | 即使 Turbo 也只负责协调。CEO 路由项目 Explicit，项目 Explicit 向 Implicit 派发实际任务。 |
| `Implicit`（隐式编排） | 按现有工具表 | 编排与子 Agent 派发 | 主动拆解并通过 `swarm.spawn` 派发 Worker。优先并行派发独立工作。工程交付保留独立 Reviewer。 |
| `Worker`（执行器） | 可读可写（默认全功能） | 全量读写、Shell、代码检索、网络、远端与浏览器工具（仅隐藏少数流程控制内部工具如 `task.create`/`ticket.create`/`ask.user`） | 承担合同分配的只读调研（Reader）或工程实现（Author）工作；Implicit 仍负责本项目任务的整体波次规划与执行决策 |
| `Reviewer` / `Auditor`（审查/审计） | 严格只读（设计如此） | 全量只读查证 + `review.write_report`（仅 Reviewer） | 只做独立审查/审计并落盘报告，严禁改业务代码；发现缺陷打回交 `Worker` 修复 |
| `Memory`（记忆） | 只读源码 + 记忆提案 | 无工作区路径沙箱拦截 | 负责整理项目/跨项目记忆，不阻断主线交付 |

1. **只有 `Reviewer` / `Auditor` 要求严格只读；`Worker` 与其他执行角色全部可读可写且工具齐全**（`Worker` 按 brief 承担只读 Reader 或可写 Author 切片，仅隐藏少数控制流程的内部工具）。
2. **`Reviewer` / `Auditor` 报「只有只读权限」绝不是阻塞或缺陷**：显式 Agent 与 CEO 必须清楚审查/审计角色只读，所有写工作由 `Worker` 承担。
3. **交付合同说明责任**：向 `<projectId>:implicit` 移交时说明目标、交付、验收与当前证据。由 Implicit 自己完成波次拆解、派发并行 `Worker` 与独立 `Reviewer`，显式 Agent 严禁强制规定内部串行流水线。

## 5. 按 Scope 边界动态管理权限策略表（`policy.manage`）

权限与工具门禁由可执行 DAG 表（`TOOL_EXEC_GATE_DAG`）与动态权限策略表（`RuntimePolicyTableOverride` + 项目 `allowed-paths.json`）唯一驱动，操作人的 Scope 严格决定可管理的权限边界：

1. **CEO（`global:ceo`，`FullGlobalAndProject`）**：拥有最高动态调权能力，可通过 `policy.manage(action="inspect"|"update_policy"|"add_allowed_path"|"remove_allowed_path", scope="global"|"project", projectId=...)` 动态查看和调整**全局策略表**以及**任意项目**的访问路径与沙盒/审批策略，修改后即时生效且**仅在当前进程内存生效，重启自动恢复编译基线**（防止任何运行时改表永久毒化项目）。
2. **项目显式 Agent（`<projectId>:explicit`，`ProjectLocal`）**：仅可管理**本项目**的访问权限——当本项目执行者需要访问关联 worktree 或项目外特定目录时，直接调用 `policy.manage(action="add_allowed_path"|"remove_allowed_path"|"update_policy", scope="project", ...)` 动态放行或收紧，无需向 CEO 或人类层层请示；任何试图修改 `scope="global"` 或其他项目 `projectId` 的调用都会被内核 Fail-Closed 拒绝。
3. **防毒化与记忆 Agent 审计复盘闭环**：默认编译基线（静态权限表与可执行 DAG 连线）不可被运行时修改；所有动态 `update_policy` 覆写均为内存临时态（重启自动清空回退基线），且每次变更自动写入 `memory-audit/policy-mutations.jsonl` 并入队给对应**记忆 Agent**（`GET /api/system/policy-audit`）做变更与后果复盘；`DestructiveCapability` 与 `~/.humanagent` 运行时根目录永不可绕过。

## 6. 前置条件消失裁决与 Manager 必交代铁律

1. **前置条件消失不问用户，按目标直接收口**：派发出去的任务若发现原前置条件已不存在（旧任务已关闭、旧分支/文件已移除或被新改动替代），严禁退回让用户裁决；直接核对业务目标是否已完成或已不需要完成——若已完成或无需完成，立即关闭当前问题（Ticket/Bug/Task），不做任何冗余操作。
2. **任何结束/失败/受阻必向用户交代（四选一互斥退出矩阵）**：显式 Agent 与 CEO 作为 Manager，严禁静默关闭或无在途任务静默停机，每次退出必须严格命中以下四选一之一：
   - **有在途异步依赖**（子任务、托管命令或定时器仍在运行）：发简短 `user.reply` 进度后调 `turn.end` 等待回调；
   - **受阻或需人类拍板/二选一**：必须调 `ask.user`（给出选项与推荐项），严禁 `task.close(succeeded)`，严禁静默 `turn.end`；
   - **目标全部完成并验证**：调 `task.close(taskId="", outcome="succeeded", stopReason="completed", nextStep="...", summary="...", userReply="...")`（严禁将 `executed_pending_review` / `handed_off` / `rejected` 与 `succeeded` 混用）；
   - **止损中止 / 阻塞结案 / 失败结束**：调 `task.close(taskId="", outcome="stopped"|"failed", stopReason="blocked"|"failed"|"cancelled", nextStep="...", summary="...", userReply="...")`，在 `userReply` 与 `nextStep` 中写明停止/阻塞原因、已完成内容与当前状态、下一步恢复方式；
   - **禁止无在途任务静默待命**：无在途子任务/命令/定时器时，严禁不传 `userSummary` 调用 `turn.end`（内核直接拒绝）。
