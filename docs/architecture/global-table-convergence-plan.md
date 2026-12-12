# 全局表化、一切皆表与跨层代码共享收敛计划 (Global Table Convergence Plan)

- **建立基线**: `e38b28c38` (`v0.1.43` / `table-b1..b6` 之后)
- **执行准则**:
  1. **状态一定是一张表，并且是唯一的表**：持久化拓扑归口唯一 `ONTOLOGY_OBJECTS_TABLE`，状态元数据归口唯一 `*_STATUS_META_TABLE`，前端状态归口唯一 `UI_STORE_SCHEMA_TABLE`，禁绝表外黑户文件、进程全局 `OnceLock` 旁路单例与隐式动态属性挂载。
  2. **路由是唯一的表**：HTTP 顶层协议、二级 Query/Op、ACP、CLI 客户端、Provider 端点解析与前端 API/SSE 路由均由唯一真源表驱动，禁绝表外 `.merge()` 旁路路由与过程式 `match` 拼路径。
  3. **operation 是唯一的表**：所有跨通道操作契约、参数规范（`ParamSpec`）与权限规则归口 `ha-config` 唯一真源表，由共享校验算子驱动 Agent 工具、ACP 与 HTTP UI 入口，禁绝表外内联 tuple 特例与无权限裸路由。
  4. **能够共享的代码就共享**：参数校验、原子写盘与 `(mtime, size)` 文件戳缓存、状态元数据导出、Provider 端点解析统一沉淀为共享算子，物理删除多处复制粘贴样板。
- **交付纪律**: 每个 Batch 必须在独占 Git worktree 中开发并通过 Rust + UI + Arch 门禁验证，独立提交并合并入 `main`，合并后复盘检查本计划、修正后续细节并更新状态后再进入下一 Batch；不触碰正在运行的长程 Daemon。

## 批次进度总表

| Batch | 分支 / Worktree 标识 | 核心收敛目标 | 关键验收门禁 | 当前状态 | 合并提交 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Batch 0** | `refactor/gt-b0-plan` | 全局审计结论与 4 批次可执行收敛计划落盘 | 计划文档结构与不变量完整落盘并合入 `main` | `COMPLETED` | `c4dcf8692` / `1c68f0f72` |
| **Batch 1** | `refactor/gt-b1-unique-operation-table` | 全局唯一全通道 Operation & Permission 表 (`ha-config`) + 跨通道共享 `ParamSpec` / `JsonOpArgs` 算子 + 消除 `resource_op.rs` 5 条硬编码权限特例与重复 `guard`/`read_only` 列 | `HA_SYNC_TABLES=1` 零漂移；`ha-config` / `ha-runtime::dispatch` / `ha-server::{resource_op,acp}` / `ontology_gates` / `arch-gates` 全绿 | `COMPLETED` | `33f1252b3` / `905ecf0c3` |
| **Batch 2** | `refactor/gt-b2-unique-route-table` | 协议与客户端唯一路由表（消除 `ha-server/src/lib.rs` 的 `approval_inbox_router` 旁路挂载、`cli_client.rs` 过程式 `match` 转 `CLI_CLIENT_COMMAND_TABLE` + `CLI_BUG_OP_ROUTE_TABLE`、`docs/ui/api/client.js` 绕表方法全量收编） | `arch-gates.test.mjs`（新增 `lib.rs` 零表外路由静态门禁）+ `cargo test -p ha-server --lib` + `pnpm run test:ui:syntax` | `COMPLETED` | `86f6102ef` / `f023504b8` |
| **Batch 3** | `refactor/gt-b3-unique-state-ontology-store` | 状态对象唯一表（`ONTOLOGY_OBJECTS_TABLE` 对齐 `~/.humanagent` 全部真实持久化文件并重同步 `.tables/*.md`）+ `ha-store` 共享原子写/孤儿清理/文件戳算子 + 消除 `bugs.rs` 与 `watchdog/mod.rs` 全局 `OnceLock` + `task_fsm_op` 拒绝原因表与 `design.rs` 折叠表 | `HA_SYNC_TABLES=1 cargo test -p ha-config` + `cargo test -p ha-store -p ha-operators -p ha-runtime` | `IN_PROGRESS` | - |
| **Batch 4** | `refactor/gt-b4-single-schema-and-ui-tables` | 前后端唯一状态元数据真源导出（删除 `system.rs` 手写 JSON 字面量并修复 `created.queued` 漂移 + Rust/UI 1:1 零漂移门禁 + 修复 2 个存量漂移 release gate 达 21/21 全绿）+ `provider_router.rs` 端点路由表共享算子 + 前端唯一 `UI_STORE_SCHEMA_TABLE` 与 `runtime-sync.js` SSE 处理器表化 | `pnpm run test:gates` (21/21 全绿) + `pnpm run test:ui:syntax` + Rust 相关单测全绿 | `PENDING` | - |

