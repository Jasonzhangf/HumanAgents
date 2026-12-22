# 历史兼容与 Legacy 分支清理审计（批次 B，2026-12-22）

- 工作树：`/Volumes/extension/worktrees/humanagent/legacy-compat-cleanup-20261222`
- 分支：`refactor/legacy-compat-cleanup-20261222`
- 基准：`git fetch origin` 后从 `origin/main` 建树（初基 `a4d5598a3`）；审计后 rebase 到最新 `origin/main == cbad15234`（主线新增冗余哈希移除提交，未触及本批次审计的兼容符号；`task.rs` 仅变更 `WorkspaceFileFingerprint` 指纹结构，`LegacySuccess` 位置未变）。
- 审计性质：先逐项核实生产路径生产者/消费者，确已无用才物理删除；本轮证据表明下列各项目标均仍有现行调用方或真实持久化兼容依据，故**全部保留**，逐项记录判定与原因。未改动芯片/规则表/接线文件。

## 0. 结论摘要

| # | 目标 | 判定 | 一句话原因 |
|---|---|---|---|
| 1a | `inbox.claim` | 保留 | 模型侧兼容别名，仍被授权白名单与门禁测试固定；内部自动认领走 FSM 直连，不依赖该端点 |
| 1b | `inbox.complete` | 保留 | 同上；内部收口走 `complete_inbox_items_claimed_by` FSM 直连 |
| 1c | `session.list` | 保留 | 只读别名 `swarm.list(includeHistory=true)`；TechMaster 静态 prompt/hot-override skill 与白盒测试仍引用 |
| 1d | `ticket.list` | 保留 | 只读别名 `swarm.list(includeTickets=true)`；契约/展示表/技能文本仍引用 |
| 1e | `task.handoff` | 保留（生产必需） | owner CAS 交接；被 steer 收口交接、生命周期事件判定、快照 reducer、FSM 转移与多份 blackbox 消费；build.rs 角色门禁将其列为 Worker 禁用编排命令 |
| 1f | `task.resume` | 保留（生产必需） | 生命周期恢复入口；HTTP 路由、重启自检通知与回归测试依赖 |
| 1g | `task.update` | 保留（生产必需） | S4 任务变更芯片 `mutate_task_via_chip` 的模型侧入口；blackbox/ontology 测试依赖 |
| 2a | 旧 `mailId` 唤醒反推 | 保留 | 代码中已无 `mailId` 字段；现行 `journal_needs_legacy_mail_history` + `legacy_mail_wake_pure` 仍对本地 17 个持久化唤醒 inbox 文件做归属确认与隐私塑形 |
| 2b | 旧 `<unread-inbox>` 清洗 | 保留 | `legacy_inbox_notice_pure` 只匹配预升级旧信封形态；剥离历史 live 中的旧包裹，现行模板已不产生该形态 |
| 2c | `<latest-user-decisions>` 回退分支 | 保留（候选后续移除） | `needs_legacy_decisions_reset` 为纯预升级迁移垫片；本地 journal 无旧包装命中，但位于 `@chip:circuit-pure` 芯片文件，移除须先闭合 chip-change-gate，本轮未取得双路红测复现证据 |
| 3 | `DependencyRequirement::LegacySuccess` | 保留 | 缺失 requirement 条目的反序列化默认值；就绪表有独立规则；解析器仍接受旧串；预升级快照兼容依据真实 |
| 4a | `PatrolJob.legacy_scope_triaged` | 保留 | 重启时一次性识别预升级项目级巡检并触发 CEO 分流；持久化默认 false，只读消费，不写回 |
| 4b | `dual_layer_settings_chip.legacy_fallback_key` | 保留 | 新角色槽无配置时回退旧 `reviewer` 槽键；本地仍存在 5 个旧 reviewer 代理目录，旧槽键读取有持久化依据 |

## 1. 七个历史兼容命令（`crates/ha-config/src/op_contract_table.rs`）

