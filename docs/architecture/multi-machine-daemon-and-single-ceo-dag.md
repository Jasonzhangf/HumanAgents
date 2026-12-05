# HumanAgent 多机器持久化 Daemon、跨机部署与单 CEO 领导权状态 DAG 设计

状态：Draft（待用户审计批准后实施）
目标范围：Mac Studio、MacBook Air、MacBook Pro 及已接入 ZTerm 的远端节点（macOS / Linux）

## 0. 核心设计不变量（审计红线）

1. 单一 Active CEO + 本地 President（Active CEO & Local President）：同一账号集群内，任意时刻只能有唯一 1 个节点持有 `Active CEO`（带单调递增 `leaseEpoch` fencing token）；其余机器上的本地 CEO 自动降级为 `Local President`（本地通信汇聚节点），负责与 `Active CEO` 沟通、维护跨网络连接管理与本机 Ticket 汇聚路由，绝不允许双 CEO 并发派单。
2. 底层 Infrastructure 负责项目状态传输（Control/Data Plane 分离）：项目注册表、任务实时状态、进度增量、心跳与只读流水快照全部由底层 Rust Daemon + ZTerm Infrastructure（`ha.infra.sync.v1`）确定性同步与对账，零 LLM Token 消耗、不经由 Agent 轮次转述；Agent 层只传递高语义 Ticket 合同、阻塞报告与最终 `summary`。
3. 执行体常驻与状态持久化：每个参与调度的机器必须安装对应架构的 `humanagent-rs` 并注册系统级用户 Daemon（macOS `launchd` LaunchAgent / Linux `systemd --user`），所有身份、登录绑定、任务 Journal 与集群同步位点持久化在 `~/.humanagent/`。
4. 跨机 Ticket 封装与根发起方交互权：无论本地还是远程，`Active CEO` 派发的跨机 Ticket（`tkt-ceo-NNNN`）经目标节点的 `Local President` 路由到目标项目显式 Agent（`Explicit`）；远端显式/隐式/Sub-Agent 不直接接触用户，阻塞报告与最终 `summary` 经 `Local President` 交回 `Active CEO` 统一与用户交互。
5. 幂等与断线自愈：所有跨机派单、回执与审批转发携带 `idempotencyKey` 与 `leaseEpoch`；节点重启或断网重连后，由底层 Infrastructure 通过 `syncVersion` 快照对账恢复，不丢单、不重复执行、不产生孤儿等待。

---

## 组 1：远端执行体安装、登录与持久化 Daemon 生命周期 DAG

目的：解决远端机器（如 MacBook Air / MacBook Pro）无 `humanagent-rs` 执行体、未登录与重启失联的问题。

```mermaid
flowchart TD
  InstStart(["用户在主控端选择目标机器安装"]):::boundary --> Probe["通过 ZTerm exec 探测远端 OS/Arch 与现有版本"]:::action
  Probe --> ProbeOk{"ZTerm 在线且架构受支持?"}:::decision
  ProbeOk -->|"否"| InstFail(["安装中止并报告缺失依赖/离线原因"]):::failure
  ProbeOk -->|"是"| StageBin["分发对应架构 humanagent-rs 与 ui/ 到 ~/.humanagent/"]:::action

  StageBin --> RegDaemon["写入并加载持久化 Daemon (macOS launchd / Linux systemd)"]:::action
  RegDaemon --> HealthCheck{"本机 /api/health 探活通过?"}:::decision
  HealthCheck -->|"否"| RollbackDaemon["回滚旧版本并上报 daemon.err.log"]:::failure
  HealthCheck -->|"是"| AuthCheck{"远端 ~/.zterm 登录态已存在?"}:::decision

  AuthCheck -->|"是 (自动复用)"| BindNode["持久化 node.json (nodeId = ZTerm deviceId, accountId)"]:::data
  AuthCheck -->|"否 (需登录)"| LoginFlow["通过 ZTerm /api/v1/auth/login 或远端 UI 账号入口登录"]:::action
  LoginFlow --> LoginOk{"登录成功?"}:::decision
  LoginOk -->|"否"| AuthBlocked(["节点停在 AuthRequired 等待人工登录"]):::failure
  LoginOk -->|"是"| BindNode

  BindNode --> SubSSE["Daemon 订阅本机 ZTerm SSE 事件流并广播 node.online"]:::action
  SubSSE --> NodeReady(["远端节点就绪 (持久化常驻运行)"]):::success

  classDef boundary fill:#E9EEF5,stroke:#64748B,color:#0F172A,stroke-width:1.5px
  classDef action fill:#E8F1FF,stroke:#2563EB,color:#0F172A,stroke-width:1.5px
  classDef decision fill:#FFF4CC,stroke:#D97706,color:#0F172A,stroke-width:1.5px
  classDef data fill:#F1EAFE,stroke:#7C3AED,color:#0F172A,stroke-width:1.5px
  classDef success fill:#E8F7EE,stroke:#16A34A,color:#0F172A,stroke-width:1.5px
  classDef failure fill:#FDECEC,stroke:#DC2626,color:#0F172A,stroke-width:1.5px
```

