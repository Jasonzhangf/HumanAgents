# 全局表化、一切皆表与跨层代码共享收敛计划 (Global Table Convergence Plan)

- **建立基线**: `e38b28c38` (`v0.1.43` / `table-b1..b6` 之后)
- **执行准则**:
  1. **状态一定是一张表，并且是唯一的表**：持久化拓扑归口唯一 `ONTOLOGY_OBJECTS_TABLE`，状态元数据归口唯一 `*_STATUS_META_TABLE`，前端状态归口唯一 `UI_STORE_SCHEMA_TABLE`，禁绝表外黑户文件、进程全局 `OnceLock` 旁路单例与隐式动态属性挂载。
  2. **路由是唯一的表**：HTTP 顶层协议、二级 Query/Op、ACP、CLI 客户端、Provider 端点解析与前端 API/SSE 路由均由唯一真源表驱动，禁绝表外 `.merge()` 旁路路由与过程式 `match` 拼路径。
  3. **operation 是唯一的表**：所有跨通道操作契约、参数规范（`ParamSpec`）与权限规则归口 `ha-config` 唯一真源表，由共享校验算子驱动 Agent 工具与 HTTP UI 入口，禁绝表外内联 tuple 特例与无权限裸路由。
  4. **能够共享的代码就共享**：参数校验、原子写盘与 `(mtime, size)` 文件戳缓存、状态元数据导出、Provider 端点解析统一沉淀为共享算子，物理删除多处复制粘贴样板。
- **交付纪律**: 每个 Batch 必须在独占 Git worktree 中开发并通过 Rust + UI + Arch + AppSDK 表门禁验证，独立提交并合并入 `main`，合并后复盘检查本计划、修正后续细节并更新状态后再进入下一 Batch；不触碰正在运行的长程 Daemon。

## 批次进度总表

| Batch | 分支 / Worktree 标识 | 核心收敛目标 | 关键验收门禁 | 当前状态 | 合并提交 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Batch 0** | `refactor/gt-b0-plan` | 全局审计结论与 4 批次可执行收敛计划落盘 | 计划文档结构与不变量完整落盘并合入 `main` | `COMPLETED` | 见本提交 |
| **Batch 1** | `refactor/gt-b1-unique-operation-table` | 全局唯一 Operation & Permission 表 (`ha-config`) + 跨通道共享 `ParamSpec` 校验算子 + 消除 `resource_op.rs` 5 条硬编码权限特例与 `policy.manage` 漏权限告警 | `HA_SYNC_TABLES=1` 零漂移；`appsdk verify .` 表审计 `0 errors, 0 warnings`；`cargo test -p ha-config -p ha-server -p ha-runtime` 通过 | `PENDING` | - |
| **Batch 2** | `refactor/gt-b2-unique-route-table` | 协议与客户端唯一路由表（消除 `ha-server/src/lib.rs` 的 `approval_inbox_router` 旁路挂载、`cli_client.rs` 过程式 `match` 转 `CLI_CLIENT_ROUTE_TABLE`、`docs/ui/api/client.js` 绕表方法收编） | `pnpm run test:gates` + `cargo test -p ha-server`；静态门禁锁死 `lib.rs` 零表外 `/api/` 路由 | `PENDING` | - |
| **Batch 3** | `refactor/gt-b3-unique-state-ontology-store` | 状态对象唯一表（`ONTOLOGY_OBJECTS_TABLE` 对齐 `~/.humanagent` 全部真实持久化文件）+ `ha-store` 共享原子写/孤儿清理/文件戳缓存算子 + 消除 `bugs.rs` 全局 `OnceLock` + `task_fsm_op` 拒绝原因表与 `design.rs` 折叠表 | `cargo test -p ha-store -p ha-config -p ha-operators -p ha-runtime`；`.tables/objects.md` 同步且门禁锁死零表外状态文件名 | `PENDING` | - |
| **Batch 4** | `refactor/gt-b4-single-schema-and-ui-tables` | 前后端唯一状态元数据真源导出（删除 `system.rs` 手写 JSON 字面量并修复 `created.queued` 漂移 + Rust/UI 1:1 零漂移门禁）+ `provider_router.rs` 端点路由表共享算子 + 前端唯一 `UI_STORE_SCHEMA_TABLE` 与 `runtime-sync.js` SSE 处理器表化 | `pnpm run test:gates` + `pnpm run test:ui:syntax` + `appsdk verify .` 全绿 | `PENDING` | - |

## 各批次详细实施规范

### Batch 1：全局唯一 Operation & Permission 表与共享参数校验算子（P0-1）

