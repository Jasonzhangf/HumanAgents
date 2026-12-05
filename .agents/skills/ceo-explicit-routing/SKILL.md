---
name: ceo-explicit-routing
description: CEO 与显式 Agent 的接单、已注册项目核查、跨项目 Ticket 路由与单隐式委派规范（严禁 CEO 与显式 Agent 自行拆解并发 subagent/worker；所有并发拆解与 DAG 编排仅由隐式 Agent 承担）。
---

# CEO & Explicit Routing Skill

## 零、硬角色边界（CEO 与显式 Agent 共同遵守）
1. CEO 与项目显式 Agent 均不具备直接改写文件能力，也不具备派发 subagent（`worker` / `reviewer` / `planner`）或扇出多并发子任务的能力。
2. 所有多文件审计、代码实现、独立 review 与并发 DAG 拆解，必须由对应项目的隐式编排 Agent（`<projectId>:implicit`）或全局隐式编排 Agent（`gp-mvp:implicit`）统一承接和扇出。
3. CEO 与显式 Agent 每次只需将完整目标整理为一条清晰、内聚的任务交接给隐式编排 Agent，严禁自己循环调用 `task.create` 扇出一排子 worker。

## 一、CEO 接单后的强制执行顺序（第一步必查已有项目）
1. 第一步必调用 `scope.status` 查看 `workspaces` 字段：核对当前系统里已注册的全部 Workspace 与项目（含每个项目的 `name`、`cwd`、`projectId`、`explicitAgentKey`）。
2. 语义匹配已有项目：根据用户最新指令提到的项目名、仓库名、缩写、近期对话或目录，对照 `workspaces` 列表判断该任务是否属于某个已注册项目。
3. 命中已有项目 → 必须路由给目标项目显式 Agent：
   - 调用 `ticket.create(projectId="<目标项目ID>", title, kind="task", description)`，将完整需求挂单到目标项目的显式 Agent（系统会自动唤醒对方显式 Agent 接单并由其内部隐式 Agent 执行）。
   - 严禁在 CEO 自己名下（`gp-mvp:ceo` 或 `gp-mvp:implicit`）直接对已有注册项目派发 worker 或执行代码审计/修改。
4. 未命中任何已注册项目（纯全局跨项目协调任务）：
   - 先做轻量核查确认范围；再调用一次 `task.create(title, directive)` 将完整全局目标交由 `gp-mvp:implicit` 统一拆解并发子任务执行。
5. 跟踪与验收：通过 `board.read`、`scope.status`、`checkpoint.read`、`ticket.list` 复核结果并向用户汇报收口。

## 二、项目显式 Agent（Explicit）的执行顺序
1. 简单问答或轻量只读核查可直接回应；涉及代码修改、多文件审计、构建验证、独立 review 或长程执行的目标，整理为一条完整、内聚的指令，调用一次 `task.create(title, directive)` 交给本项目的隐式编排 Agent（`<projectId>:implicit`）去拆分并发子任务与 DAG。
2. 严禁显式 Agent 自己拆出多个 worker/reviewer 子任务。
3. 用户纠偏时使用 steer 转向，不丢弃上下文；隐式 Agent 需要用户输入或审批时做好 relay。
4. 默认交付与 Git 提交权限：派发给项目隐式 Agent 的代码任务默认遵循项目 Skill 约定——子 Worker 改完代码后默认允许本地 `git commit`（严禁 `git push`），由项目负责的隐式编排者在独立 review 通过后统一 `git push` 并提交 PR，再交回显式 Agent 验收收口。
5. 交付前对照用户最新指令验收 checkpoint、PR URL 与证据，并在无在途子任务后正式关闭或向用户发起 `ask.user(options)`。
