# HumanAgent Module Map

本文描述当前 worktree 中 `crates/` 与 `docs/ui/` 的模块边界。源码依据包括各 crate 的 `Cargo.toml`、`lib.rs`、目录内 `mod.rs`、公开导出，以及前端的 ES Module import。文档记录结构、公开入口与允许的依赖方向；实际函数调用仍需按源码核对。

## Dual-Single-Entry Architectural Law

Dual-Single-Entry 是模块结构的静态规则。一个模块只能给 sibling module 一个入口，一个语义能力跨层时只能给上层一个入口。DAG 由这些入口和允许的依赖边组成，不能靠重复导出、旁路调用或跨层直接读取状态来画成。

1. 同一层按职责划分 sibling module。每个 sibling 的公开导出，或由 `KernelRuntime` 暴露的 `pub(super)`/`pub(crate)` 方法族，构成唯一语义入口；同层调用方从该入口获得能力。目录内的辅助文件保持私有，由该目录的 `mod.rs` 或 `lib.rs` 组合。
2. 不同语义层之间只保留一个入口。下层只通过它公开的类型、功能函数或 facade 接收调用；上层不得进入下层私有模块，也不得另建同义入口。
3. 一个入口可以组合多个内部阶段，例如 `turn_loop` 内的 context、stream、tool execution、finalize。阶段是按顺序排列的内部 DAG，不自动成为相邻层的新公开入口。
4. 依赖边必须从高语义层指向被依赖的下层，并由 Cargo 和源码路径维持无环方向。跨层入口失败时，由拥有该入口的层返回错误；调用方不得绕到更深的 state、store 或 transport。
5. `lib.rs` 是 crate 的公开面。对 Rust sibling module 而言，crate 内使用 `pub(crate)` 能力时也要走其声明的入口；对外只从 `lib.rs` 的 re-export 获得固定 API。前端采用同样的单入口规则：目录的语义 facade 或命名导出是入口，具体实现文件不承担第二套对外语义。
6. 新增或迁移能力时，先检查现有 owner 和入口能否承接。只有同一入口无法表达该职责，才新增 module；新增后必须删除旧入口或旁路，避免同一能力有两套控制路径。

```mermaid
flowchart TD
  Browser[browser / docs/ui] --> Server[ha-server]
  NativeClient[macOS / Android] --> DocsUI[docs/ui]
  DocsUI --> Server
  Server --> Plugins[ha-plugins]
  Plugins --> Runtime[ha-runtime]
  Server --> Runtime
  Runtime --> Operators[ha-operators]
  Runtime --> Store[ha-store]
  Operators --> Config[ha-config]
  Runtime --> Types[ha-types]
  Runtime --> Config
  Store --> Types
  Config --> Types
```

图中是 crate 与客户端外壳的语义方向。`ha-server` 可直接使用其 Cargo 声明允许的下层 crate 完成入口适配，但任务、轮次和持久状态仍只经 `ha-runtime`/`ha-store` 的 owner 能力取得。依赖方向以各 crate 的实际 `Cargo.toml` 为准；边界判断不得仅靠目录名推断未声明的模块依赖。

## Crate inventory

