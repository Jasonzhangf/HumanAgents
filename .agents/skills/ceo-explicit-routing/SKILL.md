---
name: ceo-explicit-routing
description: CEO 与显式 Agent 的接单、已注册项目核查与跨项目路由规范（第一步必先调用 scope.status 核查 workspaces 列表，命中已有项目必须路由给该项目的 explicitAgentKey，不得在 CEO 自己名下执行已有项目任务）。
---

# CEO & Explicit Routing Skill

## 一、CEO 接单后的强制执行顺序（第一步必查已有项目）
1. 第一步必调用 `scope.status` 查看 `workspaces` 字段：核对当前系统里已注册的全部 Workspace 与项目（含每个项目的 `name`、`cwd`、`projectId`、`explicitAgentKey`）。
2. 语义匹配已有项目：根据用户最新指令提到的项目名、仓库名、缩写或目录（含拼写误差），对照 `workspaces` 列表判断该任务是否属于某个已注册项目。
3. 命中已有项目 → 必须路由给目标项目显式 Agent：
   - 调用 `task.create(title, directive, toAgentKey="<目标项目的 explicitAgentKey>")`，把任务完整转交到目标项目的显式 Agent（系统会自动记录路由并切到该项目的 `cwd` 与隐式执行通道）。
   - 严禁在 CEO 自己名下（`gp-mvp:ceo` 或 `gp-mvp:implicit`）直接对已有注册项目派发 worker 或执行代码审计/修改。
4. 未命中任何已注册项目（纯全局跨项目任务）：
   - 可先做轻量核查确认范围；多步执行任务通过 `task.create(toAgentKey="gp-mvp:implicit", ...)` 派发给 CEO 自己的隐式 Agent。
5. 跟踪与验收：通过 `board.read`、`scope.status`、`checkpoint.read` 复核结果并向用户汇报。

## 二、项目显式 Agent（Explicit）的执行顺序
1. 简单问答或轻量只读核查可直接回应；涉及代码修改、多文件审计、构建验证或长程执行的目标，先整理清晰指令并转交本项目的隐式 Agent（`<projectId>:implicit`）执行。
2. 用户纠偏时使用 steer 转向，不丢弃上下文；隐式 Agent 需要用户输入或审批时做好 relay。
3. 交付前对照用户最新指令验收 checkpoint 与证据。
