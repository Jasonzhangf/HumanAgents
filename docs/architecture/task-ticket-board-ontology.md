# Task / Ticket / Bug(Feature) / Board 语义 Ontology、状态机与防卡死事件 DAG

本文档定义 HumanAgent 生产运行时中四个核心对象的唯一语义边界、对象关系、状态迁移不变量、触发事件 DAG 以及异常防卡死统一恢复流程。

## 1. 四对象语义 Ontology 与唯一职责

| 对象 | 语义本质 | 唯一真源 | 生命周期与职责边界 |
| --- | --- | --- | --- |
| Bug / Feature | 要解决的缺陷或要新建的功能（需求与问题权威档案） | `~/.humanagent/bugs.jsonl`（`crates/ha-runtime/src/bugs.rs`） | 跨多轮执行持久存在；结案后作为事后「深度审计（Auditor）」的唯一审计标的。 |
| Ticket | 一次执行或子执行之间任务交替交接的票据（交接契约） | `~/.humanagent/tickets.jsonl`（`crates/ha-runtime/src/tickets.rs`） | 记录发单方、承接方、关联 `bugIds`、验收标准与交回结论；跨项目封装边界止步于 `<project>:explicit`。 |
| Task | 围绕 Bug/Feature 或 Ticket 推进执行的完整运行时过程 | `~/.humanagent/tasks/<taskId>/journal.jsonl`（`crates/ha-store` + `crates/ha-runtime/src/task_lifecycle/`） | 承载规划（`Planner`）、机械执行（`Worker`）、双门禁审查（`Reviewer`）与深度审计（`Auditor`）的实时状态、lease 与 checkpoint。 |
| Board | 纯只读聚合投影视图（无独立业务状态） | `docs/ui/views/board-view.js` + `status-selector.js` | 严格按任务自身状态单桶分区：人类审批区（仅 `requiresHuman == true`）、在线运行中、待进行、已完成与历史（默认折叠）。 |

```mermaid
erDiagram
    BUG_FEATURE ||--o{ TICKET : "linked via bugIds"
    TICKET ||--o| TASK : "executes via linkedTaskId"
    TASK ||--o{ TASK : "parentTaskId (Explicit -> Implicit -> Planner/Worker/Reviewer)"
    BUG_FEATURE ||--o{ TASK : "post-closure Deep Audit (Auditor)"
    BOARD }o..o{ TASK : "read-only projection (single bucket)"
    BOARD }o..o{ TICKET : "read-only projection"
```

---

## 2. 核心对象状态机迁移图

### 2.1 Bug / Feature 状态机

核心不变量：
- `ticket.resolve` 只有在「没有其他关联了真实活跃任务的同源 Ticket」时才推进 `Bug -> Resolved` 并写入 `resolution`；僵尸同源票不得阻断结案。
- `list_bugs` 对无活跃任务的 `InProgress` Bug 做状态自洽：已有非空 `resolution` 收敛为 `Resolved`，无 `resolution` 才回退为 `Open` / `Reopened`。
- 深度审计（`Auditor`）仅针对已关闭/已解决的 Bug/Feature：通过则保持关闭，不通过则 `reopen_bug` + 将审计报告打回 `<project>:explicit`。

```mermaid
stateDiagram-v2
    [*] --> Open : bug.create
    Open --> InProgress : ticket.create / 派发处理
    InProgress --> Resolved : ticket.resolve (无其他活任务同源票)
    InProgress --> Resolved : list_bugs 自洽 (无活任务且已有 resolution)
    InProgress --> Open : ticket.reject / 无活任务且无 resolution
    Resolved --> Closed : 人工/显式确认关闭
    Resolved --> Reopened : 深度审计不通过打回 / bug.reopen
    Closed --> Reopened : 深度审计不通过打回 / bug.reopen
    Reopened --> InProgress : 再次派发 Ticket
```

### 2.2 Ticket 状态机（持久化不变量）

核心不变量：
- 单 Bug 单活票（Single-Active-Ticket-Per-Bug）：同一 Bug 未关闭前在项目内至多存在 1 张未关闭持久 Ticket（`Open` / `Triaged` / `InProgress`）；任何重复派发或 `task.create(ticketId=..., bugIds=...)` 必须复用原 `ticketId` 并绑定 `linkedTaskId`，严禁新建第二张票。
- 重启持久不销毁：守护进程重启或关联执行任务 `Stopped` / `Failed` 时，`reconcile_global_ticket_and_bug_states` 严禁自动 `reject` 持久 Ticket；仅清空失效 `linkedTaskId` 并保持 `Open` 待续办。自动派单冷却状态持久化于 `~/.humanagent/auto-dispatch-state.json`，重启后绝不重置冷却重派。