契约行均为 `expose_to_model: false`（已对模型 schema 隐藏），但仍在 `KERNEL_TOOL_DISPATCH_TABLE` 注册，并由授权白名单解析。

### 1a `inbox.claim` — 保留

- 算子：`crates/ha-runtime/src/dispatch/context_memory.rs:155` `op_inbox_claim` → `claim_inbox_items`。
- 接线：`crates/ha-runtime/src/dispatch/mod.rs:198`；契约：`op_contract_table.rs:834`；展示标签：`tool_display_table.rs:63`。
- 内部自动认领并不经过该端点：`crates/ha-runtime/src/inbox.rs:670` `confirm_inbox_notices` 直接调用 `claim_inbox_items`；FSM `InboxOp::Claim`（`ha-operators/src/fsm/inbox_fsm_op.rs:15`）仍被内部路径求值。
- 固定引用：`ha-operators/src/fsm/turn_tool_policy_op.rs:654` 断言运行时授权白名单仍允许该旧别名；`ha-runtime/tests/ontology_gates.rs:5410` 直接以该命令作为门禁用例。
- 判定：无独立现行命令替代模型侧端点；删除会破坏授权白名单测试与旧记录轮次回放。**保留**。

### 1b `inbox.complete` — 保留

- 算子：`context_memory.rs:164` `op_inbox_complete` → `complete_inbox_items`；接线 `dispatch/mod.rs:199`；契约 `op_contract_table.rs:838`；标签 `tool_display_table.rs:64`。
- 内部收口走 FSM 直连：`crates/ha-runtime/src/turn_loop/finalize.rs:182` 调用 `complete_inbox_items_claimed_by`（`inbox.rs:434`）；另有 `complete_inbox_items_by_ref`（`inbox.rs:481`）。
- 固定引用：`turn_tool_policy_op.rs:655`；`ontology_gates.rs:5411`。
- 判定：同 1a。**保留**。

### 1c `session.list` — 保留

- 算子：`context_memory.rs:188` `op_session_list` → `list_agent_sessions_summary`；接线 `dispatch/mod.rs:201`；契约 `op_contract_table.rs:842`；标签 `tool_display_table.rs:66`。
- 现行替代：`swarm.list(includeHistory=true)`。
- 现行文本/测试引用：`crates/ha-config/prompts/items/board_monitor_implicit.md`、TechMaster 静态 prompt 与 `hot-override-evolution` skill 文本；`ha-operators/tests/tech_master_evolution_isolation_whitebox.rs:22,53` 断言 prompt/skill 仍含 `session.list`；`ha-runtime/tests/hot_override_blackbox.rs:192,223,257,406,430` 以其为热覆盖目标。
- 判定：只读别名，无内部生产者，但文档面与门禁测试仍固定。**保留**；后续若确认旧客户端/回放不再调用，可在同步授权白名单与测试后退役。

### 1d `ticket.list` — 保留

- 算子：`crates/ha-runtime/src/dispatch/ticket_bug.rs:334` `op_ticket_list`；接线 `dispatch/mod.rs:161`；契约 `op_contract_table.rs:846`；标签 `tool_display_table.rs:60`；技能文本引用 `ha-config/prompts/skills/...`。
- 现行替代：`swarm.list(includeTickets=true)`。
- 判定：只读别名，无内部生产者；契约/展示/技能文本仍引用。**保留**。

### 1e `task.handoff` — 保留（生产必需）

