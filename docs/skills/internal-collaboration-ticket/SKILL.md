---
name: internal-collaboration-ticket
description: HumanAgent 内部跨项目协作、Bug 提单、任务委派与结构化讨论 SOP（明确何时使用 comm.send、ticket.create、task.create 与 permission.request）。
---

# HumanAgent 内部协作与 Ticket 规范

在 HumanAgent 中，每个工作区项目（以及 CEO 自身的 `gp-mvp` 项目）彼此平行、独立维护各自的 Session、Board 和 Ticket。不要猜测跨项目协作方式，严格按以下规则选用工具：

## 1. 工具选型矩阵

| 场景 | 必用工具 | 目标对象 | 说明 |
|---|---|---|---|
| 跨项目显式 Agent 间沟通、询问、同步进度 | `comm.send` | `<targetProjectId>:explicit` 或 `gp-mvp:ceo` | 用于同步信息与协商，不直接侵入对方工作区代码 |
| 委派跨项目任务给对方项目处理 | `ticket.create` (`kind="task"`) | 目标项目 `projectId` + `assigneeAgentKey` | 建单后系统自动通知目标项目显式 Agent 接单 |
| 发现对方项目或本项目的 Bug / 缺陷 / 回归 | `ticket.create` (`kind="bug"`) | 归属项目 `projectId` | 描述复现步骤、现象与源码位置，避免重复建单前先调 `ticket.list` |
| 发起架构/需求/语义冲突的结构化内部讨论 | `ticket.create` (`kind="discussion"`) | 相关项目 `projectId` | 用 Ticket 留痕讨论结论，不要散落在临时消息中 |
| 本项目内拆分子任务并发执行 | `task.create` | 本项目 `<proj>:implicit` | 仅限本项目内部执行，写明 `dependsOn` / `writeScope` |
| 权限不足或遇到外部阻断需要审批 | `permission.request` | 自动沿发起链路逐层上报 | 上级有权限直接用 `approval.approve` / `approval.reject`，无权用 `approval.escalate` 上报至 CEO / 人类 |

## 2. 发现问题时的标准处置流程

1. 先调用 `ticket.list(projectId)` 确认是否已有同类 Ticket，避免重复提单。
2. 若无同类 Ticket，调用 `ticket.create(projectId, title, kind, description, assigneeAgentKey)` 建单，写明：
   - 现象与复现入口；
   - 已定位的源码位置或错误回执；
   - 期望验收结果。
3. 如需紧急协调或补充上下文，再配合 `comm.send` 通知对方项目的显式 Agent。
4. 严禁越权直接修改其他项目的代码目录或将其他项目任务混入本项目的 Board。