```mermaid
stateDiagram-v2
    [*] --> Open : ticket.create (单 Bug 至多 1 张未关闭持久票)
    Open --> InProgress : 显式 Agent 调用 task.create 绑定原 ticketId 启动独立隐式任务
    InProgress --> Open : 关联任务重启中断(Stopped)/失败(Failed) -> 清空失效 linkedTaskId 保持持久 Open
    InProgress --> Resolved : ticket.resolve (验收通过 -> 推进 Bug Resolved)
    InProgress --> Rejected : ticket.reject (人工/显式/CEO 明确驳回)
    Open --> Rejected : ticket.reject (人工/显式/CEO 明确驳回)
```

### 2.3 Task 状态机（含人机交互严格隔离）

核心不变量：
- `ask.user` 仅在主控全局 CEO 节点（`ActiveCeo`）且面向人类直接任务时才允许置 `requiresHuman = true` 与 `Waiting`。
- `ask.agent` 永远设置 `requiresHuman = false` 与 `Blocked`（纯 Agent 间流转，绝不进入人类审批区）；远程 `LocalPresident` 节点调用 `ask.agent`（或兜底 `ask.user`）自动转发至主控全局 CEO。

```mermaid
stateDiagram-v2
    [*] --> Created : task.create
    Created --> Queued : enqueue (受全局并发上限调度)
    Queued --> Running : acquire lease + turn_loop 启动
    Running --> Blocked : ask.agent (requiresHuman=false, 唤醒上游 Agent)
    Running --> Waiting : ask.user (仅 ActiveCeo 人类任务, requiresHuman=true)
    Blocked --> Queued : 上游 Agent approval.approve / 裁决恢复
    Waiting --> Queued : 人类提交审批/反馈
    Running --> ReadyForReview : 子任务 turn.end (交回父编排者验收)
    ReadyForReview --> Succeeded : 父编排者 task.close (核验通过)
    ReadyForReview --> Queued : Reviewer 打回 (最多 10 轮) -> 续派 Worker
    Running --> Succeeded : 显式/CEO task.close 或独立只读任务 turn.end(ok)
    Running --> Failed : 不可恢复错 / 360s stall_aborted
    Running --> Stopped : 人工急停 / 替代取消
    Failed --> Queued : task.resume / 切换健康 Provider 重派
    Stopped --> Queued : task.resume
```

---

## 3. 端到端触发事件流程 DAG

```mermaid
flowchart TD
    U["人类用户需求 / 缺陷反馈"] --> BF["1. Bug/Feature 建档 (bug.create)"]
    BF --> TK["2. 派发 Ticket (ticket.create, 携带 bugIds)"]
    TK --> EXP["3. 项目显式 Agent (Explicit)"]
    EXP -->|简单问答/快修| FAST["单轮直通执行"]
    EXP -->|非平凡研发任务| IMP["4. 隐式编排 Agent (Implicit)"]
    IMP --> PLN["5. 独立只读 Planner (输出文件级机械蓝图)"]
    PLN --> WRK["6. 并发叶子 Worker (独立 worktree 严格按计划执行)"]
    WRK --> REV["7. 独立只读 Reviewer (门禁1:结果对不对 + 门禁2:符合计划吗)"]
    REV -->|verdict=rejected 且未满10轮| WRK
    REV -->|满10轮未收敛| EXP
    REV -->|verdict=ok| DEL["8. 提交 / Push / PR / 回收 worktree"]
    DEL --> RES["9. ticket.resolve -> Bug 转 Resolved"]
    RES --> RPT["10. 显式/CEO 简短汇报用户并沉淀记忆"]
    RES -.->|可选事后抽检| AUD["深度审计 Auditor (仅审已关闭 Bug/Feature)"]
    AUD -->|通过| KEEP["保持关闭 (无需打回)"]
    AUD -->|发现缺陷| REWORK["一键重开 Bug + 报告打回显式 Agent 整改"]

    REM["远程节点 LocalPresident (如 homewrt/coder2)"] -->|默认自主裁决| REM_DONE["自决完成并上报摘要"]
    REM -->|无法自决: ask.agent| GCEO["主控全局 CEO (ActiveCeo)"]
    GCEO -->|常规/可自决| GCEO_DEC["全局 CEO 自决 + 汇报用户 (按 proactive-preferences.md)"]
    GCEO -->|紧急/高危/不可抗力| ASK_H["ask.user 通知人类裁决"]
```

---

