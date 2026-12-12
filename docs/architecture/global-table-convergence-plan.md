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
| **Batch 3** | `refactor/gt-b3-unique-state-ontology-store` | 状态对象唯一表（`ONTOLOGY_OBJECTS_TABLE` 扩编校准至 22 项真实持久化对象并同步 `.tables/*.md`）+ `ha-store` 共享原子写/孤儿清理/`StampedFileCache` 算子 + 消除 `bugs.rs` 与 `watchdog/mod.rs` 全局 `OnceLock` + `TASK_DENY_REASON_TABLE` 与 `DESIGN_TURN_JOURNAL_REDUCER_TABLE` | `HA_SYNC_TABLES=1 cargo test -p ha-config` + `ha-store` + `ha-operators::fsm` (65/65) + `ha-runtime` + `ontology_gates` + `arch-gates`/`release-gates` (19/19) 全绿 | `COMPLETED` | `bf6cb64c8` / `d37f7d01d` |
| **Batch 4** | `refactor/gt-b4-single-schema-and-ui-tables` | 前后端唯一状态元数据真源导出（删除 `system.rs` 手写 JSON 字面量并修复 `created.queued` 漂移 + Rust/UI 1:1 零漂移门禁 + 修复 2 个存量漂移 release gate 达 21/21 全绿）+ `provider_router.rs` 端点路由表共享算子 + 前端唯一 `UI_STORE_SCHEMA_TABLE` 与 `runtime-sync.js` SSE 处理器表化 | `pnpm run test:gates` (21/21 全绿) + `pnpm run test:ui:syntax` + Rust 相关单测全绿 | `COMPLETED` | - |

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

### Batch 3：状态对象唯一表、`ha-store` 共享原子存储算子与声明式 FSM 表（P0-2 + P1-5）[已完成]

1. **交付摘要（`bf6cb64c8` -> `d37f7d01d`）**：
   - `crates/ha-config/src/ontology_table.rs` 扩编并校准 `ONTOLOGY_OBJECTS_TABLE` 至 22 项权威状态对象（修正 `agent-inbox.json`、`workspaces.json`、`qqbot/state/gateway-status.json` 路径，收编 `PatrolJob`、`PendingTimer`、`WatchdogWokenState`、`AutoDispatchState`、`ClusterNodeState`、`PauseAndGateState`、`QueuedPrompt`、`RuntimeGovernanceState`、`PowerAndMetricsState`、`MachineVault`）与 18 条对象关系，并同步 `.tables/{objects,relations}.md`。
   - `crates/ha-store/src/document.rs` 沉淀共享 `cleanup_stale_atomic_tmp_files`（在原子写盘时自动回收同目录过期 `.tmp-*` 孤儿）、`mutate_json_document`、`file_stamp` 与 `StampedFileCache<T>`；物理删除 `bugs.rs` 与 `watchdog/mod.rs` 两处进程全局 `OnceLock<Mutex<()>>`、物理删除 `KernelRuntime::file_stamp` 冗余包装，并统一收编 `transitions.rs`、`agy_backend/cli_args.rs`、`tickets.rs` 的重复落盘与缓存样板（严格遵守 `ha-operators` 不产生 `ha-store` 生产依赖的架构边界）。
   - `crates/ha-operators/src/fsm/task_fsm_op.rs` 的拒绝原因收敛为 `TASK_DENY_REASON_TABLE`；`crates/ha-runtime/src/design.rs` 的日志扫描收敛为 `DESIGN_TURN_JOURNAL_REDUCER_TABLE`。

### Batch 4：前后端唯一状态元数据真源、Provider 路由共享与前端唯一 Store/SSE 表（P1-3 + P2-6 + P3-7）