- 算子：`crates/ha-runtime/src/dispatch/task/mutate.rs:377` `op_task_handoff` → `task_handoff_op` ownerEpoch CAS 交接；接线 `dispatch/mod.rs:149`；契约 `op_contract_table.rs:854`。
- Journal 事件 `task.handoff` 的消费者：
  - `crates/ha-runtime/src/task_lifecycle/transitions.rs:1350-1372` `finish_steer` 内部直接调用 `task_handoff_op`（steer 收口交接）；
  - `crates/ha-runtime/src/task_lifecycle/mod.rs:1653` 按 `task.handoff` 事件判定；
  - `crates/ha-runtime/src/dispatch/escalation_comm.rs:157-160` steer `handed_off` 标记；
  - 快照 reducer 与任务交接 FSM 转移；
  - 多份 blackbox：`ready_for_review_convergence_blackbox.rs`、`ceo_escalation_boundary_blackbox.rs`、`swarm_dispatch_blackbox.rs`、`swarm_role_deadlock_blackbox.rs`、`turn_closure.rs`、`ha-server/tests/project_center_blackbox.rs` 等。
- 编译门禁：`ha-config/build.rs:376,389` 将 `task.handoff` 列为 Worker/TechMaster 禁用编排命令；`ha-config/src/lib.rs:123` 叶子 Worker 白名单排除断言。
- 判定：真实 owner 转移入口，不可被 `swarm.spawn`/`task.create` 替代。**保留**。

### 1f `task.resume` — 保留（生产必需）

- 算子：`mutate.rs:465` `op_task_resume`；接线 `dispatch/mod.rs:150`；契约 `op_contract_table.rs:858`；HTTP 路由 `crates/ha-server/src/routes/resource_op.rs:1770`。
- 生命周期：`resume_task_by_actor` / `reopen_task_by_actor`；`task_lifecycle/transitions.rs:1413-1462` 恢复转移并写 `task.resumed` Journal；`boot_recovery.rs:753` 重启自检通知引用 `task.resume`；门禁用例 `ontology_gates.rs:1026`。
- 判定：恢复入口被 HTTP 面与重启自检路径依赖。**保留**。

### 1g `task.update` — 保留（生产必需）

- 算子：`mutate.rs:511` `op_task_update` → `task_lifecycle::mutate_task_via_chip`（S4 变更芯片，`task_lifecycle/mod.rs:1116`）；接线 `dispatch/mod.rs:151`；契约 `op_contract_table.rs:862`。
- 测试依赖：blackbox 与 ontology_gates 以其更新标题/进度/指令。
- 判定：变更芯片的模型侧入口。**保留**。

## 2. `s5_turn_context_plan` 旧回退分支

### 2a 旧 `mailId` 唤醒反推 — 保留

- 代码库内已无 `mailId` 字段或标识（全仓 `rg mailId|mail_id` 无源码命中）。
- 现行唤醒归属反推：`crates/ha-operators/src/subjects/s5_turn_context_plan/helpers.rs:160` `journal_needs_legacy_mail_history`、`:208` `legacy_mail_wake_pure`；调用点 `crates/ha-runtime/src/turn_loop/context.rs:586`、`prefix.rs:284`、`tail.rs:446`。
- 持久化证据：`~/.humanagent/agents/*/inbox.jsonl` 实测 17 个文件含 `收到消息唤醒：...` 旧唤醒信封；识别器对这些条目做归属确认，并把原始信封塑形为通用通知（`policy.rs:17,33` `legacy_wake_notice`；`prefix.rs:297`、`tail.rs:448`）。
- 判定：仍对真实预升级持久化数据生效，承担隐私塑形与唤醒归属。**保留**。

### 2b 旧 `<unread-inbox>` 清洗 — 保留

- 识别器：`helpers.rs:134` `legacy_inbox_notice_pure`；调用点 `prefix.rs:628`（无剩余 inbox 时从 live 剥离旧包裹）；白盒 `z2m_turn_helpers_channels_rollback_zero_branch_whitebox.rs:8,55`。
- 现行模板：`crates/ha-runtime/src/inbox.rs:760` 产出的 `<unread-inbox>` 无 `count="N"` 属性、子弹为 `- {quoted}`；旧形态为 `count="N"` + `- [来自 ... · ...]`，二者不匹配。识别器只服务预升级 live 历史。
- 判定：历史塑形路径，现行生产者不产生旧形态。**保留**；待持久化旧历史清零后可随 2c 一并评估移除。