| Crate | Sole responsibility | Single entry | Allowed dependency direction | Forbidden direction |
|---|---|---|---|---|
| `ha-types` | 领域值类型、身份常量、生命周期值、错误契约 | `ha_types::*`，由 `src/lib.rs` re-export 私有类型模块 | 只依赖通用序列化库 | 不得依赖任何 `ha-*` crate；不得含 IO 或运行时编排 |
| `ha-compile-gate` | 编译期门禁共享扫描原语，供各 crate `build.rs` 复用 | `ha_compile_gate::*` | 仅标准库与 Go/JS 编译门无关的纯扫描工具 | 不得依赖任何 `ha-*` 领域 crate |
| `ha-config` | 配置 schema、加载/持久化、角色 prompt 和工具白名单 | `ha_config::*`，由 `src/lib.rs` 导出 loader、schema、skills、tools | `ha-types` 与外部配置库 | 不得依赖 runtime、server、operators 或 store |
| `ha-store` | 权威 Journal 追加、Checkpoint 索引和 snapshot 重建 | `JsonlStore` | `ha-types` | 不得依赖 runtime、operators、config、server；不得包含控制决策 |
| `ha-operators` | 纯算子、源码分析算子（`code_intel/`）、原生零 I/O 编解码/预算纯芯片（无进程内 `wasmtime`）和显式副作用算子 | `lib.rs` 模块导出；协议模型统一经 `invoke_model_codec`，工具执行经 `tool_ops`，源码分析经 `code_intel` | `ha-types`、`ha-config`；仅 dev-dependency 使用 `ha-store` | production 代码不得依赖 runtime/server；不得持有 runtime state 或 HTTP 路由 |
| `ha-runtime` | `KernelRuntime`（7 个 Bounded Context 锁 `L1..L7`）、队列、turn、20 通用原语派发、统一 `ExecutionBackend` 与插件宿主注册表（`plugins.rs`）；零反向依赖 `ha-plugins` | `KernelRuntime`、`plugins::*` | `ha-types`、`ha-config`、`ha-store`、`ha-operators` | 不得依赖 `ha-plugins` 或 `ha-server`；边缘适配器不得直接访问私有 runtime state、store 或 config |
| `ha-plugins` | 外置插件包：统一 `ExecutionBackend`（`agy_backend`、`pi_backend`、`ext_cli_common`）、边缘网关（`qqbot`）、热覆盖引擎（`hot_override`）与巡检作业（`patrol_jobs`） | `install_default_plugins(&runtime)` | `ha-runtime`、`ha-operators`、`ha-store`、`ha-config`、`ha-types` | 不得在 `ha-plugins` 直接访问 `bugs.jsonl`/`tickets.jsonl`（受 `ha-plugins/build.rs` G4 约束） |
| `ha-server` | HTTP/SSE、路由、静态 UI、daemon、节点代理与二进制入口 | `build_router` / `build_router_with_options` / `build_headless_router`；进程入口 `main.rs`（装配 `ha_plugins::install_default_plugins` + `restore_and_spawn_patrol_jobs`） | `ha-plugins`、`ha-runtime`、`ha-config`、`ha-operators`、`ha-types` 与 HTTP 库 | 不得让更下层依赖它；route 与 proxy 不得成为任务状态或生命周期 owner |

### `ha-types`

`src/lib.rs` 是唯一 crate 入口，汇总五个私有值模块。

| Module | Sole responsibility | Entry / boundary |
|---|---|---|
| `cluster` | 集群、节点、租约和同步值 | 经 `lib.rs` re-export；无 IO |
| `identity` | Agent 身份、角色、运行时状态和通用身份值 | 经 `lib.rs` re-export；无编排 |
| `provider` | Provider、模型 endpoint、能力值 | 经 `lib.rs` re-export；不读取 RCC |
| `task` | Task snapshot、状态、阶段、checkpoint、lease 与错误值 | 经 `lib.rs` re-export；不写 Journal |
| `ticket_bug` | Ticket、Bug 和跨项目回报值 | 经 `lib.rs` re-export；不执行 ticket 流程 |

### `ha-config`

| Module | Sole responsibility | Entry / boundary |
|---|---|---|
| `lib.rs` | 组合配置 schema、loader、skills、tools | `ha_config::*` |
| `loader/` | 配置加载、规范化、持久化和 provider pool 解析 | `resolve_kernel_config` 等 loader 函数经 `lib.rs` re-export；`loader/mod.rs` 组合内部模块 |
| `loader/parse_toml.rs` | 简单 TOML 解析与序列化 | 私有，经 `loader/mod.rs` re-export 所需函数 |
| `loader/persist.rs` | 配置持久化 | 私有，由 `loader` 调用/导出 |
| `loader/provider_pool.rs` | Provider pool 与默认角色解析 | 私有，由 `loader` 调用/导出 |
| `schema.rs` | 配置值的序列化 schema | 经 `lib.rs` 导出 |
| `skills.rs` | 内建 skill 安装与用户路径策略 | 经 `lib.rs` 导出 |
| `tools.rs` | 角色工具白名单 | 经 `lib.rs` 导出 |

### `ha-store`