1. **唯一 Owner**：`crates/ha-operators/src/status_projection_op.rs`、`crates/ha-server/src/routes/system.rs`、`crates/ha-runtime/src/provider_router.rs`、`docs/ui/state/store.js`、`docs/ui/operators/runtime-sync.js`、`tests/release/`。
2. **收敛动作**：
   - 在 `crates/ha-operators/src/status_projection_op.rs` 扩展唯一权威的 5 张实体状态元数据表（`TASK` / `BUG` / `TICKET` / `DESIGN` / `MEMORY`）及 `export_ui_status_schema_json()`，删除 `system.rs` 手写 JSON 字面量改为直接从 `ha-operators` 表序列化输出（修正 `created.queued = false`），并在 `tests/release/arch-gates.test.mjs` 建立 Rust 真源表与 `docs/ui/operators/op-table.js` 逐字段 1:1 零漂移门禁。
   - 一并修复 `tests/release/approval-markdown-render.test.mjs` 与 `tests/release/status-selector-single-source.test.mjs` 两个历史漂移门禁测试，确保 `pnpm run test:gates` 全部测试文件全绿通过。
   - 在 `crates/ha-runtime/src/provider_router.rs` 建立 `PROVIDER_TRANSPORT_TABLE` 与共享端点解析算子，消融 `resolve_live_intake_endpoint_with_meta` 与 `resolve_live_endpoint_with_meta_for_task` 的双份重复解析分支。
   - 在 `docs/ui/state/store.js` 建立唯一 `UI_STORE_SCHEMA_TABLE` 派生全部初始状态字段（删除 `app.js` 隐式 `Object.assign` 扩字段与跨文件重复定义的 `MAIN_TAB_PANELS`），并将 `docs/ui/operators/runtime-sync.js` 的 SSE 增量动作收敛为声明式 `SSE_DELTA_HANDLER_TABLE` 与 `SSE_SPECIAL_EVENT_HANDLER_TABLE`。

## 复盘与计划修正日志

- **2026-12-11 (Batch 0 -> `1c68f0f72`)**: 完成全仓只读审计并落盘 4 批次 SESE 全局表化收敛计划。
- **2026-12-11 (Batch 1 复盘修正 -> `905ecf0c3`)**:
  1. 将共享参数校验算子精确分层为 Agent 入参类型强校验（`validate_op_param_types_map`）+ HTTP UI/ACP 必填与类型双强校验（`validate_op_params_value`），兼容运行时处理器默认值与定制 `HA-ERR-*` 错误码。
  2. 吸收外部 `Batch 7` (`6fe6aecd0`) 变动，并将 2 个历史漂移门禁测试纳入 Batch 4 收口。
- **2026-12-11 (Batch 2 复盘修正 -> `f023504b8`)**:
  1. HTTP 顶层协议路由、CLI 命令路由与前端 API 路由均已归口唯一声明式表并通过 `arch-gates` 静态门禁验证。
  2. 将 `watchdog/mod.rs` 的全局 `OnceLock` 与多处手写 `json.tmp` 纳入 Batch 3 统一委托至 `ha-store`。
- **2026-12-11 (Batch 3 复盘修正 -> `d37f7d01d`)**:
  1. 架构门禁校验确认 `ha-operators` 严禁引入对 `ha-store` 的生产依赖（`release-gates.test.mjs` 硬红线），故 `ha-operators` 内纯算子保持零 `ha-store` 依赖，`ha-runtime` 全量共享 `ha-store::{write_file_atomic, write_json_document, mutate_json_document, StampedFileCache}` 并彻底删除 `KernelRuntime::file_stamp` 死包装。
  2. 期间外部提交 `Batch 8` (`8b6c471e0`) 合入 `main`（含 `cli_args.rs` 表化改动），Batch 3 已自动无冲突合入 `main` (`d37f7d01d`)；进入 Batch 4 时将连同 `8b6c471e0` 一并跑通全量测试验证。


## Batch 4 终审复盘与全局收口记录 (`COMPLETED`)