### 2c `<latest-user-decisions>` 回退分支 — 保留（候选后续移除）

- 回退分支：`tail.rs:341` `needs_legacy_decisions_reset`，剥离旧混合 Board/human 包装并重置 journal 扫描起点。
- 现行写入：`tail.rs:781` 现行 Followup 层 `<latest-user-decisions>` 包装。
- 持久化证据：本地 task journal 实测无 `latest-user-decisions` 旧包装命中；该分支当前为纯预升级迁移垫片。
- 门禁约束：`helpers.rs`/`tail.rs` 为 `@chip:circuit-pure` 芯片文件，命中 chip-netlist `file_index`；按 chip-change-gate 要求，移除前须先 record-repro（白盒+黑盒双路红测失败）→ bind-bug → verify-fix（`--require-registry --enforce-reuse`，纯电路加 `--enforce-zero-branch`）。本轮未取得可复现红测证据，不擅自删除。
- 判定：**保留**，列为后续候选移除项；待预升级持久化数据确认清零后经门禁闭合处理。

## 3. `ha_types::DependencyRequirement::LegacySuccess` — 保留

- 定义：`crates/ha-types/src/task.rs:35-45`，`#[default] LegacySuccess`，注释为“缺失条目保留旧成功任务依赖行为”。
- 就绪规则：`crates/ha-operators/src/dag_sched_op/dependency_models.rs:66-67,75-77,81`（Pending/Submitted→Waiting；Succeeded/Accepted/Verified→Satisfied；Failed→Failed）；缺失 requirement 条目由 serde `#[default]` 落 `LegacySuccess`。
- 旧串解析：`crates/ha-runtime/src/dispatch/task/mutate.rs:688-694`（`:693`）仍接受 `legacysuccess/legacy_success/succeeded/completed` 并映射到 `LegacySuccess`。
- 测试引用：`ha-runtime/tests/shared_worktree_blackbox.rs:476,530,545`（第二 worker `dependency_requirements` 为空，走默认 `LegacySuccess`）；`dependency_models.rs:247` 就绪白盒。
- 判定：预升级快照可能缺 `dependency_requirements` 或带旧串；移除会改变默认就绪分类并丢弃旧边。属真实持久化数据兼容理由。**保留**。

## 4. 两个 legacy 字段

### 4a `PatrolJob.legacy_scope_triaged` — 保留

- 持久化字段：`crates/ha-types/src/cluster.rs:244`（`bool`，serde 默认 false）；运行时参数 `crates/ha-runtime/src/patrol_jobs.rs:67`（`Option<bool>`）。
- 写入：`crates/ha-runtime/src/dispatch/patrol_timer.rs:179`、`crates/ha-server/src/routes/resource_op.rs:520` 新建全局巡检恒置 true；`patrol_jobs.rs:346-348` 按 scope 默认；`:636` 标记；`:1954-1955` 恢复全局任务时补标 true。
- 读取：`patrol_jobs.rs:1864,1872` `enqueue_legacy_project_patrol_triage_for_ceo` 识别 `!is_global_project && !legacy_scope_triaged` 的遗留项目级巡检，重启时一次性入 CEO 分流通知；调用点 `:1987`。
- 持久化证据：本地 `~/.humanagent/patrol-jobs.json` 当前为空 `[]`，无遗留项目级巡检；但读路径仍在，旧字段反序列化默认 false。
- 序列化策略：旧字段在加载时忽略缺失/旧值，分流标记只在重启检测时消费，**不写回**新迁移标记。
- 判定：预升级巡检迁移标记，读路径保留。**保留**。

### 4b `dual_layer_settings_chip.legacy_fallback_key` — 保留

