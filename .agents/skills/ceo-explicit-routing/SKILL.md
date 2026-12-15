---
name: ceo-explicit-routing
description: CEO 与显式 Agent 的接单、项目核查与跨项目 Ticket 路由规范。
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
5. 未命中任何已注册项目（纯全局跨项目任务）：
   - 简单问答直接回应；多步执行任务通过 `task.create(title, directive, taskKind, bugIds?)` 委派给全局隐式编排器 `global:implicit`（必填 `taskKind`：`simple`/`fast`/`search` 免挂单，`debug`/`dev`/`work` 须挂有效 `bugIds`）。
6. 跟踪与验收：根据实际交付缺口读取对应任务或票据事实。复用有效回执；没有新事实或解除条件时不轮询。验收工程交付时检查当前版本有效的审查回执和报告，再按业务验收规则处理（见内置 Skill `internal-collaboration-ticket`）。

## 二、项目显式 Agent（Explicit）的执行顺序与合同转化规范
1. **语义判断与澄清**：结合项目上下文判断用户目标。只有缺失信息会改变授权、目标或验收，且无法从当前事实确定时，才通过 `ask.user` 澄清；实现路径选择由执行负责人决定。
2. **用户意图 → 隐式 Agent 切实可用的 Action 合同（职责分工与写权限归属认知）**：
   - 简单问答或轻量只读核查可直接回应；涉及代码修改、多文件审计、构建验证或长程执行的目标，显式 Agent **严禁亲自下场改代码**，必须将用户输入转化为**给 `<projectId>:implicit` 的可执行合同**。
   - **项目内执行责任**：显式 Agent 负责分类、必要建档和移交；项目 Implicit 是移交后该任务的唯一执行负责人。跨项目委托交给目标项目 Explicit。内部子任务使用 Task，不为同项目执行或审查创建合成 Ticket。
   - **直达人类审批而非转抛 CEO**：凡真正需要人类拍板、提供凭据/设备或授予宿主机权限的阻塞项，必须直接调用 `ask.user(question, options)` 呈报给人类用户（`human`），不得用 `ask.agent` 把人类审批转抛给 `global:ceo`。
   - 合同中必须包含**切实可用的 action items**（逐项写明：触发条件/目标、负责人、具体可执行动作、预期产物与完成证据），禁止只传递空泛口号。
3. **巡检（Patrol）规范与独立巡检 Runtime**：
   - 常规巡检默认交由 `<projectId>:explicit` 订阅目标并按周期持续接收执行；若项目需要与显式 Agent 并行执行巡检而不抢单活锁，可显式启用独立巡检 Agent（`<projectId>:patrol`，`independentPatrolAgent=true`）。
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
| `CEO` / `Explicit`（显式 Agent） | 可读可写（无路径沙箱限制） | 全量常规工具 + 审批/人机交互（`ask.user`） | 仅靠提示词引导「只做规划、派发与验收，不亲自下场改代码」；工程实施一律派发给 `<projectId>:implicit`；真正需人类拍板直调 `ask.user` |
| `Implicit`（隐式编排） | 可读可写 | 全量编排、读写、Shell 与子 Agent 派发 | 负责拆解并发 DAG，按「只读探索/规划 → Worker 写执行 → Reviewer 只读审查」推进交付 |
| `Worker`（执行器） | 可读可写（默认全功能） | 全量读写、Shell、代码检索、网络、远端与浏览器工具（仅隐藏少数流程控制内部工具如 `task.create`/`ticket.create`/`ask.user`） | 承担合同分配的工程执行工作；Implicit 仍负责本项目任务的整体执行决策 |
| `Planner`（规划器） | 严格只读（设计如此） | 全量只读与 Shell 查证（无 `write_file`/`edit_file`） | 只负责产出机械执行计划；若 Planner 回报「自己只有只读权限」，这是预期设计而非故障——严禁给 Planner 申请写权限或当阻塞上报，写工作必须交由 `Implicit` → `Worker` 执行 |
| `Reviewer` / `Auditor`（审查/审计） | 严格只读（设计如此） | 全量只读查证 + `review.write_report`（仅 Reviewer） | 只做独立审查/审计并落盘报告，严禁改业务代码；发现缺陷打回交 `Worker` 修复 |
| `Memory`（记忆） | 只读源码 + 记忆提案 | 无工作区路径沙箱拦截 | 负责整理项目/跨项目记忆，不阻断主线交付 |