- **前后端唯一状态元数据真源闭环**：在 `crates/ha-operators/src/status_projection_op.rs` 建立 `TASK_UI_STATUS_META_TABLE`、`BUG_UI_STATUS_META_TABLE`、`TICKET_UI_STATUS_META_TABLE`、`DESIGN_UI_STATUS_META_TABLE`、`MEMORY_UI_STATUS_META_TABLE` 与 `UI_SLICE_CONTRACTS_TABLE` 并导出 `export_ui_status_schema_json()`；物理删除 `crates/ha-server/src/routes/system.rs` 中 60 行手写重复 JSON，修复 `taskStatuses.created.queued` 前后端真值漂移与 `memoryStatuses.*.badgeCls` 缺失，并由 `arch-gates.test.mjs` (`gate_ui_status_meta_single_source_parity`) 锁死 1:1 字段零漂移。
- **Provider 协议与传输端点唯一共享算子**：在 `crates/ha-runtime/src/provider_router.rs` 建立 `PROVIDER_PROTOCOL_WIRE_TABLE` 与 `PROVIDER_TRANSPORT_TABLE`，将 Two-Tier Intake (`resolve_live_intake_endpoint_with_meta`) 与 Task 执行 (`resolve_live_endpoint_with_meta_for_task` / `resolve_live_endpoint_for_task`) 收敛至唯一共享算子 `build_endpoint_from_pool_entry`，消除双份端点构造与二次读锁重复解析。
- **前端唯一状态表与 SSE 查表分发**：在 `docs/ui/state/store.js` 建立 `UI_STORE_SCHEMA_TABLE` (65 列完整状态 Schema)，删除 `docs/ui/app.js` 的 `Object.assign(state, ...)` 二次猴子补丁；在 `docs/ui/operators/runtime-sync.js` 建立 `SSE_DELTA_ACTION_HANDLER_TABLE` 与 `SSE_SPECIAL_EVENT_HANDLER_TABLE` 取代过程式分支，并由 `gate_ui_store_single_schema_and_sse_tables` 门禁锁死。
- **全量门禁清零**：导出 `renderPendingMemoryGroupsHtml` 纯函数组合算子，修复存量漂移门禁测试，全仓 `npm run test:ui:syntax` 与 `node --test tests/release/*.test.mjs` 达 **24/24 全绿**，四大架构铁律（唯一状态表、唯一路由表、唯一 Operation 表、跨层共享算子）全部闭环落主线 `main`。

## Batch 5 — 全局终审收尾、唯一真源 100% 补齐与重复实现物理消融 (`COMPLETED`)

- **目标 1（前端 Store 100% 单表锁死 + 零野生 `.status` + 消除重复状态徽章表）**：
  - 将全仓所有导入 `docs/ui/state/store.js` 模块中动态写入的 22 个遗漏字段全量补入 `UI_STORE_SCHEMA_TABLE`（达 99/99 = 100% 覆盖），并在 `tests/release/arch-gates.test.mjs` 新增静态 AST/正则写门禁：任何 `state.<prop> = ...` 若未在 `UI_STORE_SCHEMA_TABLE` 声明直接阻断 CI。
  - 将 `inspector-panels.js` 中的局部 `TICKET_STATUS_BADGE_TABLE` 与 `BUG_STATUS_LABEL_TABLE` 合并进唯一真源 `status_projection_op.rs` 与 `op-table.js`（物理删除局部重复表）；清除 `task-activity.js` 与 `runtime-sync.js` 仅剩的 2 处野生 `.status` 字面量判断并加门禁锁死。
- **目标 2（后端 `ONTOLOGY_OBJECTS_TABLE` 实盘 100% 覆盖并同步 `.tables/*.md`）**：
  - 补齐 `memory/reconcile.jsonl`、`memory-audit/deferred-failures.jsonl`、`qqbot/state/*` 全集、`releases/manifest.json`、`config.toml`/`internal.toml`、`index/code-intel.jsonl`、`error-samples/index.jsonl`、`agents/<key>/allowed-paths.json` 与 `node-nicknames.json` 等实盘持久化对象，通过 `HA_SYNC_TABLES=1` 自动同步 `.tables/*.md`。
- **目标 3（跨全仓底层共享算子下沉 `ha-types` + 物理删除多份重复实现与死代码）**：
  - 在 `crates/ha-types/src/codec.rs` 提供全局唯一零依赖表驱动 Base64 / Base64URL 编解码算子，**物理删除** `chrome_cdp_op.rs`、`codex_oauth_op.rs`、`vault_op.rs`、`qqbot.rs` 中 4 份重复手写 Base64 实现。
  - 在 `crates/ha-types/src/atomic_fs.rs` 提供全局唯一原子文件写与 `.tmp` 孤儿清理算子，贯通 `ha-store`、`ha-config`、`ha-operators`、`ha-server` 四层复用，**物理删除**散落在各包的手写 `.tmp + fs::rename` 重复实现；删除 `crates/ha-server/src/routes/ui.rs` 死路由函数 `serve_static`。

## Batch 6 — 增量编译正确性加固与全局重复设计清理 (`COMPLETED`)

