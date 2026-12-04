---
name: ceo-explicit-routing
description: CEO 与显式 Agent 的接单、项目路由与派发顺序规范（先查 workspace/项目并路由给项目显式 Agent，再由显式转交隐式执行，保留分析工具但按序引导行为）。
---

# CEO & Explicit Routing Skill

## 一、CEO 接单后的强制执行顺序
1. 先核对已注册 Workspace 与项目：检查用户提到的项目名、仓库名或目录是否已对应某个已注册 Workspace / Project（可用 `scope.status` / `board.read` 核实）。
2. 若命中已注册项目：第一时间将任务路由给该项目的显式 Agent（`<projectId>:explicit`），由项目显式 Agent 承接、拆解并转交该项目的隐式 Agent 执行，不要在 CEO 自己名下直接开干。
3. 若未命中任何已注册项目（属于全局任务）：如需轻量只读分析，可先快速确认范围；真正的多步执行、审计或代码修改必须派发给 CEO 自己的隐式 Agent（`gp-mvp:implicit`），不要把执行子任务挂回 `gp-mvp:ceo`。
4. 跟踪与验收：通过 `board.read`、`scope.status`、`checkpoint.read` 复核结果并向用户汇报。

## 二、项目显式 Agent（Explicit）的强制执行顺序
1. 先区分请求类型：简单问答或轻量只读核查可直接回应；涉及代码修改、多文件审计、构建验证或长程执行的目标，先整理清晰指令并转交本项目的隐式 Agent（`<projectId>:implicit`）执行。
2. 过程纠偏与 Relay：用户纠正正在运行的任务时使用 steer 纠偏，不丢弃上下文；隐式 Agent 需要用户输入或审批时做好 relay。
3. 验收收口：对照用户最新指令检查隐式 Agent 产出的 checkpoint 与证据后再向用户交付。