---

## 组 2：单 CEO 领导权选举、接管与防脑裂状态机 DAG

目的：保证集群中任意时刻只有一个 Active CEO 接管领导任务；支持手动切换主控机器与故障自动接管，同时用单调 `leaseEpoch` 彻底杜绝脑裂双主。

```mermaid
flowchart TD
  Boot(["节点 Daemon 启动"]):::boundary --> JoinCluster["读取本地 cluster-state.json 并监听集群心跳"]:::action
  JoinCluster --> RoleInit{"集群中存在有效 Active CEO 心跳 (TTL <= 45s)?"}:::decision

  RoleInit -->|"是"| Standby["Local President（本地通信汇聚节点 · 跨网连接管理 + 与 Active CEO 通信）"]:::data
  RoleInit -->|"否 (无主或旧主超时)"| Elect["发起 ceo.elect(epoch = maxKnownEpoch + 1)"]:::action

  Standby -->|"用户点击 [晋升为 Active CEO]"| Handover["发送 ceo.handover_request(newEpoch)"]:::action
  Handover --> Elect
  Standby -->|"Active CEO 心跳超时 (> 45s)"| Elect
  Standby -->|"收到更高 epoch 心跳"| Standby

  Elect --> Quorum{"获得在线节点多数确认 或 仅本机在线?"}:::decision
  Quorum -->|"否 (发现更高 epoch 主节点)"| Standby
  Quorum -->|"是"| ActiveCEO["Active CEO (全局唯一总控 · 持有 leaseEpoch，每 15s 广播心跳)"]:::success

  ActiveCEO --> SelfDiag["唤醒未关闭 Ticket + 底层 Infrastructure 拉取各节点状态对账"]:::action
  SelfDiag --> ActiveRun(["唯一合法全局 Active CEO"]):::success

  ActiveRun -->|"收到更高 epoch 心跳/接管指令 (防脑裂)"| Demote["立即停止全局 CEO 派单，降级为 Local President"]:::failure
  Demote --> Standby
  ActiveRun -->|"本机网络断连/退出"| LeaseExpire(["租约 45s 后自然过期，触发其他在线节点接管"]):::failure

  classDef boundary fill:#E9EEF5,stroke:#64748B,color:#0F172A,stroke-width:1.5px
  classDef action fill:#E8F1FF,stroke:#2563EB,color:#0F172A,stroke-width:1.5px
  classDef decision fill:#FFF4CC,stroke:#D97706,color:#0F172A,stroke-width:1.5px
  classDef data fill:#F1EAFE,stroke:#7C3AED,color:#0F172A,stroke-width:1.5px
  classDef success fill:#E8F7EE,stroke:#16A34A,color:#0F172A,stroke-width:1.5px
  classDef failure fill:#FDECEC,stroke:#DC2626,color:#0F172A,stroke-width:1.5px
```

---

## 组 3：CEO 本地 / 远程任务路由与双向同步状态 DAG

目的：区分 CEO 任务的本地执行与远程执行，确保远程任务通过 ZTerm 协议可靠投递、实时同步进度、支持人类审批回传，并在断线重连后无损收口。