1. **唯一 Owner**：`crates/ha-config/src/op_contract_table.rs`。
2. **现状病灶**：
   - `gate-table-audit.log` 存在 `UNPROTECTED_ROUTE_OP | policy.manage`（`dispatch/mod.rs:70` 在权限表无记录）及 5 项 `.tables/*.md` `STALE_TABLE` 告警。
   - `crates/ha-server/src/routes/resource_op.rs:978-1030` 在 `render_permissions_markdown()` 内硬编码了 5 条内联 tuple 特例（`memory_agent` 3 条 deny + `acp` 2 条 allow），脱离 `ha-config` 真源表。
   - `ParamSpec` 已在 `op_contract_table.rs` 定义，但 `dispatch/mod.rs` 与 `resource_op.rs` 未共享基于 `ParamSpec` 的必填字段与类型校验算子。
3. **收敛动作**：
   - 在 `crates/ha-config/src/op_contract_table.rs` 定义唯一权威权限与跨通道操作元数据表（补齐 `policy.manage` 及原 `resource_op.rs` 硬编码的 5 条权限规则，收编 HTTP UI / ACP 操作权限声明接口）。
   - 在 `op_contract_table.rs` 提供共享算子 `validate_op_params(op_name: &str, args: &serde_json::Value) -> Result<(), String>`，由 `ha-runtime/src/dispatch/mod.rs` 在工具执行入口统一调用校验契约参数（消除散落的参数类型漂移）。
   - 删除 `resource_op.rs` 中 `render_permissions_markdown()` 的 5 条内联硬编码 tuple，改为 100% 从 `ha-config` 权限表与 `RESOURCE_OP_ROUTES` 声明列渲染；新增跨 crate 对齐单测，锁死 `KERNEL_TOOL_DISPATCH_TABLE`、`RESOURCE_OP_ROUTES`、`ACP_METHOD_TABLE` 无任何漏登记操作。
   - 执行 `HA_SYNC_TABLES=1` 更新 `.tables/{events,objects,permissions,relations,resources}.md`，确保 `appsdk verify .` 表审计达到 `0 errors, 0 warnings`。

### Batch 2：协议与客户端路由唯一表收敛（P1-4）

1. **唯一 Owner**：`crates/ha-server/src/lib.rs`、`crates/ha-server/src/cli_client.rs`、`docs/ui/api/client.js`。
2. **现状病灶**：
   - `crates/ha-server/src/lib.rs:146-156` 使用独立 `approval_inbox_router` `.merge()` 挂载 `/api/approvals/inbox`，绕过了 `HTTP_PROTOCOL_ROUTE_TABLE`。
   - `crates/ha-server/src/cli_client.rs` 使用 200+ 行过程式 `match cmd` / `match sub` 手写拼接 HTTP URL 与 payload。
   - `docs/ui/api/client.js` 除 3 张表外仍残留 `getChatHistory`、`getTasks`、`resolveStartupGate`、`updateSystemPowerMode` 手写绕表方法。
3. **收敛动作**：
   - 升级 `HTTP_PROTOCOL_ROUTE_TABLE` 的路由行构造能力以原生支持窄端口 `ApprovalInboxQueryHandle` 状态绑定（严格保持 `get_approvals_inbox` 不接收宽 `AppState`/`KernelRuntime` 的架构门禁），删除表外 `approval_inbox_router` `.merge()`，并在 `tests/release/arch-gates.test.mjs` 新增门禁：禁止 `ha-server/src/lib.rs` 在表遍历循环外出现任何 `.route("/api/...")`。
   - 将 `crates/ha-server/src/cli_client.rs` 重构为 `CLI_CLIENT_ROUTE_TABLE` 查表派发 + 共享 HTTP 请求执行器。
   - 将 `docs/ui/api/client.js` 中上述可表化手写 REST 方法全部收编入声明式路由表（仅保留 EventSource 流与纯 URL 拼接辅助函数）。

### Batch 3：状态对象唯一表、`ha-store` 共享原子存储算子与声明式 FSM 表（P0-2 + P1-5）

1. **唯一 Owner**：`crates/ha-config/src/ontology_table.rs`、`crates/ha-store`、`crates/ha-operators/src/fsm/task_fsm_op.rs`、`crates/ha-runtime/src/design.rs`。
2. **现状病灶**：
   - `ONTOLOGY_OBJECTS_TABLE` 仅登记 12 项且存在路径失配（如 `inbox.jsonl` vs `agent-inbox.json`、`projects.json` vs `workspaces.json`），遗漏 `cluster-state.json`、`node.json`、`patrol-jobs.json`、`inference-pause.json`、`power-mode.json`、`safety-guard.json`、`security/machine-vault.json`、`qqbot/state/*.json` 等真实持久化对象。
   - 各模块重复手写临时文件落盘且未统一清理异常残留，导致 `~/.humanagent` 出现 `.tmp-<uuid>` 孤儿文件；`bugs.rs:17` 使用进程级 `OnceLock<Mutex<()>>` 旁路锁。
   - `task_fsm_op.rs:166-214` 使用 50 行过程式 `match (state, op)` 拼装拒绝原因；`design.rs:582-648` 绕开折叠表手写 `match e.kind.as_str()` 扫描 `journal.jsonl`。