## 4. 意外情况统一防卡死闭环（Anti-Stall & Exception Recovery）

| 异常场景 | 检测机制 | 统一自动处置路径 | 最终闭合状态（绝不卡死） |
| --- | --- | --- | --- |
| 守护进程重启 / 崩溃中断 | 启动 `startup_self_check` 扫描残留 `Running/Queued` | 标记中断并按策略自动重入队（`Queued`）恢复执行，释放失效 lease | 自动恢复执行或显式 `Stopped` 可一键 `resume` |
| 子任务或模型调用停滞挂起 | Watchdog 检测无事件进展（300s / 330s 自愈唤醒） | 连续自愈无进展达 360s 主动中止阻塞调用，写入 `stall_aborted` (`Failed`) 并唤醒父编排者 | 父编排者切换健康 Provider 重派或上报 `Explicit` |
| 模型 Provider 瞬态失败 / 限流 | `run_with_retry_cancelable` | 同任务上下文内自动退避重试最多 10 次；仍失败则触发 failover / 上报全局 CEO 换路由，绝不弹人类审批 | 换健康 Provider 自动续跑，或显式 `Failed` |
| Reviewer 连续打回死循环 | 内核审查轮次计数器（单层上限 10 轮） | 满 10 轮打回自动熔断，禁止原地第 11 次重派 Reviewer，上行交 `Explicit` / `CEO` 裁决 | 上级自主拍板推进或关闭过时目标 |
| 僵尸同源 Ticket 残留导致 Bug 假活跃 | `ticket.resolve` 与 `list_bugs` 交叉核对 `live_task_ids` | 忽略无活任务的僵尸票；带 `resolution` 的无活任务 Bug 自动收敛为 `Resolved` | Bug 准确闭合，不再回退为可派发 `Open` |
| 远程节点失联 / 网络抖动 | `forward_remote_ask_to_active_ceo` + ZTerm 持久化队列 | 直连 HTTP 失败自动回退 `send_remote_envelope(..., "durable_queue")`；本地 `LocalPresident` 保持自治 | 网络恢复后自动投递全局 CEO，不丢消息不卡本地 |
| 只读角色误用交互权限导致死等 | `agy_backend` `is_readonly_role` + `tools.rs` 角色白名单 | 只读角色强制走非交互只读参数；非人类角色剥离 `ask.user` / `browser.takeover` / `vault.request_credential` | 零交互死等，统一通过 `ask.agent` 或 `turn.end` 闭合 |

---

## 5. 状态唯一读写入口与出口（Single-Entry / Single-Exit State Law）

为彻底消除“绕过写盘导致状态漂移、漏广播或旧结案说明残留”，系统强制执行以下读写边界：

| 实体 | 唯一写入口（仅此模块可写对应 Journal） | 唯一读出口（含投影收敛） | 全局收敛与防漂移机制 |
| :--- | :--- | :--- | :--- |
| **Bug / Feature** | `crates/ha-runtime/src/bugs.rs`（`bugs_journal_path` 私有化，严禁外部直接写 `bugs.jsonl`） | `ha_operators::bug_op::fold_bug_journal` → `KernelRuntime::list_bugs` / `get_bug` | `bug.reopened` 与显式回退 `open`/`reopened` 时强制清空旧 `resolution`，杜绝重开 Bug 仍显示旧结案说明；已 `resolved`/`closed` 的 Bug 不因历史僵死 Ticket 驳回而被误回退 |
| **Ticket** | `crates/ha-runtime/src/tickets.rs`（`tickets_journal_path` 私有化，子票关闭经 `close_sub_ticket` 与主票共用 `resolve_or_reject_ticket_inner` 单出口） | `KernelRuntime::list_structured_tickets` | 写盘、Bug 级联更新与 SSE `ticket.updated` 广播全部绑定在同一出口，禁止 `close_turn.rs` 等调用方直写 `tickets.jsonl` |
| **全局周期自愈** | `KernelRuntime::reconcile_global_ticket_and_bug_states`（挂载于 `inspect_task_anomalies` 巡检周期与 `POST /api/system/reconcile-states`） | 同步写回 `tickets.jsonl` 与 `bugs.jsonl` 并广播更新 | 按 `Task → Ticket → Bug` 单向依赖顺序收敛：`Succeeded` 任务收敛 Ticket 为 `Resolved`；`Stopped`/`Failed` 任务仅清空失效 `linkedTaskId` 保持 Ticket 持久 `Open`（绝不误拒）；仅已彻底清除（purged）任务对应的僵死 `InProgress` 票才自动收口；无内存活跃任务的 Bug 准确投影为 `Open`/`Reopened` |
