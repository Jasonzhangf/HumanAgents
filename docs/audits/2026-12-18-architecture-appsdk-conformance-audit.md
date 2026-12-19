# HumanAgent 架构与 AppSDK 符合度审计（2026-12-18）

- 审计时间：2026-12-18，本地工作树 `/Volumes/extension/code/humanagent`
- 审计基准：`main@4c5227305`（审计开始时为 `9eb033549`，期间主线前进 1 个提交，未改动本次审计涉及文件）
- 审计性质：**只读审计**，未运行生产实例、未改实现、未提交
- 范围：`crates/ha-*`、`docs/ui/`、`scripts/`、`.appsdk/`、`.github/workflows/`、仓库工作区与 Git 状态
- 复现命令：

```bash
appsdk verify .
python3 ~/.agents/skills/table-driven-architecture/scripts/table_tool.py \
  audit --root . --live --check-code --strict
```

## 0. 结论摘要

主干结构健康：

- crate 依赖单向无环：`ha-types → ha-config → ha-store → ha-operators → ha-runtime → ha-server`。
- `bugs.jsonl` / `tickets.jsonl` 唯一 owner，受 `build.rs` 编译门 G4 保护。
- `appsdk-table-engine` 单 rev 固定（`ae45194c`），`appsdk verify .` 返回 `status: ok`（requirements_version 35）。
- `#[compile_chips(typed)]` 已覆盖 35 个文件 109 处，无未类型化用法，无 `CompositeChip<()>` 空冷槽。
- `/api/op` 经 `pipeline_runtime::catalog::checked` 在编译期绑定 `ha_ontology()`。

同时存在 4 类明确缺口：

| 级别 | 问题 | 量化 |
|---|---|---|
| P0 | 严格表审计不通过，且未接入 CI | 32 errors / 477 warnings |
| P0 | 开发仓库被运行期产物污染，worktree 规则失守 | `memory/` 180 文件入库；6 个 worktree 在 `repo/.worktrees/`（152 GB） |
| P1 | 纯算子层 `ha-operators` 生产路径存在磁盘/进程 IO | 12 个文件 |
| P1 | 前端保留后端状态表副本，含回落兜底与字符串判别 | `TASK_STATUS_META` 205 行 + 5 张本地表；1 处正则后缀判别 |
| P1 | 静默吞错 `let _ =` 面广，编译门覆盖窄且可绕过 | 4 crate `src` 约 549 处；G2 漏 `static`；G6 未覆盖 server/operators |

---

## 1. 不符合项目架构的部分

### A1（P0）仓库与工作区边界

**规则**：开发仓库只承载源码、文档和测试；`~/.humanagent` 是项目 runtime 唯一 root，禁止在 project workspace 持久化 session、journal、checkpoint、index、artifact、memory、user profile 或 runtime lock。新 worktree 唯一落盘根为 `/Volumes/extension/worktrees/humanagent/`。

**证据**：

1. `git ls-files memory | wc -l` = 180，其中包含 `memory/.write.lock`、`memory/migration.json`、`memory/plan.jsonl`、`memory/index.md`、`memory/L2/*`；当前 `git status` 显示 11 个 `memory/` 文件处于修改态。
2. `git worktree list` 显示 6 个 worktree 位于仓库内 `.worktrees/`（152 GB）：
   - `appsdk-0119-wave0-ontology`、`bug0018-rewire-20261215`（29 处改动）、`bug0103-0178`（11 处）、`bug0117-submask`（24 处）、`bug0123-final-merge`（41 处）、`wave0-appsdk-sese`（1 处）。
3. 仓库根残留未跟踪项：`.ha-scratch/`（9.9 GB，未被 `.gitignore` 忽略）、`.merge-probe/`、`stage-b.launch`、`stage-c.launch`、`gate-table-audit.log`、`gate-table-audit.exit`。
4. `gate-table-audit.log`（12-10）宣称 `0 errors, 6 warnings`，与当前实测不符；其引用的 `.tables/` 目录在当前检出已不存在。

**影响**：违反 AGENTS 运行根与 worktree 硬约束；大量磁盘占用与过期审计结论并存，后续修复容易拿旧日志当通过依据。

### A2（P0）表驱动治理不达标

`table_tool.py audit --root . --live --check-code --strict` 实测 **32 errors / 477 warnings**。

**32 errors**：