```mermaid
flowchart TD
  CeoIn(["用户输入到达任意节点 UI"]):::boundary --> IsLeader{"当前节点是否为 Active CEO?"}:::decision
  IsLeader -->|"否 (Standby)"| ForwardCEO["透明转发请求至 Active CEO"]:::action
  ForwardCEO --> CeoRoute
  IsLeader -->|"是 (Active CEO)"| CeoRoute{"定位目标项目所属机器 (targetNodeId)"}:::decision

  CeoRoute -->|"本机已注册项目 (Local)"| LocalExp["路由至本机项目 Explicit Agent (executionLocation = Local)"]:::action
  LocalExp --> LocalClose(["沿本地闭环 DAG 执行并回执收口"]):::success

  CeoRoute -->|"无对应项目 (全局编排)"| GlobalImp["派发本机 gp-mvp:implicit (仅限全局事务)"]:::action
  GlobalImp --> LocalClose

  CeoRoute -->|"远端机器已注册项目 (Remote)"| CreateShadow["在 Active CEO 创建远程影子任务 (status=Dispatched, epoch, idempotencyKey)"]:::data
  CreateShadow --> SendZTerm["经 ZTerm 发送 ha.dispatch.v1 至 targetNodeId"]:::action
  SendZTerm --> RemoteVerify{"远端校验 leaseEpoch >= localEpoch?"}:::decision

  RemoteVerify -->|"否 (旧主脑裂指令)"| RejectStale["拒绝执行并返回 stale_epoch(currentEpoch)"]:::failure
  RemoteVerify -->|"是 (且幂等去重)"| RemotePres["远端 Local President 接单汇聚 -> 路由至目标项目显式 Agent -> 隐式/Sub-Agent"]:::action
  RemotePres --> AckBack["Local President 回传 ha.dispatch.ack；底层 Infrastructure 持续同步项目/任务状态增量"]:::action

  AckBack --> RemoteEvent{"远端执行事件"}:::decision
  RemoteEvent -->|"需要人类确认 (ask.user)"| RelayAsk["Local President 将阻塞报告转交 Active CEO（唯一用户交互入口）"]:::data
  RelayAsk -->|"人类点击选项"| RelayReply["Active CEO 发送 ha.task.user_reply 经 Local President 回远端继续"]:::action
  RelayReply --> RemotePres

  RemoteEvent -->|"目标项目 ticket.resolve / reject"| ResolveBack["Local President 将必填 summary 回传 Active CEO"]:::action
  ResolveBack --> WakeCeo["唤醒 Active CEO 影子任务验收并汇报用户"]:::action
  WakeCeo --> RemoteDone(["跨机任务正式 Closed"]):::success

  RemoteEvent -->|"远端离线 / 投递超时"| DegradeWait["影子任务标为 RemoteUnreachable，等待重连对账或人工转派"]:::failure
  DegradeWait -->|"远端重启上线发送 ha.sync.snapshot"| Reconcile["按 syncVersion 合并远端最新状态，恢复进度或唤醒收口"]:::action
  Reconcile --> RemoteEvent

  classDef boundary fill:#E9EEF5,stroke:#64748B,color:#0F172A,stroke-width:1.5px
  classDef action fill:#E8F1FF,stroke:#2563EB,color:#0F172A,stroke-width:1.5px
  classDef decision fill:#FFF4CC,stroke:#D97706,color:#0F172A,stroke-width:1.5px
  classDef data fill:#F1EAFE,stroke:#7C3AED,color:#0F172A,stroke-width:1.5px
  classDef success fill:#E8F7EE,stroke:#16A34A,color:#0F172A,stroke-width:1.5px
  classDef failure fill:#FDECEC,stroke:#DC2626,color:#0F172A,stroke-width:1.5px
```

---

## 组 4：跨机协议与数据模型最小契约（供审计）

### 1. 跨机信封（`ha.envelope.v1`，承载于 ZTerm `/api/v1/relay/send` 与 `/api/v1/events`）

| 字段 | 类型 | 职责 |
| --- | --- | --- |
| `messageId` | `string` | 全局唯一消息 ID，用于去重与回执确认 |
| `idempotencyKey` | `string` | 业务幂等键（如 `dispatch:<shadowTaskId>`），防止重传重复建单 |
| `leaseEpoch` | `u64` | Active CEO 单调 fencing token，远端严格拒绝低 epoch 指令 |
| `fromNodeId` / `toNodeId` | `string` | 绑定 ZTerm `deviceId`（如 `mac-studio`、`macbookair`） |
| `kind` | `enum` | `node.online` / `ceo.heartbeat` / `ceo.elect` / `ceo.handover` / `ha.dispatch.v1` / `ha.dispatch.ack` / `ha.task.progress` / `ha.task.ask_user` / `ha.task.user_reply` / `ha.ticket.resolved` / `ha.sync.snapshot` |

### 2. 任务拓扑字段扩展（`TaskSnapshot`）

| 字段 | 说明 |
| --- | --- |
| `originNodeId` | 任务发起节点 ID（默认本机 `nodeId`） |
| `executionLocation` | `Local` 或 `Remote { targetNodeId, targetProjectId }` |
| `remoteTaskId` | 远程影子任务对应的远端真实 `taskId` |
| `syncVersion` | 跨机状态同步单调递增版本号 |

### 3. 审计检查清单（待用户确认）

1. 架构与安装方式：是否同意由本机通过 ZTerm 通道为 MacBook Air / MacBook Pro 分发 `arm64` 版 `humanagent-rs` 并注册 macOS `launchd` LaunchAgent（`~/.humanagent` 持久化）？
2. 单 CEO 切换策略：是否同意默认由当前活跃主控机（如 Mac Studio）持有 Active CEO，并在 UI 顶部提供显式“由本机接管 CEO”按钮，同时允许失联 > 45s 后自动故障转移？
3. 远程 `ask.user` 交互：是否同意所有远端项目的人类确认与审批统一汇总投影到 Active CEO 界面点击处理，并自动回传远端恢复执行？
4. 实施分期顺序：
   - 第 1 期：本地持久化 Daemon 化（`humanagent-rs daemon install/status/restart` + macOS `launchd`）+ 跨机安装器（在 MacBook Air / MacBook Pro 实机安装并验证登录持久化）；
   - 第 2 期：集群单 CEO 租约状态机（`leaseEpoch` + 心跳 + 防脑裂 + 手动接管）+ ZTerm SSE 双向信封监听；
   - 第 3 期：CEO 本地/远程任务区分、影子任务同步、远程 `ask.user` 审批回传与断线重连对账（配独立 Rust 多节点模拟门禁与实机双机验收）。