| Module | Sole responsibility | Entry / boundary |
|---|---|---|
| `lib.rs` | `JsonlStore`、路径锁和序列号缓存 | `JsonlStore` |
| `journal.rs` | JSONL 追加、截断恢复与 CAS/journal 操作 | 经 `JsonlStore` 方法提供 |
| `checkpoint.rs` | Checkpoint append、分层索引与压缩 | 经 `JsonlStore` 方法提供 |
| `snapshot.rs` | Journal 到 TaskSnapshot 的重建 | 经 `JsonlStore` 方法提供 |

### `ha-operators`

`src/lib.rs` 公开独立算子模块，并以 `pure`、`effects` 给出副作用分类视图。`invoke_model_codec` 是协议模型调用的统一入口；Responses 与 Anthropic 保留独立 codec。每个 `*_op` 文件或目录是 sibling operator 的单一职责入口，内部实现模块不对 runtime 开放。

| Module | Sole responsibility |
|---|---|
| `acp_op` | ACP 协议事件映射与协议常量 |
| `browser_bridge_op` | 浏览器 envelope、takeover、输入门控和 session arbitration 值/协议 |
| `bug_op` | Bug journal 值转换与查询辅助 |
| `checkpoint_op` | Checkpoint commit 与 checkpoint payload 构造 |
| `chrome_cdp_op` | Chrome CDP 帧、输入和浏览器操作适配 |
| `cluster_op` | 集群节点、lease、envelope 与 remote project 值 |
| `code_intel/` | 源码索引、符号与调用流分析算子 |
| `codec_anthropic` | Anthropic 请求、流事件与工具调用编码 |
| `codec_responses` | Responses / Codex Responses 编码与流解析 |
| `codex_oauth_op` | Codex OAuth PKCE、token/模型发现协议辅助 |
| `context_op` | prompt context 组装；所有上下文条目的唯一格式 owner |
| `dag_sched_op` | 管理器 scope 诊断、DAG 调度和任务选择纯算法 |
| `dispatch_log_op` | dispatch 审计日志记录 |
| `error_sample_op` | 错误样本规范化与持久化 |
| `escalation_op` | 审批链、选项和 escalation 纯策略 |
| `intake_op` | 显式需求分类与 intake 决策 |
| `model_sample_op` | 模型调用样本分析与缓存诊断 |
| `ota_op` | 更新触发模式与 OTA 策略值 |
| `patrol_op` | Patrol 计划、时间解析和投递目标选择 |
| `projection_op` | Journal/Task 值到 UI 投影的纯转换 |
| `provider_health_op` | Provider 健康状态、故障和排序纯值 |
| `provider_routing_op` | Provider/模型路由与 fallback 选择纯策略 |
| `retry_op` | 有界退避重试与取消等待 |
| `review_op` | Review receipt 和 verdict 纯解析 |
| `stats_op` | Token/请求用量统计记录 |
| `status_projection_op` | Task 到 scope/status 的唯一确定性归属算法 |
| `system_metrics_op` | 主机资源、功耗模式与节流纯值/采样 |
| `task_ops` | Task create/lease/handoff/close 等 task journal 操作 |
| `tool_ops/` | 文件、shell、代码工具执行与安全策略 |
| `vault_op` | 本地凭据保险箱的访问和持久化值 |
| `web_search_op/` | 搜索 query、页面提取和路由记忆算子 |
| `zterm_bridge_op` | ZTerm 跨机 envelope、app 注册和 HTTP 协议适配 |

| Directory module | Sole responsibility | Single entry | Private implementation modules |
|---|---|---|---|
| `code_intel/` | 源码索引、符号与调用流分析 | `execute_with_logging`、`execute_raw` | `engine`（`calls_flow`、`index`、`symbols`） |
| `tool_ops/` | 工具调用执行、policy 检查和只读 exec 预规划 | `run_tool_operator_with_cancel`、`plan_readonly_exec` | `fs_sandbox`, `readonly_plan`, `registry`, `safety_guard`, `shell_semantic` |
| `web_search_op/` | 搜索计划、HTML 提取和 route memory | `web_search_op/mod.rs` re-export surface；经 `ha_operators::web_search_op::*` 使用 | `extract`, `query`, `routing` |

### `ha-runtime`