- `TABLE_PARSE_ERROR`（25）
  - 非标准 `@table` 类型 18 条：`runtime` 14、`policies` 3、`projection` 1（工具只认 objects/relations/transitions/decisions/protocols/events/permissions/resources/config 9 类）。
    - `subjects/s11_graph_semantic_plan.rs:45`、`s11_runtime_projection_plan.rs:58,78`、`s3_cluster_ticket_sync.rs:63`、`s4_archive_dag_settlement.rs:65,96,125`、`s5_close_turn_execution_plan.rs:40`、`s5_stream_step_adjudicator.rs:42`、`s5_terminal_review_plan.rs:61`、`s5_turn_context_plan.rs:80`、`s7_stall_deadlock_plan.rs:41`、`s7_usage_telemetry_plan.rs:53`、`s8_memory_approval_plan.rs:49`；`project_center_op.rs:2714,2759`、`s8_design_lifecycle.rs:975`；`s8_design_lifecycle.rs:730`。
  - `@table:decisions` 解析出 0 行 6 条：注解与声明之间夹了注释行，或表本身不是行结构。
    - `context_op.rs:872`、`review_op.rs:887`、`retry_op.rs:51`、`subjects/s5_tool_sandbox.rs:342`、`subjects/s3_cluster_ticket_sync.rs:77`、`stream_fold_op.rs:670`。
  - `@table:fsm` 挂在 `pub static` 决策表上且不是迁移表：`subjects/s8_design_lifecycle.rs:839`。
- `DUPLICATE_TABLE_KEY`（7）
  - `escalation_op.rs:17` 与 `pi_cli_op.rs:21-27` 的 `@table:protocols` 行无法抽出 `WireKey`，全部退化为同一键 `protocols:route:internal:`。

**477 warnings**：

- `UNPROTECTED_ROUTE_OP`（459，涉及 330 个唯一 route wire）：`ARCHITECTURAL_PERMISSION_LAW_TABLE`（`crates/ha-config/src/op_contract_table.rs:930`）只有 5 条法条，不含 Actor×Channel×Target 路由矩阵；真实准入在 `OPERATION_CONTRACT_TABLE.guard` 字符串列（如 `human_ui_only`、`acp_jsonrpc_contract_gate`）。主要来源：`op_contract_table.rs` 111、`routes/resource_op.rs` 111、`dispatch/mod.rs` 75、`ha-server/src/lib.rs` 60、`qqbot_op.rs` 24。
- `WILD_STATE_WRITE`（15）：全部在 `crates/ha-store/src/snapshot.rs`（527、552、658、662、663、675、695、710、757、830、843、864、875、967、1487）。Journal fold 直接给 `s.status` 赋值，与 operators 的迁移表/有效状态表形成两处派生。
- `DANGLING_DECISION_OP`（3）：`crates/ha-operators/src/fsm/task_fsm_op.rs:1295/1303/1311` 的 `Task.ClearPendingAndDrop`、`Task.CoalesceOrWake`、`Task.WakeNow` 不在 Task Transitions 表中。

**影响**：`docs/architecture/global-table-convergence-plan.md` 的“严格表审计零错误”出口未达成；工具无法校验权限矩阵与部分决策表，阶段四“消融与验收”实际未收口。

### A3（P1）纯算子层 `ha-operators` 混入 IO

`AGENTS.md` 将 `context_op`、`tool_ops/` 等划为 `ha-operators` 纯算子层，但生产路径存在 12 个文件的内核 IO：

| 文件 | 位置 | 行为 |
|---|---|---|
| `review_op.rs` | 446-486 `probe_review_report_file` | `std::fs::read_to_string` 读审查报告；被 `runtime/subjects/s4_execution.rs:475`、`review_gate.rs:617,769`、`cluster/sync.rs:52` 调用 |
| `context_op.rs` | 737, 791, 1112, 1187, 1202, 1212 | metadata/读技能与配置目录 |
| `subjects/s5_tool_sandbox.rs` | 484 | `std::fs::canonicalize(workspace_root)` |
| `tool_ops/mod.rs` | 278, 295, 454, 463 | 启动 `/bin/kill`、`/bin/ps`、`sandbox-exec`、`/bin/bash` |
| `tool_ops/readonly_plan.rs` | 493 | 执行 `git` |
| `vault_op.rs` | 54, 63, 67 | 读写 vault 文件 |
| `model_sample_op.rs` | 128-212 | 写样本文件 |
| `error_sample_op.rs` | 97, 125 | 写/读样本 |
| `dispatch_log_op.rs` | 54, 68 | 读 dispatch 日志目录 |
| `chrome_cdp_op.rs` | 525 | 写文件 |
| `zterm_bridge_op.rs` | 177 | 读文件 |
| `code_intel/mod.rs`、`wasm_chips/runtime.rs:145` | — | 文件系统/加载模块 |

**影响**：“纯算子 / 零 IO 芯片”边界名存实亡；交付验收链路（“唯一零 IO 交付验收算子”）依赖会读盘的 probe，事实采集与裁决未彻底分离。

### A4（P1）前端保留后端状态表副本与兜底

