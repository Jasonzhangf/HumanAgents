---
name: internal-collaboration-ticket
description: HumanAgent 内部跨项目协作、Bug 提单、任务委派与结构化讨论 SOP（明确何时使用 comm.send、ticket.create、bug.create、task.create 与 permission.request）。
---

# HumanAgent 内部协作与 Ticket 规范

在 HumanAgent 中，每个工作区项目与全局总控节点（`global`）彼此平行、独立维护各自的 Session、Board 和 Ticket。不要猜测跨项目协作方式，严格按以下规则选用内置工具：

## 1. 工具选型矩阵

| 场景 | 必用工具 | 目标对象 | 说明 |
| --- | --- | --- | --- |
| 跨项目显式 Agent 间沟通、询问、同步进度 | `comm.send` | `<targetProjectId>:explicit` 或 `global:ceo` | 用于同步信息与协商，不直接侵入对方工作区代码 |
| 委派跨项目任务给对方项目处理 | `ticket.create` (`kind="task"`) | 目标项目 `projectId` + `assigneeAgentKey` | 建单后系统自动通知目标项目显式 Agent 接单 |
| 记录或查重 Bug / 缺陷 / 回归 | `bug.search` -> `bug.create` / `bug.reopen` | 归属项目 `projectId` | 先查重再提单，保留复现入口与源码定位 |
| 发起架构/需求/语义冲突的结构化内部讨论 | `ticket.create` (`kind="discussion"`) | 相关项目 `projectId` | 用 Ticket 留痕讨论结论，不要散落在临时消息中 |
| 本项目内拆分子任务并发执行 | `task.create` | 本项目 `<proj>:implicit` | 仅限本项目内部执行，写明 `dependsOn` / `writeScope` |
| 权限不足或遇到外部阻断需要审批 | `permission.request` | 自动沿发起链路逐层上报 | 上级有权限直接用 `approval.approve` / `approval.reject`，无权用 `approval.escalate` 上报至 CEO / 人类 |

## 2. 发现问题时的标准处置流程

1. 先调用 `ticket.list(projectId)` 或 `bug.search(...)` 确认是否已有同类记录，避免重复提单。
2. 若无同类记录，调用 `ticket.create(projectId, title, kind, description, assigneeAgentKey)` 或 `bug.create(...)`，写明现象、复现入口、源码位置与期望验收结果。
3. 如需紧急协调或补充上下文，再配合 `comm.send` 通知对方项目的显式 Agent。
4. 严禁越权直接修改其他项目的代码目录、直接访问其他项目的 `:implicit`，或将其他项目任务混入本项目的 Board。