`KernelRuntime` 是 crate 公开状态机入口；cluster、browser、QQ Bot 与 ZTerm 的领域方法收束在各自 module 的 `KernelRuntime` 实现中，边缘不得直接读取它们背后的 runtime state。`lib.rs` 只导出必要的 projection 与 patrol 类型。下表另列 `dispatch/task`、`turn_loop/stream`、`patrol_timer_runtime/watchdog` 三个嵌套目录边界。`KernelRuntime` 方法把 sibling 能力收束为调用面。

#### Directory modules

| Directory module | Sole responsibility | Single entry | Allowed direction / forbidden access |
|---|---|---|---|
| `dispatch/` | 将 kernel tool calls 路由到领域处理者 | `KernelRuntime::handle_kernel_tool` | 调用所属领域 module 与 operators；不得自己做 task lifecycle 状态定义 |
| `dispatch/task/` | Task 工具调用适配，覆盖 create/mutate/close-turn | `KernelRuntime::handle_task_tool` | 由 `dispatch` 私有调用；实际 task 状态与队列由 `task_lifecycle` 拥有 |
| `turn_loop/` | 单任务一轮执行，组合 context、stream、tool 与 finalize | `KernelRuntime::run_task` | 调用 operators、store、provider/router；不得绕过 store 形成第二份状态 |
| `turn_loop/stream/` | live provider dispatch、重试/failover 与 SSE 转换 | `KernelRuntime::run_live_turn` | 返回 turn context 给 `turn_loop`；不拥有 finalize |
| `task_lifecycle/` | Task create、查询、状态迁移和 queue drain | `KernelRuntime` lifecycle methods | 用 operators 写 Journal；store 是持久真源，queue 归 runtime |
| `escalation/` | Pending approval、inbox 和 escalation 决议路径 | `KernelRuntime` approval methods | 通过 operators 与 gateway 更新；不另建审批真源 |
| `patrol_timer_runtime/` | 核心内核定时器原语（`timers.rs`）、巡检订阅（`patrol_sub.rs`）与确定性超时守护（`watchdog/`）；因 L2/L3 锁序与 `ha-runtime/build.rs` G7a 保留在内核 | `PatrolTickOutcome`/订阅记录由 `lib.rs` re-export，运行方法在 `KernelRuntime` | 调度 runtime timer 与 deadline guard；外围 `patrol_jobs` 已迁出至 `ha-plugins` |
| `patrol_timer_runtime/watchdog/` | 确定性任务超时守护（`deadline_guard.rs`，受 G7a 门禁约束）、scope diagnosis 与只读停滞诊断（`stall_detect.rs`） | `KernelRuntime` diagnosis/watchdog methods | 产出确定性超时收口与只读诊断 |
| `browser_bridge/` | 浏览器 session、takeover、frame/input 操作 | `KernelRuntime` browser methods（crate 公开） | 调用 CDP/browser operators；不得让边缘直读 runtime state |
| `cluster/` | Cluster lease、envelope、ticket routing、peer liveness | `KernelRuntime` cluster methods（该 module 公开） | 使用 operators 与 workspace atomic writes；不另立 task store |
| `memory/` | Memory 审批、scan、分层文档、ontology reconcile 与冲突裁决 | `KernelRuntime` memory methods | 消费 projection/path；reconcile 可生成修复 Bug 或记忆更新任务，不替代 Journal 或 memory agent |
| `web_search/` | 搜索路由、页面抓取与 browser resource cleanup | 公开 `KernelRuntime::execute_web_search` | 使用 search operators/network；不拥有 task lifecycle |
| `workspace/` | Workspace registry 加载、同步和持久化 | `KernelRuntime` workspace methods | 使用 `ha-config` 和 runtime paths；worker 执行不归此目录 |

### `ha-plugins`

通过 `ha-runtime/src/plugins.rs` 扩展宿主 trait（`ExecutionBackend`、`EdgeGatewayPlugin`、`HotOverridePlugin`、`PatrolPlugin`）完成依赖反转；`ha-runtime` 对 `ha-plugins` 保持零 Cargo 反向依赖。

| Module | Sole responsibility |
|---|---|
| `lib.rs` | `install_default_plugins(&runtime)` 统一装配入口 |
| `agy_backend/`、`pi_backend/`、`ext_cli_common.rs` | 实现统一 `ExecutionBackend` 窄腰的外置 CLI 推理后端 |
| `qqbot.rs` | `EdgeGatewayPlugin` 边缘网关插件 |
| `hot_override.rs` | `HotOverridePlugin` 热覆盖引擎实现（`skill\|prompt\|tool`、dry-run 影子任务与遥测；内核仅保留薄代理门面） |
| `patrol_jobs.rs` | `PatrolPlugin` 巡检任务 CRUD、脚本执行、Playbook 与周期调度实现（内核仅保留薄代理门面） |