1. 后端已通过 `/api/system/ui-schema` 下发 `taskStatuses/bugStatuses/ticketStatuses/designStatuses/memoryStatuses/roleVisibility`（`crates/ha-operators/src/status_projection_op.rs:1286`）。
2. `docs/ui/operators/op-table.js` 仍内置本地表：`TASK_STATUS_META`（205 行）、`BUG_STATUS_META`、`TICKET_STATUS_META`、`DESIGN_STATUS_META`、`MEMORY_STATUS_META`、`ROLE_VISIBILITY_META`，并以 `liveSchemaTables.taskStatuses[st] || TASK_STATUS_META[st] || null`（同文件 459/464/469/599-604/661/748 行）回落。
3. `docs/ui/operators/status-selector.js:47`：`/:memory$/i.test(String(t.agentKey || ''))`，用字符后缀判定后台任务；后端已有 typed `taskCategory`。

**影响**：违反“单一规则真源”“严禁前端选择器兜底”“严禁魔法字符串控制流”，正是阶段四待删的“UI 合法性副本”。

### A5（P1）静默吞错分布与直接写盘

- 四个 crate `src` 内 `let _ =` 约 549 处（含测试与注释）；`ha-runtime/build.rs` G6 仅拦 `cas_task_transition(`、`reopen_bug(`、`record_task_input(`、`enqueue_task_turn(` 与 `store.append(`。
- 具有权威写语义的代表位置：
  - `crates/ha-runtime/src/projection.rs:1130`：`append_chat` 丢弃 `append_chat_with_delivery_id` 结果。
  - `projection.rs:1546`：`set_task_archived(tid, true)`。
  - `escalation/escalate_flow.rs:348, 365`：审批通知 `send_agent_comm` 结果丢失。
  - `dispatch/task/create.rs:316`、`dispatch/task/mutate.rs:451`：`clear_project_internal_subrole_pauses`。
  - `storage.rs:131`：`run_daily_backup_for_date`。
  - `ha-server` 无 G6 门：`routes/resource_op.rs:661, 717, 772, 903, 1083, 1095`。
- `ha-runtime` 另有 38 处 `std::fs::write/remove*` 直接落盘（如 `patrol_jobs.rs:201`、`qqbot.rs:157`、`turn_loop/context.rs:51`），绕过 `ha-store` 文档锁与原子写。

### A6（P1）编译门绕过面与 CI 缺口

1. `build.rs` G2 只匹配 `const X_TABLE`，`ha-server` 有 4 个 `pub static …_TABLE` 绕过白名单：`acp.rs:292`（ACP_METHOD_TABLE）、`lib.rs:67`（HTTP_PROTOCOL_ROUTE_TABLE）、`cli_client.rs:554`（CLI_BUG_OP_ROUTE_TABLE）、`cli_client.rs:798`（CLI_CLIENT_COMMAND_TABLE）。其中 `CLI_BUG_OP_ROUTE_TABLE` 行内带 `default_status: Some("closed")`、`explicit_discard` 等默认裁决字段。
2. G1 仅匹配 `_TABLE.iter().find(`、`find_map(`、`any(` 三种字面量，跨行重构即可规避。
3. `scripts/run-ci.mjs` 与 `.github/workflows/ci.yml` 未调用 `table_tool.py audit`；`scripts/chip-freeze-gate.mjs` 只有 fixture 测试（`tests/release/chip-freeze-gate.test.mjs`），无 CI 步骤。

---

## 2. 值得升级到 AppSDK 的部分

按性价比排序，均对应上文具体缺口。

### U1 清零表审计错误并接入 CI（对应 A2/A6）

- 将 18 个非标准 `@table` 类型迁到标准 9 类（多数应落 `decisions` / `config` / `protocols`），或删除不再承载裁决语义的注解。
- 将夹在注解与声明之间的注释移到注解上方，保证 `@table:decisions` 紧邻 `pub const`。
- `DesignRoundLoop` 决策表从 `@table:fsm` 改为 `@table:decisions`。
- `protocols` 表按 `Direction/Protocol/WireKey/Canonical/TargetOp` 结构声明（或工具认可的 kv 形式），消除 7 条空键碰撞。
- 在 `scripts/run-ci.mjs` 增加 `tableAudit` flag 与 `python3 … table_tool.py audit --root . --live --check-code --strict` 步骤（与 `appsdkVerify` 并列），并纳入 `--full` 计划；删除仓库根过期日志。
- 验收：严格审计 `0 errors / 0 warnings`（或所有 warning 有登记豁免），CI 受影响模式自动触发。

### U2 用正式 Permissions 表建模路由/工具权限矩阵（对应 A2）

- 现状：权限只是 `OPERATION_CONTRACT_TABLE.guard` 的字符串标签，`ARCHITECTURAL_PERMISSION_LAW_TABLE` 仅 5 行；审计无法验证 330 个 route wire。
- 目标：建立 `Actor × Channel × Target → Effect` 的声明式 Permissions 表（含 `human_ui_only`、`acp_jsonrpc_contract_gate`、`cluster_ota_only` 等通道语义），由 `appsdk_table_engine::authorize` 求值；`/api/op` 与 ACP/HTTP 路由统一消费，服务端不再用字符串 guard 名做第二套解释。
- 收益：消除 459 条 `UNPROTECTED_ROUTE_OP`，把权限从“路由标签”升级为 AppSDK 可审计、可单测的规则表。
- 验收：`authorize` 单测覆盖允许/拒绝/未知路由；route 审计 warning 清零；现有 HTTP/ACP/QQBot 准入回归通过。