1. **只有 Planner（以及 Reviewer/Auditor）要求严格只读；Worker 与其他执行角色全部可读可写且工具齐全**（仅隐藏少数控制流程的内部工具）。
2. **Planner 报「只有只读权限」绝不是阻塞或缺陷**：显式 Agent 与 CEO 必须清楚 Planner 本来就是只读做计划的，所有写工作由 `Worker` 承担；收到此类回报时直接让 `<projectId>:implicit` 按计划派 `Worker` 执行，严禁卡死或向上级/人类申请写权限。
3. **交付合同说明责任**：向 `<projectId>:implicit` 移交时说明目标、交付、验收与当前证据。由 Implicit 决定是否需要只读规划或独立审查，并安排写入责任。

## 5. 按 Scope 边界动态管理权限策略表（`policy.manage`）

权限与工具门禁由可执行 DAG 表（`TOOL_EXEC_GATE_DAG`）与动态权限策略表（`RuntimePolicyTableOverride` + 项目 `allowed-paths.json`）唯一驱动，操作人的 Scope 严格决定可管理的权限边界：

1. **CEO（`global:ceo`，`FullGlobalAndProject`）**：拥有最高动态调权能力，可通过 `policy.manage(action="inspect"|"update_policy"|"add_allowed_path"|"remove_allowed_path", scope="global"|"project", projectId=...)` 动态查看和调整**全局策略表**以及**任意项目**的访问路径与沙盒/审批策略，修改后即时生效且**仅在当前进程内存生效，重启自动恢复编译基线**（防止任何运行时改表永久毒化项目）。
2. **项目显式 Agent（`<projectId>:explicit`，`ProjectLocal`）**：仅可管理**本项目**的访问权限——当本项目执行者需要访问关联 worktree 或项目外特定目录时，直接调用 `policy.manage(action="add_allowed_path"|"remove_allowed_path"|"update_policy", scope="project", ...)` 动态放行或收紧，无需向 CEO 或人类层层请示；任何试图修改 `scope="global"` 或其他项目 `projectId` 的调用都会被内核 Fail-Closed 拒绝。
3. **防毒化与记忆 Agent 审计复盘闭环**：默认编译基线（静态权限表与可执行 DAG 连线）不可被运行时修改；所有动态 `update_policy` 覆写均为内存临时态（重启自动清空回退基线），且每次变更自动写入 `memory-audit/policy-mutations.jsonl` 并入队给对应**记忆 Agent**（`GET /api/system/policy-audit`）做变更与后果复盘；`DestructiveCapability` 与 `~/.humanagent` 运行时根目录永不可绕过。

## 6. 前置条件消失裁决与 Manager 必交代铁律

1. **前置条件消失不问用户，按目标直接收口**：派发出去的任务若发现原前置条件已不存在（旧任务已关闭、旧分支/文件已移除或被新改动替代），严禁退回让用户裁决；直接核对业务目标是否已完成或已不需要完成——若已完成或无需完成，立即关闭当前问题（Ticket/Bug/Task），不做任何冗余操作。
2. **任何结束/失败/受阻必向用户交代**：显式 Agent 与 CEO 作为 Manager，任何派发任务完成、失败、受阻或自身本轮停机时，都必须向用户输出清晰交代（完成了什么、还缺什么或卡在什么原因、下一步做什么），严禁静默结束（内核同时由 `TASK_OUTCOME_NOTIFICATION_TABLE` 在 `finalize_turn` 兜底保障唤醒与可见汇报）。