## 各批次详细实施规范

### Batch 1：全局唯一 Operation & Permission 表与共享参数校验算子（P0-1）[已完成]

1. **交付摘要（`33f1252b3` -> `905ecf0c3`）**：
   - `crates/ha-config/src/op_contract_table.rs` 成为全仓唯一跨通道操作与权限真源：统一承载 `OPERATION_CONTRACT_TABLE`（70 条 Agent 工具）、`HTTP_UI_OP_CONTRACT_TABLE`（97 条 HTTP UI 资源操作）、`ACP_OP_CONTRACT_TABLE`（10 条 ACP JSON-RPC 方法）及 `ARCHITECTURAL_PERMISSION_LAW_TABLE`（5 条架构级 allow/deny 边界法则），并由 `build.rs` 执行编译期唯一性与非空守卫校验。
   - `crates/ha-config/src/tools.rs` 沉淀共享 `JsonOpArgs` 提取器、`validate_op_params_value` / `validate_op_param_types_map` 参数校验算子与唯一 `render_permissions_markdown()` 渲染器。
   - 物理删除 `ha-server/src/routes/resource_op.rs` 中 `ResourceOpRouteRow.guard` 重复列、手写参数提取样板与 53 行硬编码 `render_permissions_markdown()`；删除 `ha-server/src/acp.rs` 中 `AcpMethodRow.read_only` 重复列，并建立 1:1 双射单测门禁。

### Batch 2：协议与客户端路由唯一表收敛（P1-4）[已完成]

1. **交付摘要（`86f6102ef` -> `f023504b8`）**：
   - `crates/ha-server/src/lib.rs` 引入 `HttpRouteMount::{App, Narrow}` 与 `http_narrow_route`，将 `/api/approvals/inbox` 原生纳入唯一 `HTTP_PROTOCOL_ROUTE_TABLE`（严格保持 `ApprovalInboxQueryHandle` 窄端口隔离），物理删除表外 `approval_inbox_router` `.merge()`；并在 `tests/release/arch-gates.test.mjs` 锁死 `lib.rs` 零表外 `"/api/..."` 路由字面量。
   - `crates/ha-server/src/cli_client.rs` 消融两层过程式 `match`，收敛为声明式 `CLI_CLIENT_COMMAND_TABLE` 与 `CLI_BUG_OP_ROUTE_TABLE` + 命令与别名唯一性单测。
   - `docs/ui/api/client.js` 扩展表编译器支持 `PUT`、`timeoutMs`、`resolveRunner` 与 `API_ETAG_QUERY_TABLE`，将 `resolveStartupGate`、`updateSystemPowerMode`、`getChatHistory`、`getTasks` 全部收编。

### Batch 3：状态对象唯一表、`ha-store` 共享原子存储算子与声明式 FSM 表（P0-2 + P1-5）

1. **唯一 Owner**：`crates/ha-config/src/ontology_table.rs`、`crates/ha-store`、`crates/ha-operators/src/fsm/task_fsm_op.rs`、`crates/ha-runtime/src/design.rs`。
2. **收敛动作**：
   - 扩编并校准 `ONTOLOGY_OBJECTS_TABLE` 覆盖 `~/.humanagent` 全部权威持久化状态对象（修正 `agent-inbox.json`、`workspaces.json`、`patrol-jobs.json` 等失配路径，收编集群/节点/暂停/定时器/权限/队列/电源/安全守卫/Vault/QQBot/Watchdog 状态文件），执行 `HA_SYNC_TABLES=1` 同步 `.tables/{objects,relations,events,resources}.md`（同时吸收外部 `6fe6aecd0` Batch 7 变更后的最新表快照）。
   - 在 `crates/ha-store` 新增共享原子文件写盘同目录过期 `.tmp-*` 孤儿自动清扫算子与 `file_stamp(path)` / `StampedFileCache<T>` 共享算子，共享替换 `bugs.rs`（物理删除 `auto_dispatch_state_lock` 进程全局 `OnceLock`）、`patrol_timer_runtime/watchdog/mod.rs`（物理删除 `watchdog_woken_persist_lock` 进程全局 `OnceLock`）、`task_lifecycle/transitions.rs`、`agy_backend/cli_args.rs`、`tickets.rs` 等手写 `json.tmp` 与 `file_stamp` 重复样板。
   - 将 `task_fsm_op.rs` 的拒绝文案 `match (state, op)` 收敛为静态 `TASK_DENY_REASON_TABLE`；将 `design.rs` 私扫 `journal.jsonl` 的过程式 `match` 收敛为静态函数指针表 `DESIGN_TURN_JOURNAL_REDUCER_TABLE`。