### U3 统一 Task 状态派生并补齐缺失的决策项（对应 A2 的 15 + 3）

- `ha-store/src/snapshot.rs` 的 `reduce_*` 是 Journal fold，可保留为唯一“已发生事实”投影，但其中 15 处 `s.status = TaskStatus::…` 的“阶段→状态”推导应与 `status_projection_op.rs` 的 `EFFECTIVE_TASK_STATUS_TABLE` 同源：把这部分纯映射下沉到 `ha-types` 共享纯模块（`ha-store` 不依赖 `ha-operators`），成为单张表。
- 在 Task Transitions / Decisions 中补登 `ClearPendingAndDrop`、`CoalesceOrWake`、`WakeNow`（`task_fsm_op.rs:1295/1303/1311`）。
- 验收：`snapshot.rs` 不再出现裸状态赋值；`DANGLING_DECISION_OP` 归零；fold 等价性用例通过。

### U4 把 IO 挤出 `ha-operators`（对应 A3）

- `probe_review_report_file` / `validate_review_report_file` 改为运行时侧采集 `ReviewReportFileFact` 后传入；`adjudicate_engineering_delivery_acceptance` 保持零 IO。
- `context_op` 的浏览器/技能探测、`s5_tool_sandbox` 的 `canonicalize` 改由调用方传入事实。
- 对本质是 effector 的模块（`tool_ops` 子进程、`wasm_chips` 载入、`code_intel` 索引、`vault_op`/样本读写）：
  - 方案 A：IO 上移到 `ha-runtime` 薄壳，`ha-operators` 只保留纯计算；
  - 方案 B：在 `module-map.md` / `AGENTS.md` 明确划分“纯芯片域”和“效应器域”，并给 `build.rs` 增加目录级零 IO 门禁，只允许效应器域出现 `std::fs/std::process`。
- 验收：`ha-operators/src/subjects`、`fsm`、`*_op` 中声明为纯芯片的目录无 `std::fs/std::process`；效应器域有清单与门禁。

### U5 UI 状态元数据单一来源（对应 A4）

- 删除 `docs/ui/operators/op-table.js` 的本地 `*_STATUS_META` 与 `||` 回落，仅消费 `/api/system/ui-schema`；未水合前显式进入“加载中”，不伪造终态。
- `status-selector.js` 的 `/:memory$/i` 改用后端 typed `taskCategory`。
- 验收：`tests/ui/*` 与 `pnpm run test:ui:syntax` 通过；本地重复表计数为 0；`rg "/:memory\$/" docs/ui` 无命中。

### U6 收紧编译门并补齐 server/operators 静默吞错（对应 A5/A6）

- G2 同时识别 `static`、`LazyLock<…_TABLE>`、`OnceLock<…_TABLE>`；把 `ha-server` 的 4 张 static 表显式登记或迁到 `ha-operators`；`CLI_BUG_OP_ROUTE_TABLE.default_status` 改为显式参数而非表内默认裁决。
- G1 先做空白归一化再匹配，防止跨行绕过；或改用 token 级检查。
- 为 `ha-server`、`ha-operators` 增加 G6 等价门；把 A5 列出的权威写路径纳入清单。
- 验收：编译门负向用例（`tests/compile_gate_contract.rs` 风格）覆盖 `static`/跨行/新库。

### U7 接入芯片冻结门（对应 A6）

- 将 `scripts/chip-freeze-gate.mjs` 接入 `run-ci.mjs`（基于变更文件 + commit message 的同一规则：芯片变更需同提交测试、Bug 引用、根因层）。
- 验收：CI 受保护分支对违规样例失败。

### U8 评估统一使用 Table Engine v1 的 FSM 入口（可选）

- 现状：`appsdk_table_engine::decide` 约 70 处、`find_rule` 434 处；`transition` / `execute` / `TableFsmSpec` 为 0 次调用。
- 若这些是 v1 正式状态机 API，可将 `fsm/*_op.rs` 中的手写迁移 match 逐步迁移到 `TableFsmSpec`/`transition`，减少手写分支并自动获得迁移完整性校验；迁移前先核对 v1 API 能力，不双轨求值。
- 验收：对象迁移表通过 `transition` 求值，现有 FSM 套件通过。

---

## 3. 建议修复顺序

