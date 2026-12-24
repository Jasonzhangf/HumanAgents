# HumanAgent × ZTerm 跨机器互联、统一账号鉴权与通用消息中继设计

## 1. 背景与核心目标

HumanAgent 需要跨机器（多台 Mac / Linux / Windows 主机）进行 Workspace 编排、跨项目 Ticket 派发与 Agent 通信。ZTerm 项目已经具备成熟的账号中心（Account Center）、设备目录注册中心（Relay Directory）、多路径 NAT 穿透/中继链路（`rtc-direct/udp-punch -> tailscale -> relay-rtc`，LAN 作本地兜底）以及 `/app` 可靠消息与文件传输协议。

本设计的原则是**零二次开发重复造轮子、单账号一次部署、多应用复用底层链路**：
1. 将 ZTerm 的 Relay + Account Center + Daemon 抽象为纯粹的底层互联基础设施与通用应用信封通道；
2. ZTerm 终端本身（`appId: "zterm"`）与 HumanAgent（`appId: "humanagent"`）作为平级上层应用，通过**标准登录接口**与**标准本地/远端 HTTP + SSE/WS API**接入，彻底摆脱通过 `zterm` CLI 子进程拼装调用的做法；
3. 同一个 ZTerm 账号下，任意机器上的 HumanAgent 均可发现其他机器上同样注册了 `appId: "humanagent"` 的远端实例与在线状态，从而在创建 Workspace 时选择 `machine + cwd`，实现跨机器 Workspace、跨项目 Ticket 与跨机通信；
4. 明确定义链路不通、远端离线、目标应用未启动与状态未知（`resultUnknown`）时的处理状态机，避免假成功、静默丢单或死等。

---

## 2. ZTerm 现有源码资产与缺口盘点

基于对 `/Volumes/extension/code/zterm` 的源码核查：

| 层次 | 已有资产 | 当前缺口 |
| --- | --- | --- |
| 账号与鉴权 | `packages/cli/src/account-client.ts`、`v2/modules/accounts/src/adapters/v1-relay.ts` 已实现 `/api/auth/login`、`/api/auth/me`、`/api/directory` | 登录耦合在 `zterm login` CLI 与 `~/.zterm/config.json`；缺少面向非 CLI 应用的标准登录/刷新/登出契约，也缺少本地 daemon 统一的 `/v1/auth/status` 与 `/v1/auth/login` 入口 |
| 注册中心与目录 | `packages/shared/src/connection/relay-directory.ts` 已定义 `RelayAccountDirectory`、`RelayDirectoryDevice`、`RelayDirectoryDaemon`（含 `presence`、`endpoints`、`sessions`） | `RelayDirectoryDaemon` 只上报 tmux `sessions`，且 `validateDirectory` 严格拒绝未知字段；缺少通用多应用服务注册表 `apps?: RelayRegisteredApp[]`，无法按 `appId` 发现远端 `humanagent` 实例 |
| 底层传输与消息通道 | `packages/shared/src/connection/app-protocol.ts`、`packages/cli/src/app-connection.ts`、`v2/modules/daemon/src/server.mjs` 已实现 `/app` WS（v1，1MB 消息、256MB 续传文件、durable inbox、`delivered`/`consumed`/`unreachable`/`resultUnknown`） | `/app` 仅支持单通道 `subject + body`，缺少 `appId` 命名空间隔离、`topic` 路由、`contentType` 与 `correlationId`；缺少免 CLI 的本地标准 HTTP + SSE/WS API（`/v1/messages/*`、`/v1/directory`） |
| 断连与不可达状态 | 已有 `unreachable`、`resultUnknown`、`app-connection-state` | 缺少区分「远端机器离线（`peer_unreachable`）」与「机器在线但目标应用未启动（`target_app_offline`）」的语义，也缺少 `fail_fast` vs `durable_queue`（含 `ttlMs`）投递策略 |

---

## 3. ZTerm 公开化改造方案（标准登录 + 标准 API）

### 3.1 架构分层

```mermaid
flowchart TD
    subgraph MachineA["机器 A"]
        HA_A["HumanAgent (appId=humanagent)"]
        ZT_A["ZTerm Terminal (appId=zterm)"]
        DM_A["zterm-daemon\n标准本地 HTTP+SSE/WS API (/v1/*)\n+ 底层选路 (LAN/RTC/Tailscale/Relay)"]
        HA_A -->|"HTTP / SSE (Bearer / Local Token)"| DM_A
        ZT_A -->|"HTTP / WS"| DM_A
    end

    subgraph Cloud["ZTerm Account Center & Relay"]
        AUTH["标准登录与鉴权\n/api/auth/login /refresh /me"]
        DIR["多应用目录注册中心\n/api/directory?appId=..."]
        RELAY["WebRTC 信令 / TURN / 中继"]
    end

    subgraph MachineB["机器 B"]
        DM_B["zterm-daemon\n按 targetAppId 分发隔离收件箱"]
        HA_B["HumanAgent (appId=humanagent)"]
        ZT_B["ZTerm Terminal (appId=zterm)"]
        DM_B -->|"SSE / WS (targetAppId=humanagent)"| HA_B
        DM_B -->|"WS (targetAppId=zterm)"| ZT_B
    end

    DM_A <--> AUTH
    DM_A <--> DIR
    DM_B <--> AUTH
    DM_B <--> DIR
    DM_A <-->|"端到端加密通道 / Relay"| DM_B
    DM_A -.-> RELAY
    DM_B -.-> RELAY
```