3. **收敛动作**：
   - 扩编并校准 `ONTOLOGY_OBJECTS_TABLE` 覆盖 `~/.humanagent` 全部权威持久化状态对象，重新同步 `.tables/objects.md` 并增加门禁校验。
   - 在 `crates/ha-store` 新增共享原子文件读写与 `(u64, u128)` 文件戳缓存算子（写盘同目录自动清理过期 `.tmp-*` 孤儿），替换 `bugs.rs`、`inbox.rs`、`pause_control.rs`、`patrol_jobs.rs`、`patrol_pool.rs` 中的重复原子写样板，并将 `bugs.rs` 的 `auto_dispatch_state_lock` 收归 `KernelRuntime` 实例字段。
   - 将 `task_fsm_op.rs` 的拒绝文案提取为静态 `TASK_DENY_REASON_TABLE`；将 `design.rs` 的日志扫描折叠收敛为静态函数指针表 `DESIGN_JOURNAL_REDUCER_TABLE`。

### Batch 4：前后端唯一状态元数据真源、Provider 路由共享与前端唯一 Store/SSE 表（P1-3 + P2-6 + P3-7）

1. **唯一 Owner**：`crates/ha-operators/src/status_projection_op.rs`、`crates/ha-server/src/routes/system.rs`、`crates/ha-runtime/src/provider_router.rs`、`docs/ui/state/store.js`、`docs/ui/operators/runtime-sync.js`。
2. **现状病灶**：
   - `ha-server/src/routes/system.rs:230-285` 手写 JSON 字面量返回状态 Schema，与 `docs/ui/operators/op-table.js` 发生漂移（`created.queued` 一处为 `true`、一处为 `false`）。
   - `provider_router.rs` 中 `resolve_live_intake_endpoint_with_meta` 与 `resolve_live_endpoint_with_meta_for_task` 重复实现 `http` / `codex-oauth` / `agy` 传输分支。
   - `docs/ui/state/store.js` 之外在 `app.js:70-75` 隐式 `Object.assign(state, ...)` 注入 15 个字段，`MAIN_TAB_PANELS` 在 `store.js` 与 `inspector-panels.js` 重复定义，`runtime-sync.js` 使用长链 `if (deltaAction === ...)` 分发 SSE 增量。
3. **收敛动作**：
   - 在 `crates/ha-operators/src/status_projection_op.rs` 定义唯一权威的 5 张实体状态元数据表（`TASK` / `BUG` / `TICKET` / `DESIGN` / `MEMORY`），删除 `system.rs` 手写 JSON 字面量改为直接从 `ha-operators` 表序列化输出（修正 `created.queued = false`），并在 `tests/release/` 建立 Rust 真源表与 `docs/ui/operators/op-table.js` 的逐字段 1:1 零漂移硬门禁。
   - 在 `crates/ha-runtime/src/provider_router.rs` 建立 `PROVIDER_TRANSPORT_TABLE` 与统一端点装配算子，消融双份重复解析分支。
   - 在 `docs/ui/state/store.js` 建立唯一 `UI_STORE_SCHEMA_TABLE` 统一派生全部初始状态字段（删除 `app.js` 的隐式 `Object.assign` 扩字段，统一导出唯一 `MAIN_TAB_PANELS`），并将 `docs/ui/operators/runtime-sync.js` 的 SSE 增量动作与直连事件处理收敛为 `SSE_DELTA_HANDLER_TABLE` 与 `SSE_SPECIAL_KIND_TABLE`。

## 复盘与计划修正日志

- **2026-12-11 (Batch 0 初始化)**: 完成全仓只读审计并落盘 4 批次 SESE 全局表化收敛计划。确认存在活跃外部 worktree `refactor/table-safety-watchdog-lineage-b7` 修改 `escalation_op.rs` / `stall_watchdog_op.rs` / `review_gate.rs` / `anomaly_repair.rs` 等文件，为严守 `AGENTS.md` Worktree 隔离规范、避免跨任务合并冲突，将本计划 4 个批次精确锁定在互不干扰的唯一真源模块边界（`op_contract_table` / `resource_op` / `lib.rs` / `cli_client` / `ontology_table` / `ha-store` / `status_projection_op` / `system.rs` / `provider_router` / `docs/ui`）。