| 批次 | 内容 | 退出条件 |
|---|---|---|
| 批次 0（清理与可观测） | A1 工作区清理 + U1 审计入 CI + U7 芯片门接入 | 严格审计有 CI 结果；`.worktrees` 迁出到 `/Volumes/extension/worktrees/humanagent/` 或按 SESE 核销；`memory/` 去跟踪；根目录残留清理 |
| 批次 1（表规范化） | U1 的 32 个错误清零 + U3 状态派生统一 + 缺失决策项补登 | 严格审计 `0 errors`；`WILD_STATE_WRITE`/`DANGLING_DECISION_OP` 清零 |
| 批次 2（权限与边界） | U2 Permissions 表 + U6 编译门收紧 | `UNPROTECTED_ROUTE_OP` 清零；编译门负向用例通过 |
| 批次 3（分层收口） | U4 IO 出算子层 + U5 UI 单一真源 | 纯芯片目录零 IO；UI 本地状态表删除 |
| 批次 4（可选） | U8 FSM API 收敛 | 视 API 核对结果决定 |

每批变更须按项目规则在独占 worktree 完成、带 focused tests 与独立审查，重大项目集成前留真实前端证据。

---

## 4. 符合项记录（避免误判）

- 编译门已存在并生效：`ha-runtime`（G1/G2/G4/G6）、`ha-operators`（G1/G3）、`ha-server`（G1/G2/G4/G5）、`ha-config`（Prompt/操作契约校验）。
- `bugs.jsonl` / `tickets.jsonl` 源码中仅 `bugs.rs` / `tickets.rs` 持有路径，`storage.rs` 仅作备份清单。
- `ha-server` 依赖中无 `ha-store`（G5 双重检查 Cargo.toml 与源码）。
- 已用 `#[compile_chips(typed)]` 109 处，35 个文件，无 `compile_chips` 非 typed 用法。
- `appsdk_table_engine` Cargo 固定 rev 与 `Cargo.toml` `[workspace.dependencies]` 声明一致；`Cargo.lock` 来源一致。
- `retry_op.rs` 重试上限 `MAX_TRANSIENT_RETRIES = 10` 与指数退避存在。
---

## 5. 修复进展（2026-12-18 批次 0/1 起步）

- 已合并 main：`fix/arch-appsdk-audit-batch0`（提交 `2afdcd5ee`）与 `fix/arch-appsdk-audit-batch1`（提交 `ce1742f3b`）均已合入 `main` 并推送 `origin/main`；main 上并发在途改动通过 stash/pop 保留未提交。
- 已完成：
  - U1 表审计错误清零：`@table:runtime/policies/projection/fsm` 等非标准注解按真实语义改写为 `@table:decisions` 或移除（12 个单结构体策略常量不再是伪表），注解与声明之间的注释上移；`DELEGATED_CONTRACT_ERROR_MARKER_TABLE`、`REMOTE_TICKET_REPORT_RECOVERY_STATES` 改为行结构体表并补 focused 单测。严格审计 `32 errors → 0 errors`（477 warnings 未变）。
  - U1 CI 接入：`scripts/run-ci.mjs` 增加 `tableAudit` 步骤（`table_tool.py audit --live --check-code --strict`，缺工具显式 skip 并给出 `TABLE_TOOL_PATH` 提示），`gates` 受影响与 full linux 计划均执行。
  - U7 CI 接入：`scripts/run-ci.mjs` 增加 `chipFreezeGate` 步骤（`node scripts/chip-freeze-gate.mjs`）。
  - A1 部分清理：`.worktrees/` 下 6 个 worktree 已迁到 `/Volumes/extension/worktrees/humanagent/`（保留各自未提交改动）；删除过期 `gate-table-audit.log/.exit`、`stage-b/c.launch`、`.merge-probe/`、`scripts/__pycache__/`。
- 待办（受并发改动影响暂缓）：`memory/` 去跟踪并加入 `.gitignore`（main 工作树有未提交的 memory 改动，待其落定）；`.ha-scratch/`（9.9 GB）未删除、未忽略，待确认处置方式。
- 批次 1 已完成（提交 `ce1742f3b`）：
  - U3 状态派生统一：新增 `ha_types::task_journal_status`（`TASK_JOURNAL_STATUS_TABLE`，`@table:decisions object=TaskJournalStatus`）作为 journal 事件推导持久化 `TaskStatus` 的唯一决策表；`crates/ha-store/src/snapshot.rs` 的 15 处 `s.status = TaskStatus::X` 直写全部改为经该表求值，补 `ha-types` 表单测与 `ha-store` fold 单测。
  - DANGLING_DECISION_OP 补登：`POST_TURN_REQUEUE_POLICY_TABLE` 的 `object=Task` 改为独立 `object=PostTurnRequeue`，其 `PostTurnRequeueAction` 不再被误校验为 Task 操作。