### 3.2 标准登录与统一鉴权接口（Standard Auth Contract）

1. **云端 Account Center 标准接口**（向后兼容现有 `account-client.ts`）：
   - `POST /api/auth/login`
     - 请求：`{ "username": "...", "password": "...", "appId": "humanagent", "clientName": "humanagent-mac" }`
     - 响应：`{ "accessToken": "...", "refreshToken": "...", "expiresAt": "...", "user": { "id", "username" }, "ws": { ... }, "turn": { ... }, "directory": { ... } }`
   - `POST /api/auth/refresh`：使用 `refreshToken` 换取新 `accessToken`，避免长程任务因 token 过期断流。
   - `POST /api/auth/logout`：撤销当前会话 token。
   - `GET /api/auth/me`：校验 `Authorization: Bearer <accessToken>` 并返回当前账号信息。
2. **本地 Daemon 统一登录态复用接口**（避免同一台机器上 ZTerm 与 HumanAgent 重复登录）：
   - 本地 daemon 固定暴露标准回环地址（如 `http://127.0.0.1:<localApiPort>`，端口与本地鉴权 token 持久化在只读描述文件 `~/.zterm/daemon-runtime.json`，权限 `0600`）：
     - `GET /v1/auth/status`：返回 `{ "authenticated": true, "relayBaseUrl": "...", "user": { "id", "username" }, "deviceId": "...", "daemonHostId": "...", "relayConnected": true, "expiresAt": "..." }`（不回传明文密码）。
     - `POST /v1/auth/login`：接收 `{ "relayBaseUrl", "username", "password" }`，由 daemon 统一完成云端登录并持久化凭据，同机所有应用即时共享登录态。
     - `POST /v1/auth/logout`：清除本机登录态。

### 3.3 多应用服务注册与发现（`RelayDirectoryDaemon.apps[]`）

扩展 `packages/shared/src/connection/relay-directory.ts`（保持 `schemaVersion: 1` 向后兼容，对 `apps` 字段做可选校验并加入 `rejectUnknownFields` 白名单）：

```ts
export interface RelayRegisteredApp {
  appId: string;               // 如 "humanagent" | "zterm"
  instanceId: string;          // 进程/实例唯一标识
  version: string;
  protocolVersion: number;
  status: 'online' | 'busy' | 'degraded' | 'offline';
  capabilities: string[];      // 如 ["ticket.v1", "comm.v1", "workspace.v1"]
  metadata?: Record<string, unknown>; // 例如 HumanAgent 公开的 explicitAgents / projects 摘要（仅非敏感元信息）
  updatedAt: string;
}
```

本地 daemon 暴露标准注册 API，并在变更或心跳时同步发布到云端 `/api/directory`：
- `POST /v1/apps/register`：注册本地应用（含 `appId`, `instanceId`, `version`, `capabilities`, `metadata`, `leaseTtlMs`）。
- `POST /v1/apps/heartbeat`：续租并更新 `status` / `metadata`（应用进程退出或超时未续租时自动标为 `offline` 并从活跃列表摘除）。
- `DELETE /v1/apps/{appId}/{instanceId}`：优雅注销。
- `GET /v1/directory?appId=humanagent`（以及云端 `GET /api/directory?appId=humanagent`）：返回同账号下全部机器列表，每台机器包含 `deviceId`, `deviceName`, `platform`, `daemon.presence`, `daemon.apps`（按 `appId` 过滤）。

### 3.4 通用消息信封与标准本地 HTTP + SSE/WS API（免 CLI）

升级 `packages/shared/src/connection/app-protocol.ts`（向后兼容 v1 缺省 `appId = "zterm"`）：

```ts
export interface AppMessageEnvelope {
  protocolVersion: 2;
  messageId: string;           // 全局幂等 UUID
  correlationId?: string;      // RPC 请求-响应关联 ID
  sourceAppId: string;         // 如 "humanagent"
  targetAppId: string;         // 如 "humanagent"
  topic: string;               // 如 "ticket.create" | "ticket.resolve" | "comm.send" | "workspace.probe"
  contentType: 'application/json' | 'text/plain';
  subject: string;
  body: string;                // JSON 字符串或纯文本（<= 1MB）
  deliveryMode?: 'fail_fast' | 'durable_queue';
  ttlMs?: number;              // 队列过期时间（默认 24h）
}
```

本地 daemon 提供标准 HTTP + SSE/WS 调用面（所有路由均以 `/v1/` 为前缀，采用统一鉴权头 `Authorization: Bearer <localToken>`）：

