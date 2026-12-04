# HumanAgent 执行权守恒与防踢皮球状态机 DAG

> 唯一原则：任务在 `task.close` 关闭之前，执行权（`current_owner`）始终必须有唯一明确接收方；任何 Agent 无接收方不得停机；同对 Agent 之间连续往返 `>= 2` 次（或本轮累计交接 `>= 4` 次且无人类新输入）自动熔断并升级交由人类通过带选项的 `ask.user` 拍板。

```mermaid
flowchart TD
    UserInput["人类用户输入 / 回复"] --> Explicit["CEO / 项目显式 Agent (current_owner = explicit)"]

    Explicit -->|"简单问答 / 直接完成"| Close["task.close (stage = closed, 级联关闭 ready_for_review 子任务)"]
    Explicit -->|"复杂任务派发 (task.create / task.handoff)"| Implicit["项目隐式编排 Agent (current_owner = implicit)"]
    Explicit -->|"跨项目挂单 (ticket.create -> target:explicit)"| TargetExplicit["目标项目显式 Agent (独立 Ticket, 不跨项目绑定 parent)"]
    Explicit -->|"需要人类确认/验收/授权 (ask.user + 明确选项 + 自定义项)"| WaitingUser["Waiting (current_owner = user, 前端渲染可点击选项)"]

    Implicit -->|"拆分子波次 (task.create, writeScope 互斥 + dependsOn)"| Worker["子执行 Worker (current_owner = worker)"]
    Worker -->|"完成/失败 (turn.end)"| WaveCheck{"子波次全部结束?"}
    WaveCheck -->|"是 (含 ReadyForReview)"| Implicit
    WaveCheck -->|"否"| Worker

    Implicit -->|"执行完成/失败交回 (turn.end)"| ReadyForReview["ReadyForReview (current_owner = creator_id, 框架自动唤醒发起人)"]
    Implicit -->|"受阻/需确认/发现删除或写意图 (permission.request)"| Blocked["Blocked (current_owner = creator_id, 交回派发方)"]

    ReadyForReview --> Explicit
    Blocked --> Explicit

    TargetExplicit -->|"ticket.resolve / ticket.reject"| Explicit

    Explicit -->|"尝试再次移交同一 Agent"| PingPong{"防踢皮球熔断检查 (同对 >= 2 次 或 累计 >= 4 次)"}
    PingPong -->|"未超限"| Implicit
    PingPong -->|"触发熔断 (打破 A <-> B 循环)"| WaitingUser

    WaitingUser -->|"人类点击选项或自定义输入 (重置熔断计数)"| Explicit

    Explicit -.->|"非法静默停机 (无接收方/无在途子任务/未关闭)"| Guard["执行权守恒拦截 (拒绝 turn.end / 纯文本 2 次提醒后转 ask.user)"]
    Guard --> Explicit
    Guard -->|"2 次提醒仍未收口"| WaitingUser
```

## 角色合法停机出口矩阵

| 角色 | 合法停机动作 | 停机后执行权接收方 (`current_owner`) | 下一步驱动方 |
| --- | --- | --- | --- |
| CEO / 项目显式 Agent | `task.create` / `task.handoff` | 本项目 `:implicit` 或目标项目 `:explicit` | 内核队列立即执行 |
| CEO / 项目显式 Agent | `ask.user(question, options)` | `"user"`（`Waiting`，末尾自动追加自定义项） | 人类点击选项或输入 |
| CEO / 项目显式 Agent | `task.close` | 终态 `Closed`（级联关闭 `ReadyForReview` 子任务） | 生命周期结束 |
| 项目隐式 Agent / Worker | `task.create`（子波次） | 子任务执行者 | 子波次结束自动唤醒父任务 |
| 项目隐式 Agent / Worker | `turn.end` | `creator_id`（`ReadyForReview` / `BlockedEscalated`） | 框架自动唤醒发起人 |
| 项目隐式 Agent / Worker | `permission.request` | `creator_id`（`Blocked`） | 派发方审批或转交人类 `ask.user` |