- 批次 1 验收：严格审计 `0 errors`、`459 warnings`（全部为 `UNPROTECTED_ROUTE_OP`，归批次 2 U2）；`WILD_STATE_WRITE` 15→0、`DANGLING_DECISION_OP` 3→0；`ha-types` 3 passed、`ha-store` 4 passed；`cargo check --workspace --all-targets` 通过；`ha-runtime` 相关集成测试中仅 `dependency_acceptance_blackbox::boot_recovers_a_durable_rejection_...` 与 `turn_closure` 3 例失败，已在基线 `2afdcd5ee` 复现为既有失败，与本批无关。
- memory 体积核查：`~/.humanagent/memory` 实测 9.8 MB（`stream/` 9.2 MB，20 个 jsonl，共 9,608,241 B），最大 `proj-787818a8.jsonl` 4.25 MB（5907 行，均为 `memory.stream`、`approved=false` 的未批准候选，summary 文本约 2.04 MB）、`proj--Users-fanzhang-Document.jsonl` 3.16 MB（4106 行）、`proj-8fc7dfb8.jsonl` 519 KB、`proj-8c8b3584.jsonl` 511 KB、`global.jsonl` 340 KB、`pending.jsonl` 432 KB；另有 `~/.humanagent/debug/proj--Users-fanzhang-Document_memory.trace.jsonl` 15 MB 与 `~/.humanagent/backups/daily/*/memory/` 15 份共 79 MB；仓库内 `memory/` 1.4 MB（git 跟踪 180 文件，`plan.jsonl` 425 KB / 165 行，`knowledge.jsonl` 231 KB / 145 行，单行最大 6.3 KB）。主因是未批准 `memory.stream` 事件逐条带完整 summary 追加，以及 debug trace 与 daily 备份；`~/.humanagent/memory` 本体并不大。

- 批次 2 已完成并合入 main（提交 `b2fd97b41`，已推送 `origin/main`）：
  - U2 Permissions 表与路由保护：新增 `crates/ha-config/src/route_permission_table.rs` 的 `ROUTE_PERMISSION_MATRIX_TABLE`（`@table:permissions object=RoutePermissionMatrix`，154 行），覆盖 `http_api`（24 前缀）、`http_query`（15 前缀）、`kernel_tool`（28 前缀）、`http_gateway`（60 精确路径）、`acp_jsonrpc`（10 方法）、`zterm_envelope`（16 线协议）；同时为 56 条非 route 的 `@table:protocols` 补齐 `dir=` 标注（含 `ProviderProtocolWireSpec` 的 `dir=wire`），消除 `UNPROTECTED_ROUTE_OP` 误报。新增 ha-config、ha-server 覆盖测试，校验 HTTP UI op、resource query、gateway 路径、ACP 方法与 zterm 路由全部被权限矩阵覆盖且 guard 与 `HTTP_PROTOCOL_ROUTE_TABLE` / `ACP_OP_CONTRACT_TABLE` 一致。
  - U6 编译门收紧：三个 `build.rs` 的 G1 改为语句窗口 + 去空白归一化匹配 `_TABLE.iter().find/find_map/any(`（防跨行绕过）；`ha-runtime`/`ha-server` 的 G2 同时识别 `const`、`static`、`LazyLock<`、`OnceLock<`、`Lazy<` 形式的 `*_TABLE`，`ha-server` 将 4 张既有 static 表显式登记（`HTTP_PROTOCOL_ROUTE_TABLE`、`ACP_METHOD_TABLE`、`CLI_BUG_OP_ROUTE_TABLE`、`CLI_CLIENT_COMMAND_TABLE`）；新增 `ha-server` 与 `ha-operators` 的 G6 静默权威写门（禁止对 `stop_agent_cascade`/`qqbot_start_gateway`/`cas_task_transition`/`reopen_bug`/`record_task_input`/`enqueue_task_turn`/`store.append` 及 `append_jsonl_line(_with_mode)` 的 `let _ =`），并修复对应 5 处真实静默吞错（`resource_op.rs` 2 处、`main.rs` 1 处、`error_sample_op.rs` 1 处、`dispatch_log_op.rs` 1 处，改为显式传播或日志处理）。
  - 批次 2 验收：严格表审计 `0 errors / 0 warnings`（`UNPROTECTED_ROUTE_OP` 459→0）；`cargo check --workspace --all-targets` 通过；`ha-config` 路由权限测试 2 passed；`ha-server --lib permission_matrix` 2 passed；`ha-runtime --test compile_gate_contract` 6 passed（新增 static/跨行/LazyLock 与原 G6 负向用例）。chip-freeze-gate 通过（commit message 带 `BUG-ARCH-APPSDK-AUDIT-20261218 root-cause: operator` 并含测试文件）。
  - 仍留待后续批次：U2 的运行时消费（由 `appsdk_table_engine::authorize` 统一求值并在 `/api/op`、ACP/HTTP 路由接入，移除字符串 guard 双解释）；`CLI_BUG_OP_ROUTE_TABLE.default_status` 改显式参数；U4/U5/U8。