#### Flat modules

| Module | Sole responsibility |
|---|---|
| `lib.rs` | `KernelRuntime` state、queue、共享初始化、模型与 UI 增量 `VERSION` 常量、恢复和 crate 导出；不含业务配置 owner |
| `intake.rs` | 用户/显式输入路由、queued prompt promotion、显式 intake |
| `projection.rs` | Runtime task/project/agent projection 和 SSE event facade |
| `task_archive.rs` | Archived task 检索、plan steps、retention 和 terminal archive 操作 |
| `checkpoint_mgmt.rs` | Checkpoint search/edit/remove/prune 和 error slot |
| `tickets.rs` | Structured Ticket 编号、创建、更新和 resolve/reject |
| `bugs.rs` | `bugs.jsonl` 单一权威读写账本、CRUD、受控芯片操作与自动派发（受 `ha-runtime/build.rs` G4 约束保留内核；后续 Option B 迁移时再行拆分） |
| `hot_override.rs` | 薄代理门面，转发至 `ha_plugins::hot_override::DefaultHotOverridePlugin` |
| `patrol_jobs.rs` | 参数结构/调度解析与薄代理门面，转发至 `ha_plugins::patrol_jobs::DefaultPatrolPlugin` |
| `plugins.rs` | `RuntimePluginRegistry` 与 `ExecutionBackend`、`EdgeGatewayPlugin`、`HotOverridePlugin`、`PatrolPlugin` 宿主 trait 与窄桥方法 |
| `provider_router.rs` | Provider/模型 endpoint 解析、fallback 与配置更新 |
| `provider_health.rs` | Provider 探测、circuit 状态、health report 和 fallback |
| `codex_oauth.rs` | Codex OAuth token、浏览器登录和模型发现 |
| `review_gate.rs` | Review receipt、plan/review gate、ownership return 和 cascade close |
| `stats.rs` | Usage ledger 写入、分类与查询 |
| `storage.rs` | Runtime storage layout、backup 与管理文件 |
| `system_metrics.rs` | 主机资源采样、功耗节制与 metrics report |
| `zterm_bridge.rs` | ZTerm bridge loop、远端 envelope、HTTP/SSE tunnel |
| `qqbot.rs` | QQ Bot 状态、QR/配对码、gateway 与 bot 选择 |

`intake/`、`task_archive/`、`checkpoint_mgmt/`、`tickets/`、`bugs/`、`provider_router/`、`provider_health/`、`review_gate/`、`stats/`、`storage/`、`system_metrics/`、`zterm_bridge/` 当前是 flat module，并不存在同名目录，不能把计划中的目录当作现状。`qqbot`、`agy_backend`、`pi_backend`、`hot_override` 与 `patrol_jobs` 已迁至 `crates/ha-plugins`。

### `ha-server`

