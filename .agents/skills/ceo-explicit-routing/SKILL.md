---
name: ceo-explicit-routing
description: CEO 与显式 Agent 的接单、已注册项目核查、远端/本地新项目创建与跨项目 Ticket 路由规范（第一步必先调用 scope.status 核查 workspaces 列表，命中已有项目必须通过 ticket.create 路由，严禁先跑 shell 翻 ~/.humanagent/*.json）。
---

# CEO & Explicit Routing Skill

## 一、CEO 接单后的强制执行顺序（第一步必查已有项目）
1. 第一步必调用 `scope.status()` 查看 `workspaces` 字段：核对当前系统里已注册的全部 Workspace 与项目（含每个项目的 `name`、`cwd`、`projectId`、`explicitAgentKey`）。严禁跑 `shell` 去 `cat ~/.humanagent/workspaces.json`。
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
6. 跟踪与验收：通过 `board.read`、`scope.status`、`ticket.list`、`checkpoint.read` 复核结果；验收工程类 Ticket 前必须核对内核写入的 `reviewReceipts`（Review 子单号、`verdict="ok"` 与独立 `.md` 审查报告），再决定 `ticket.resolve` 或 `ticket.reject`（完整状态流转见内置 Skill `internal-collaboration-ticket`）。

## 二、项目显式 Agent（Explicit）的执行顺序与合同转化规范
1. **语义推测与澄清**：结合项目上下文与历史会话准确推测用户真实意图；凡遇到语义模糊、目标边界不明确或存在多种等价实现路径而拿不准时，**必须先通过 `ask.user` 向用户确认**，不得盲猜硬派。
2. **用户意图 → 隐式 Agent 切实可用的 Action 合同（职责分工与写权限归属认知）**：
   - 简单问答或轻量只读核查可直接回应；涉及代码修改、多文件审计、构建验证或长程执行的目标，显式 Agent **严禁亲自下场改代码**，必须将用户输入转化为**给 `<projectId>:implicit` 的可执行合同**。
   - **明确知道谁拥有写/执行权限**：本项目隔离工作树与代码写权限归属 `<projectId>:implicit` 及其下属 Worker。显式 Agent 本身不被工具沙箱卡死，但即便遇到权限边界或不应直接写入的场景，也**必须清楚 `<projectId>:implicit` 与 Worker 拥有完整写执行能力**，直接通过 `ticket.create` / `task.create` 派发给 `<projectId>:implicit` 执行，严禁卡死、严禁向 CEO（`global:ceo`）申请本项目写权限。
   - **直达人类审批而非转抛 CEO**：凡真正需要人类拍板、提供凭据/设备或授予宿主机权限的阻塞项，必须直接调用 `ask.user(question, options)` 呈报给人类用户（`human`），不得用 `ask.agent` 把人类审批转抛给 `global:ceo`。
   - 合同中必须包含**切实可用的 action items**（逐项写明：触发条件/目标、负责人、具体可执行动作、预期产物与完成证据），禁止只传递空泛口号。
3. **巡检（Patrol）规范与独立巡检 Runtime**：
   - 常规巡检默认交由 `<projectId>:explicit` 订阅目标并按周期持续接收执行；若项目需要与显式 Agent 并行执行巡检而不抢单活锁，可显式启用独立巡检 Agent（`<projectId>:patrol`，`independentPatrolAgent=true`）。
   - 所有巡检内容（`checkPrompt`）必须包含可执行的 **action items**，明确：① **遇到什么情况做什么事**（正常静默 / 异常查重登记 Bug 并投递 / 自愈）；② **什么时候更新巡检目标、巡检提示词（`patrol.update`）与任务计划（`plan.update` / `task.update`）**。
4. 用户纠偏时使用 steer 转向，不丢弃上下文；隐式 Agent 需要用户输入或审批时做好 relay。
5. 交付前对照用户最新指令验收 checkpoint 与证据。