- 批次 3 已完成并合入 main（提交 `6eff379c0`，已推送 `origin/main`）：
  - U2 运行时消费：`route_permission_table.rs` 新增 `authorize_route_permission` / `authorize_route_permission_in`（调用 `appsdk_table_engine::authorize`，支持 `prefix.*` 点边界匹配、`effect=allow/deny` 裁决与 `TABLE_RULE_AMBIGUOUS` 冲突透传）；`/api/op` 与 `/api/query` 入口接入权限矩阵（拒绝返回 403），ACP `dispatch_acp_request` 接入（拒绝返回 JSON-RPC `-32001`）。
  - U6 收尾：`CLI_BUG_OP_ROUTE_TABLE` 移除 `default_status`/`explicit_discard` 表内裁决字段，改为 `bug_close_handler` / `bug_discard_handler` / `bug_resolve_handler` 显式参数调用；路由表只保留 subcommand/aliases/target_endpoint/handler。
  - 批次 3 验收：严格表审计 `0 errors / 0 warnings`；新增 `crates/ha-config/tests/route_permission_contract.rs` 3 passed（允许/拒绝/未知/显式 deny/歧义冲突）；`ha-config --lib` 22 passed；`ha-server --lib` 10 passed（含 HTTP/ACP 端到端回归）；`ha-server --test bug_regression_blackbox` 21 passed；`cargo check --workspace --all-targets` 通过。合并前已将分支 rebase 到最新 main（含并发 UI 提交 `33cebdfad`）并复跑上述验证。
  - 仍留待后续批次：HTTP gateway 路由与 zterm envelope 的入口级矩阵消费（当前由覆盖测试保证矩阵与路由表一致，HTTP 路由由各端点自带 gate 拦截）；U4/U5/U8。

- 批次 4 已完成并合入 main（提交 `a8803f511`，已推送 `origin/main`）：
  - U4 评审报告 IO 外移：`probe_review_report_file` / `validate_review_report_file` 从 `ha-operators::review_op` 移到 `ha-runtime::review_gate`；`ha-operators` 只保留零 IO 的 `ReviewReportFileFact` 与纯验收门，调用方先采集事实再传入。
  - U4 沙箱 canonicalize 外移：删除 `subjects/s5_tool_sandbox.rs` 的 `ToolSandboxContext::from_runtime` 内部 `std::fs::canonicalize`，改由 `tool_ops/mod.rs`、`pi_backend/checkpoint_rpc.rs` 等调用方计算 canonical 路径后经 `from_runtime_with_canonical_repo` 显式传入。
  - U4 纯芯片域门禁：`ha-operators/build.rs` 新增 G7，禁止 `subjects/`、`fsm/` 生产代码出现 `std::fs::`/`tokio::fs::`/`std::process::`/`Command::new(`；新增 `docs/architecture/pure-chip-effector-domains.md` 明确纯芯片域与效应器域清单；`compile_gate_contract.rs` 增加 G7 负向/正向用例（含 `#[cfg(test)]` 与 `tool_ops/` 效应器放行）。
  - 批次 4 验收：严格表审计 `0 errors / 0 warnings`；`compile_gate_contract` 7 passed；`ha-operators --lib review_op` 8 passed、`s5_tool_sandbox` 5 passed；`ha-runtime --lib` 10 passed；`cargo check --workspace --all-targets` 通过。
  - 关于 `zterm_envelope` 权限通道：zterm 不是终端权限项，而是现有跨设备/跨节点远程信封传输层（`crates/ha-runtime/src/zterm_bridge.rs` + `ha_operators::zterm_bridge_op::ZTERM_TOPIC_ROUTE_TABLE`），承载集群 envelope、ticket dispatch/report、qqbot、provider error、workspace sync、comm、HTTP/SSE 隧道等 16 个 topic；`ROUTE_PERMISSION_MATRIX_TABLE` 只是把这些既有线协议主题按 `cluster_peer × zterm_envelope` 纳入同一权限表，无新增子域。
  - 仍留待后续：`context_op` 浏览器/技能探测改事实注入（当前按效应器域清单保留）；U5 UI 状态元数据单一来源；U8 FSM 入口评估。