| Module | Sole responsibility | Entry / boundary |
|---|---|---|
| `lib.rs` | Router 组装、`AppState` 和 UI bundle 兼容入口 | `build_router`、`build_headless_router`、`build_router_with_options` |
| `main.rs` | `humanagent-rs` 进程命令与 server lifecycle | 进程入口；启动一个 `KernelRuntime` |
| `routes/` | HTTP handler 组合，按 API domain 拆分 | `lib.rs` 的 router assembly；`routes/mod.rs` 组合 |
| `routes/api.rs` | crate 内 route facade | `pub use` 各私有 route module；只供 crate 内 router 组装，不构成 crate 外入口 |
| `routes/memory.rs` | Memory approval handler | `routes/` 内部 |
| `routes/patrol_cluster.rs` | Patrol、cluster、QQ Bot 与 ZTerm handler | `routes/` 内部 |
| `routes/providers.rs` | Provider pool、OAuth、health 与 quota handler | `routes/` 内部 |
| `routes/system.rs` | permissions、restart、cluster 与 metrics/system handler | `routes/` 内部 |
| `routes/tasks.rs` | Task、checkpoint、journal 与 trace handler | `routes/` 内部 |
| `routes/tickets_bugs.rs` | Ticket/Bug handler | `routes/` 内部 |
| `routes/ui.rs` | Static UI、ES module import 校验和版本兼容 | `routes` 内 `pub` 子模块；只供 crate 内 UI routes 调用 |
| `daemon/` | Daemon release、rollback 和 service installation | 公开 `daemon` module 经 `daemon/mod.rs` re-export 服务入口 |
| `daemon/lkg_rollback.rs` | Daemon subcommand、last-known-good promotion/rollback | `daemon/mod.rs` 内部 |
| `daemon/ota_upgrade.rs` | OTA staging 与 release activation | `daemon/mod.rs` 内部 |
| `daemon/service_install.rs` | launchd/systemd/procd service lifecycle | `daemon/mod.rs` 内部 |
| `node_proxy/` | 远端 node HTTP、SSE、release/management proxy | `node_proxy` module re-export surface |
| `node_proxy/http_proxy.rs` | Generic HTTP node proxy | `node_proxy/mod.rs` 内部 |
| `node_proxy/remote_mgmt.rs` | Remote command/rescue/upgrade management | `node_proxy/mod.rs` 内部 |
| `node_proxy/sse_proxy.rs` | SSE、release 与 UI bundle proxy | `node_proxy/mod.rs` 内部 |
| `acp.rs` | ACP RPC/SSE endpoint 与 metadata | 公开 `acp` module |
| `auth.rs` | AuthPolicy、身份标记和 middleware（本地单用户信任模型与路由权限矩阵定位见 `docs/architecture/transport-auth-trust-model.md`） | 公开 `auth` module |
| `cli_client.rs` | External CLI 对 runtime API 的访问 | 公开 `cli_client` module |
| `macos_tcc.rs` | macOS TCC helper 边界 | 公开 `macos_tcc` module，平台条件编译 |

`main.rs` 还承载 `doctor`、`projects`、`status`、`send`、`history`、`acp` 与 `daemon` 命令分派；CLI 对 Runtime API 的客户端能力由 `cli_client.rs` 提供。`routes/` 是 crate 私有模块；其中的 `api` 与 `ui` 虽声明为 `pub`，也只对 crate 其他 sibling 可见。`lib.rs` 仍是整个 crate 的单一 HTTP 组装入口。

## Frontend layered architecture

`docs/ui/index.html` 加载 `app.js`。`app.js` 是可执行组合根，初始化 transport、store、事件和视图。前端采用 ES Module 分层，职责顺序为 `api -> state -> operators -> components/views -> events -> app.js`。该顺序表示数据与交互从 transport、状态和纯投影逐步提升到呈现、用户动作和最终组合；实际 import 由更高层调用下层公开导出。`components/` 与 `views/` 同属呈现层，事件处理器会使用 API、state、operators、components 与 views。

```mermaid
flowchart TD
  API[api] --> STATE[state]
  API --> OPERATORS[operators]
  STATE --> OPERATORS
  API --> PRESENTATION[components + views]
  STATE --> PRESENTATION
  OPERATORS --> PRESENTATION[components + views]
  PRESENTATION --> EVENTS[events]
  API --> EVENTS
  STATE --> EVENTS
  OPERATORS --> EVENTS
  EVENTS --> APP[app.js]
```

允许依赖：

- `api/` 负责 daemon transport、URL/token 和 node pool。它不导入 state、operators、components、views 或 events。
- `state/` 拥有共享状态及选择/项目解析。它不导入 renderer 或 event handler。
- `operators/` 拥有纯格式、状态投影、树/Task 算法和显示 helper。operator 之间只经公开命名导出组合；renderer/view/event 通过它的命名导出获取语义。
- `components/` 和 `views/` 负责呈现。允许两者围绕具体 renderer 合作，但必须经各自公开导出；内部文件不复制状态/format owner。
- `events/` 捕获用户事件，解析状态并请求 API，再调用公开 operators、components、views。它不建立第二份 state truth。
- `app.js` 是入口与顶层组合根。它装载 `dom-events.js`，将 API、state、renderers 和事件控制器接入 DOM；顶层 live refresh 使用的 `/api/events` EventSource 也由该组合根持有。