| 方法与路径 | 用途 | 关键行为 |
| --- | --- | --- |
| `GET /v1/health` | 探活与版本检查 | 返回 daemon 版本、Relay 连接状态、本机 `deviceId` / `daemonHostId` |
| `GET /v1/directory?appId=<id>` | 发现同账号下远端机器与目标应用 | 实时返回各机器在线状态与匹配 `appId` 的实例元数据 |
| `POST /v1/messages/send` | 发送跨机应用消息 | 入参：`{ targetDeviceId, targetDaemonHostId?, envelope }`；daemon 自动选路（`rtc-direct/udp-punch -> tailscale -> relay-rtc`，LAN 作本地兜底），同步返回 `{ messageId, status, stage, routeKind }` |
| `GET /v1/messages/stream?appId=<id>` | 实时接收发往本应用的入站消息与链路事件（SSE / WS 双支持） | 严格按 `targetAppId === appId` 隔离投递，支持断线重连后补发未 `consumed` 的持久化收件箱消息 |
| `POST /v1/messages/{messageId}/ack` | 确认已送达（`delivered`） | 幂等 |
| `POST /v1/messages/{messageId}/consume` | 确认业务已消费（`consumed`） | 幂等，消费后不再重复推送 |
| `GET /v1/messages/{messageId}/status` | 查询单条消息真实投递状态 | 用于 `resultUnknown` 后的幂等查证 |

---

## 4. 链路不通与异常状态处理契约

跨机器调用必须把“不通”当作常态一等公民处理，禁止伪造成功或无限挂起：

| 状态码 / 场景 | 触发条件 | ZTerm Daemon 行为 | HumanAgent 侧处理 |
| --- | --- | --- | --- |
| `delivered` | 目标机器在线且目标 `appId` 已接收并落盘 | 返回 `status: "delivered"` | 标记远端投递成功，等待业务回执（如 `ticket.resolve`） |
| `target_app_offline` | 目标机器 daemon 在线，但未注册在线的 `targetAppId`（例如远端 `humanagent-rs` 未启动） | `fail_fast` 立即返回 `target_app_offline`；`durable_queue` 落盘远端/本地收件箱并待目标应用启动注册后自动推送 | 前端将对应跨机器 Workspace 标为“远端应用未启动”；Ticket 进入“已入队待远端上线”或向调用方显式报错 |
| `peer_unreachable` | 目标机器离线或所有候选端点（LAN/RTC/Tailscale/Relay）均不可达 | `fail_fast`（如创建 Workspace 时的 `cwd` 探测）立即返回 `peer_unreachable`；`durable_queue`（如跨机 Ticket/通信）写入本地持久化发件箱，监听目录上线事件后按原 `messageId` 自动重传 | Workspace 侧边栏标为“离线（远端不可达）”；跨机 Ticket 保持 `queued_remote` 状态并记录重试/过期时间，不阻塞本机其他任务 |
| `result_unknown` | 消息已发出但等待 ACK 期间链路断开 | 返回 `status: "resultUnknown"` 与原 `messageId` | 严禁换新 `messageId` 重发；通过 `GET /v1/messages/{messageId}/status` 查证或沿同一 `messageId` 幂等重投 |
| `ttl_expired` | 排队消息超过 `ttlMs` 仍未送达 | 标记过期并通过 `/v1/messages/stream` 推送 `app-message-expired` 事件 | 将对应跨机 Ticket/任务显式转为阻塞/失败并通知发起方（遵循执行权守恒，不静默消失） |
| `auth_invalid` | 云端 token 失效或被撤销 | 优先尝试 `refreshToken` 自动续期；仍失败则广播 `auth_required` 事件 | 前端提示重新登录同一 ZTerm 账号，暂停远端派发但保留本地所有任务正常运行 |

---

## 5. HumanAgent 侧后续集成规划（待 ZTerm 公开接口就绪）

1. **连接器算子**（`crates/ha-operators/src/zterm_bridge_op.rs`）：纯 HTTP/SSE 客户端直连本机 `~/.zterm/daemon-runtime.json` 描述的 `zterm-daemon /v1/*`，零 CLI 子进程依赖。
2. **启动自动注册与心跳**：`humanagent-rs` 启动后调用 `POST /v1/apps/register`（`appId: "humanagent"`，元数据仅含项目 ID、可读名称与 `<projectId>:explicit` 入口），按 30s 心跳续租。
3. **跨机器 Workspace**：`WorkspaceNode` 增加 `machine_id: Option<String>`（`None` 表示本机，`Some(deviceId)` 表示远端机器）与远端可达状态投影；新建 Workspace 弹窗支持选择 `本机` 或同账号下任意已注册 `humanagent` 机器并校验远端 `cwd`。
4. **跨机器 Ticket 与 `comm.send`**：目标为远端机器项目时，自动封装 `topic: "ticket.create" | "ticket.resolve" | "comm.send"` 的 JSON 信封（强制路由至远端 `<projectId>:explicit`，严禁穿透远端 `:implicit`），采用 `deliveryMode: "durable_queue"` 保障断网恢复不丢单。