- 批次 5 已完成并合入 main（提交 `1903df9f6`，已推送 `origin/main`，rebase 于并发提交 `c9369deba` 之上）：
  - U5 前端零本地副本：`docs/ui/operators/op-table.js` 删除 `TASK/BUG/TICKET/DESIGN/MEMORY_STATUS_META` 与 `ROLE_VISIBILITY_META` 的字面量表（约 400 行），导出对象保持空壳并在 `hydrateUiSchemaFromBackend` 中原地填充；同时移除这 6 处前端 `@table` 注解（权威行保留在 `ha_operators::status_projection_op::*_UI_STATUS_META_TABLE` 与 `fsm::lookup_scope_visibility`）。
  - U5 显式加载态：`resolveStatusMeta` 在未 hydrate 时返回 `{ loading: true, terminalLabel: '状态加载中…' }`，不再伪造终态；`lookupRoleVisibilityMeta` 未 hydrate 时返回 fail-closed 的 `UNRESOLVED_ROLE_VISIBILITY`（全 false + 明确 `crossProjectCoordPolicy: unresolved_backend_schema_not_hydrated`），不再冒充 `implicit`。
  - U5 失败可见与启动门：`app.js` 把 `runtimeSync.start()` 串到 `GET /api/system/ui-schema` 之后；顶部徽标显示「状态表加载中…」或「状态表未加载 + 具体错误」，同时 `state.uiSchemaLoadError` 记录失败原因（无静默兜底）。
  - U5 类型化 memory 任务：`isMemoryBackgroundTask` 只读后端 `taskCategory`（`memory_audit`/`system_diagnostic`），删除 `/:memory$/i` 的 `agentKey` 后缀启发式。
  - U5 漂移门：`ha-server` 导出 `ui_schema_value`，`tests/fixtures/ui-schema.json` 由新增 `crates/ha-server/tests/ui_schema_fixture.rs` 与后端投影逐字段比对（`HA_UPDATE_UI_SCHEMA_FIXTURE=1` 才允许重写）；前端测试统一通过 `tests/ui/hydrate-ui-schema.mjs` 使用该 fixture，不再依赖本地默认值。
  - 批次 5 验收：严格表审计 `0 errors / 0 warnings`；`pnpm run test:gates` 19 passed；`pnpm run test:ui:behavior` 39 passed；`pnpm run test:ui:syntax` 通过；`ha-server --test ui_schema_fixture` 1 passed；`ha-operators --lib status_projection` 7 passed；`cargo check --workspace --all-targets` 通过。
  - 仍留待后续：U8 FSM 入口评估（`context_op` 探测改事实注入已列入效应器域清单，暂保留）；`U1/U7` 中列出的其余待办。

- 批次 6（U8 FSM 求值入口）已完成并合入 main（提交 `ea31f9faf`，已推送 `origin/main`）：
  - 能力核对结论：`appsdk_table_engine::{transition,execute,TableFsmSpec}` 与项目现用的 `pipeline_runtime::ontology::Transitions` 是同一语义的两个入口；Ontology 在**绑定期**建立 `(state, action)` 唯一索引（重复边直接绑定失败），强于 `transition()` 的运行期线性扫描，且 `TableFsmSpec` 与 Ontology 表不共享声明。
  - 现状实测：生产代码 `TableFsmSpec`/`transition`/`execute` 为 0 处；Ontology 迁移表 `ha_ontology()` 26 处、`ontology_enabled_operations`/`ontology_evaluate_transition` 24 处引用，覆盖 circuit/task/ticket/turn/design/bug 等对象；上述三个 API 只出现在 `crates/ha-operators/tests/table_binding.rs`（引擎绑定兼容性消费方）。
  - 决策与落盘：新增 `docs/architecture/fsm-evaluation-authority.md`，明确生产 FSM 唯一声明与求值入口为 Ontology `Transitions`（经 `fsm::table_engine` 薄封装），决策表求值继续走 `appsdk_table_engine::{decide,find_rule,authorize}`，并规定未来若要采用 `TableFsmSpec` 必须一次性整体迁移、禁止并存。
  - 门禁：`ha-operators/build.rs` 新增 **G8**，拒绝生产 `src/` 出现 `TableFsmSpec`/`TableFsmDriver`/`appsdk_table_engine::{transition,execute}`（集成测试不在扫描范围，`tests/table_binding.rs` 继续验证引擎绑定可用）；`compile_gate_contract.rs` 增加 G8 正负用例。
  - 文档对齐：`crates/ha-config/skills/fsm-operator-architecture/SKILL.md` 原先要求「投影与执行用同一个 `TableFsmSpec`」，与现网 Ontology 单一入口冲突，已改为指向本决策文档并说明 G8。
  - 批次 6 验收：严格表审计 `0 errors / 0 warnings`；`compile_gate_contract` 8 passed；`ha-operators --lib fsm` 96 passed；`ha-operators --test table_binding` 3 passed；`cargo check --workspace --all-targets` 通过。
- 审计清单状态：U1（表规范化与 CI 接入）、U2（权限矩阵与运行时消费）、U3（状态派生统一）、U4（IO 出算子层 + 纯芯片域门禁）、U5（UI 单一真源 + 漂移门）、U6（编译门 G1/G2/G6/G7 收紧）、U7（芯片冻结门接入）、U8（FSM 求值入口定权 + G8）均已完成并推送。剩余未处理事项均为并发方所有或用户明确排除：`memory/` 去跟踪（用户明确不归本线处理）、`.ha-scratch/`（9.9 GB，属用户工作区）、`.worktrees` 存量按其 owner 生命周期收口。