- 表行：`crates/ha-ui/src/chips/dual_layer_settings_chip.rs:46`（字段）、`:60`（`task_review`）、`:63`（`memory_review`）→ 旧 `reviewer` 槽键；读取点 `:382`。
- 持久化证据：本地 `~/.humanagent/agents/` 实测存在 5 个旧 reviewer 代理目录（`*_reviewer`），旧槽键读取仍有真实持久化依据。
- 序列化策略：旧 `reviewer` 槽键在后端投影中只读消费，**不写回**新 `task_review`/`memory_review` 键。
- 判定：角色槽位持久化兼容读取。**保留**。

## 5. chip-netlist / chip-change-gate 闭合情况

本轮未改动芯片、规则表或接线文件；未触发 chip-change-gate。`chip-netlist build --root . --strict` 在基线通过（0 errors）。若后续移除 2c 候选垫片或退役兼容别名，命中 `file_index` 的文件改动必须先闭合门禁：`record-repro` → `bind-bug` → `verify-fix --require-registry --enforce-reuse`（纯电路加 `--enforce-zero-branch`）→ `check`，不得为过门禁放宽 `build.rs` 规则。

## 6. 验证命令与结果（rebase 后基线 `cbad15234`）

| 命令 | 结果 |
|---|---|
| `git fetch origin` | 初基 `a4d5598a3`；rebase 后 `HEAD` 基于 `origin/main == cbad15234` |
| `~/.local/bin/chip-netlist build --root . --strict` | 通过，`topology/registry/reuse/zero_branch/spec` 全部 `0`（files_scanned 642 / circuits 144 / chips 313 / registered 156 / indexed_files 274） |
| `appsdk verify .` | `status: ok`（requirements_version 35） |
| `cargo check --workspace --all-targets` | `Finished dev profile`，仅既有 warning，无 error |
| `cargo test -p ha-config` | ok |
| `cargo test -p ha-operators` | 库 539 passed / 1 ignored；各独立测试 target 全部 ok |
| `cargo test -p ha-runtime --test dependency_acceptance_blackbox` | 4 passed |
| `cargo test -p ha-runtime --test shared_worktree_blackbox` | 2 passed |
| `cargo test -p ha-runtime --test s7_patrol_telemetry_blackbox` | 2 passed |
| `cargo test -p ha-runtime --test hot_override_blackbox` | 5 passed |
| `cargo test -p ha-runtime --test s5_turn_context_chip_split_blackbox` | 1 passed |
| `cargo test -p ha-ui` | 全部 target ok |
| `cargo test -p ha-server --test bug_regression_blackbox` | 21 passed |
| `cargo test -p ha-runtime --test ontology_gates` | 66 passed / 1 failed（见下） |

### 预存在失败（与本批次无关）

- `gate_orphan_implicit_completion_delivers_final_summary_to_ceo`（`ontology_gates.rs:4217`）：`left: "proj-orphan:explicit"` vs `right: "global:ceo"`。
- 已在初基 `a4d5598a3` 与 rebase 后 `cbad15234` 两次复现，非本分支引入；属孤儿 implicit 归属回退未落到 CEO 的既有缺陷，需另行建 Bug 跟进。

## 7. 剩余风险与后续建议

1. **预存在失败测试**：`gate_orphan_implicit_completion_delivers_final_summary_to_ceo` 未在本批次处理，需独立 Bug 跟进归属回退路径。
2. **候选移除垫片**：`needs_legacy_decisions_reset`（2c）当前无本地数据命中；待确认预升级持久化 journal 全部清零后，经 chip-change-gate 双路红测绑 Bug 移除，并同步删除旧夹具。
3. **兼容别名退役前置条件**：`inbox.claim`/`inbox.complete`/`session.list`/`ticket.list` 已对模型 schema 隐藏；若后续确认旧客户端与记录轮次回放不再调用，可在同步授权白名单（`turn_tool_policy`）、契约行、展示标签、技能文本与测试夹具后退役。
4. **持久化兼容边界**：上述保留项均为只读消费旧状态，未向旧字段/旧槽键写回新值；后续若清理本地预升级 runtime 状态，应重新核对识别器与回退分支是否可退役。