禁止依赖：

- `api/`、`state/`、`operators/` 不得反向加载 views/events 来实现 semantic decision。
- `operators/` 不访问 DOM transport，不直接发 network mutation；`api/` 不产生视图状态。
- views/components 不得直接创建独立 daemon transport；network 经 `api/client.js` 或 node pool。
- events 之外不注册新的全局 UI 控制路径；`app.js` 不复制事件处理或领域选择算法。
- UI 不直接读取 journal/index 或推理状态；它只消费 server API projection。

| Directory / entry | Sole responsibility | Frontend entry | Allowed inputs | Forbidden use |
|---|---|---|---|---|
| `api/client.js` | HTTP request、daemon URL、token 与 URL helpers | `apiClient` 及 URL/token/client helpers | browser globals | render/state logic or top-level SSE ownership |
| `api/node-pool.js` | Direct/reachable node HTTP connections and optional EventSource subscription | `NodeConnectionPool`、`createNodePool` | `api/client.js` | shared product state or view HTML |
| `state/store.js` | Shared state and selection/project lookup | `state`、`MAIN_TAB_PANELS`、selection/name/key helpers | no renderer imports | network ownership or event registration |
| `operators/checkpoint-view.js` | Checkpoint, markdown and timing display helpers | named exports | `operators/task-tree.js` | daemon transport |
| `operators/fold-state.js` | Detail fold capture/restore | `captureFoldState`、`restoreFoldState` | DOM nodes | product state truth |
| `operators/shell-tool.js` | Shell payload display and timing | named exports | tool payloads | event registration |
| `operators/status-selector.js` | Single authoritative status projection | `computeStatusSnapshot`、`selectProjectStatus`、`selectAgentStatus`、`selectTaskTreeStatus` | task/project values | independent status mutation |
| `operators/task-tree.js` | Task hierarchy, owner/time/address formatting and escaping | `esc`、`buildTaskHierarchy`、`computeProjectStats`、address helpers | projected tasks/agent metadata | network or persistent state |
| `components/` | Reusable visual units and modals | 目录内各文件的公开 render/open/close 命名导出 | api, state, operators, sibling components | private state owner or global event facade |
| `components/settings/` | Settings tabs composed by settings modal | `create*Tab` exports | api/operators | duplicate modal shell or independent transport |
| `components/settings/provider/` | Provider editor panels | `createOAuthPanel`、`createPoolListRenderer`、`createRoleDefaultsBinder` | api/operators | second provider mutation route |
| `views/` | Whole-screen/section renderers | public `render*`, panel open/close exports | api, state, operators, components, sibling views public exports | global listener ownership |
| `views/session/` | Composer, message list and session header pieces | re-exported by `views/session-view.js` | state/operators/components | second session API client |
| `events/` | Delegated UI actions grouped by domain | `events/<domain>-events.js` 的 `register*Events` / `create*Events` 命名导出 | api, state, operators, components, views | a second state owner or transport implementation |
| `events/session/` | Composer, runtime, debug and task action handlers | composed by `events/session-events.js` | same as events | duplicate panel dispatch |
| `dom-events.js` | Root event registration | `registerDomEvents` | four domain event registrars | network/domain algorithms |
| `app.js` | UI boot and top-level composition | executable entry, no export | all public layer APIs | alternate global event or state owner |

`events/` 会直接写入 `state/store.js` 导出的共享对象；store 是状态的唯一容器，事件文件只执行用户动作触发的 state transition。若未来把 transition 抽成纯算子，算子应作为经 operator 命名导出的单一语义入口，调用方仍使用同一个 store 容器。

`components/settings/memory-tab.js` 与 `components/settings/skills-tab.js` 当前只保留显式空模块说明，settings modal 不加载这两个 tab。它们不是新的 feature owner。

## Change checklist

- 新 module 先复用现有 owner 和 semantic entry。
- 同层 facade 只给 sibling 一个入口；目录实现文件保持内部。
- 跨层能力只从目标 crate 的 `lib.rs` 或目标层的公开方法进入。
- 更新本文件时同步检查 `AGENTS.md` 唯一 owner 段和 README 目录概览。
- 依据是源码目录、module 声明、公开导出和 Cargo 依赖；计划中的模块不得写成已存在。