### Batch 4：前后端唯一状态元数据真源、Provider 路由共享与前端唯一 Store/SSE 表（P1-3 + P2-6 + P3-7）

1. **唯一 Owner**：`crates/ha-operators/src/status_projection_op.rs`、`crates/ha-server/src/routes/system.rs`、`crates/ha-runtime/src/provider_router.rs`、`docs/ui/state/store.js`、`docs/ui/operators/runtime-sync.js`、`tests/release/`。
2. **收敛动作**：
   - 在 `crates/ha-operators/src/status_projection_op.rs` 定义唯一权威的 5 张实体状态元数据表（`TASK` / `BUG` / `TICKET` / `DESIGN` / `MEMORY`），删除 `system.rs` 手写 JSON 字面量改为直接从 `ha-operators` 表序列化输出（修正 `created.queued = false`），并建立 Rust 真源表与 `docs/ui/operators/op-table.js` 逐字段 1:1 零漂移门禁。
   - **修正项（来自 Batch 1 实测发现）**：一并修复 `tests/release/approval-markdown-render.test.mjs` 与 `tests/release/status-selector-single-source.test.mjs` 两个历史漂移门禁测试，确保 `pnpm run test:gates` 达到 **21/21 全绿**。
   - 在 `crates/ha-runtime/src/provider_router.rs` 建立 `PROVIDER_TRANSPORT_TABLE` 与共享端点解析算子，消融双份重复解析分支。
   - 在 `docs/ui/state/store.js` 建立唯一 `UI_STORE_SCHEMA_TABLE` 派生全部初始状态字段（删除 `app.js` 隐式 `Object.assign` 扩字段与跨文件重复定义的 `MAIN_TAB_PANELS`），并将 `docs/ui/operators/runtime-sync.js` 的 SSE 增量动作收敛为声明式处理器表。

## 复盘与计划修正日志

- **2026-12-11 (Batch 0 -> `1c68f0f72`)**: 完成全仓只读审计并落盘 4 批次 SESE 全局表化收敛计划。
- **2026-12-11 (Batch 1 复盘修正 -> `905ecf0c3`)**:
  1. 校验发现 Agent 工具契约表中的 `required` 同时承担 LLM JSON Schema 强约束提示，而运行时 `dispatch/*` 处理器自身带有上下文默认值（如 `task.close` 默认当前 `ctx.task_id`、`bug.create` 默认 `kind="bug"` / `severity="p2"`、`comm.send` 支持 `to`/`toAddress` 别名）与定制 `HA-ERR-*` 错误码；据此将共享校验算子精确分层为 Agent 入参类型强校验（`validate_op_param_types_map`）+ HTTP UI/ACP 必填与类型双强校验（`validate_op_params_value`），实现零回归接入。
  2. 发现外部 `Batch 7` (`6fe6aecd0`) 已在期间合入 `main`，Batch 1 零冲突合入；在 Batch 3 增加全量 `HA_SYNC_TABLES=1` 对 `.tables/{objects,relations,events,resources}.md` 的同步以吸收外部提交变动。
  3. 发现 `tests/release/` 下存在 2 个早先 UI 重构遗留的失效测试（`approval-markdown-render.test.mjs` 与 `status-selector-single-source.test.mjs`），已纳入 Batch 4 一并收口确保 `pnpm run test:gates` 21/21 全绿。
- **2026-12-11 (Batch 2 复盘修正 -> `f023504b8`)**:
  1. HTTP 顶层协议路由、CLI 命令路由与前端 API 路由均已归口唯一声明式表并通过 `arch-gates` 静态门禁验证。
  2. 进入 Batch 3 前深度扫描发现：除 `bugs.rs` 的 `auto_dispatch_state_lock` 外，`patrol_timer_runtime/watchdog/mod.rs` 亦存在同类进程全局 `OnceLock<Mutex<()>>`（`watchdog_woken_persist_lock`）+ 手写 `json.tmp` 写盘，且 `transitions.rs`、`agy_backend/cli_args.rs` 等处亦有手写 `json.tmp` 重复逻辑；一并在 Batch 3 统一收敛到 `ha-store` 共享原子写算子并增加同目录过期 `.tmp-*` 孤儿自动清扫。