遵循「先保证 100% 正确、清理重复设计，再进入 Code Ablation」的两阶段原则，在保留外围兼容 HTTP 入口不破坏存量调用的前提下彻底消除架构内的平行重复设计：
1. **增量编译正确性修复 (`crates/ha-config/build.rs`)**：
   - 补齐 `println!("cargo:rerun-if-changed=build.rs");`，修复 `build.rs` 自身演进时 Cargo 因存在局部 `rerun-if-changed` 跳过重跑构建脚本、导致 `debug`/`release` 增量 `OUT_DIR/compiled_op_lists.rs` 失步的隐蔽缺陷，并由 `arch-gates.test.mjs` 静态门禁锁死。
2. **跨层唯一参数提取设计 (`crates/ha-types/src/op_args.rs`)**：
   - 将 `ha-config::JsonOpArgs(&Value)` 与 `ha-runtime::dispatch::ToolArgs(&BTreeMap<String, Value>)` 两套平行参数提取结构体合并为唯一的 `ha_types::op_args::JsonOpArgs<'a, M: JsonFieldMap = Value>`，物理消除 `ha-runtime` 85 行重复提取器实现并由门禁禁止全仓再定义第二个 `JsonOpArgs`/`ToolArgs` 结构体。
3. **跨层唯一按路径进程文件锁与原子 JSONL 追加设计 (`crates/ha-types/src/atomic_fs.rs`)**：
   - 在 `ha-types::atomic_fs` 沉淀唯一的 `with_path_lock` 与 `append_jsonl_line(_with_mode)`，统一替换 `ha-store/src/document.rs` (`DOC_LOCKS`)、`ha-operators/src/dispatch_log_op.rs` (`DISPATCH_LOG_LOCK`)、`ha-operators/src/error_sample_op.rs` (`ERROR_INDEX_LOCK` + 非原子 `fs::write`) 与 `ha-runtime/src/stats.rs` (`USAGE_LEDGER_LOCK` + 非原子 `save_known_cache_patterns`) 4 套各自为政的进程锁与追加写设计。
4. **前端领域写操作 100% 单一协议收敛 (`API_OP_METHOD_TABLE` <-> `HTTP_UI_OP_CONTRACT_TABLE` <-> `RESOURCE_OP_ROUTES`)**：
   - 将原先滞留在前端 `API_REST_METHOD_TABLE` 的最后 13 项领域写操作（`daemon.apply_update_restart`、`provider.upsert`、`provider.set_defaults`、`workspace.{create,update,delete,create_project}`、`project.{update,delete}`、`bug.create`、`memory.flush_rejection_reflection`、`qqbot.send`、`system.set_power_mode`）全量纳入 `HTTP_UI_OP_CONTRACT_TABLE`（扩至 110 项）与 `RESOURCE_OP_ROUTES`（零业务代码复制，直接委托同一单源处理器），前端 `API_REST_METHOD_TABLE` 清零全部 `PUT`/`PATCH`/`DELETE` 与领域写分支（仅保留 `GET` 读视图与对话入口 `POST /api/chat`），并建立前端 `API_OP_METHOD_TABLE` 到后端 `HTTP_UI_OP_CONTRACT_TABLE` 的全量跨栈门禁。
5. **前端基础算子去重 (`docs/ui/operators/`)**：
   - 统一 HTML 转义算子 `esc` / `escapeAttr` 至唯一真源 `docs/ui/operators/op-table.js`（消除 `task-tree.js` 与 `remote-auth-guard.js` 重复实现，并加静态门禁锁死）；将 `task-tree.js::formatTimelineTime` 统一委托至 `op-table.js::formatTimelineTimestamp(..., 'smartToday')`。

## 下一阶段预告：Batch 7 — 纯减法瘦身消融 (`PENDING` · 待确认启动)

在 Batch 6 完成全部重复设计归口与 25/25 架构门禁锁死后，后续 Code Ablation 仅做确定性减法：
1. 清理零生产调用的历史 HTTP 兼容端点与仓库根目录零引用遗留契约目录 `contracts/`（1,134 LOC TS）。
2. 将前端剩余 `GET` 读视图按需迁入 `GET /api/query/{resource}/{view}` 并收敛历史 REST 读包装。
3. 拆解 >1,500 LOC 巨石文件（`design.rs`、`bugs.rs`、`inspector-panels.js`）中的历史兼容冗余分支与 `qqbot-bridge.mjs` 一次性扫码子进程。
