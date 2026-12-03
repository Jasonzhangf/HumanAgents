# HumanAgent 架构分层、算子化、Gate 锁定与去冗余执行计划

基准基线：`origin/main` (`b9760b536`)
唯一目标文档：`/Volumes/extension/code/humanagent/docs/goals/architecture-operatorization-gate-plan-20261203.md`

---

## 一、目标与最终验收

### 核心目标
按照「骨架 + 算子 + 配置」架构原则，对当前 Rust 后端（`crates/`）与原生 Web UI（`docs/ui/`）完成分层去耦、算子化拆解、可执行 Gate 锁定以及旧 TS 双写冗余消融，达到：
1. UI 与推理彻底分层，UI 与推理各自内部保持「骨架 + 纯算子 + 视图/组件」模块化，模块间通过显式契约去耦。
2. 全部核心领域不变量、协议隔离、Checkpoint 三层契约、记忆双层审批及 UI 结构语义均由自动化 Gate 锁死，并纳入唯一 `pnpm ci` / `pnpm test` 入口。
3. 消除跨前后端的 `gp-mvp` / `:implicit` / 状态列表硬编码与旧版 TS 双写冗余代码（`packages/kernel`、`packages/app`、`packages/code-intel`）。

### 最终验收标准
- `cargo test --workspace` 全量通过，覆盖新增的 Rust 领域不变量、Checkpoint 三层、记忆双层、协议隔离与算子单测。
- `docs/ui/app.js` 拆分为小于 200 行装配骨架 + 独立 `api/`、`state/`、`operators/`、`components/`、`views/` ES Module，且通过浏览器实测与 Mia 5-gate E2E。
- 静态架构与无硬编码 Gate 扫描通过：业务代码中无新增散落 `gp-mvp` / `:implicit` 魔法串、UI 视图层无直接 `fetch`、无无语义装饰色 token。
- 旧 TS 冗余包消融完成，`pnpm test` 与 `pnpm ci` 直接运行 Rust + UI 全套 Gate 并全部通过。
- 完成本地 binary/UI 重建部署至 `127.0.0.1:10086`、独立 Review 通过、合并推送至 `origin/main` 并清理全部 worktree。

---

## 二、分阶段执行计划

### Milestone 1：语义唯一源与去硬编码（Rust + API 视图契约）
1. 在 `crates/ha-types/src/lib.rs` 定义唯一身份与状态语义方法：
   - `DEFAULT_GLOBAL_PROJECT_ID`、`DEFAULT_CEO_AGENT_KEY`、`AgentRole`、以及 `TaskStatus::is_live()` / `is_terminal()` / `display_label()`。
   - 消除散落在 `ha-server`、`ha-runtime`、`turn_loop`、`escalation`、`intake`、`memory`、`workspace` 中的 30+ 处裸字符串 `"gp-mvp"` 与 `"gp-mvp:ceo"`。
2. 在 API 视图投影中下发强语义字段：
   - Task / Agent 投影直接携带 `role`、`isLive`、`isTerminal`、`ownerDisplayName`、`projectDisplayName`。
   - `/api/projects/{id}/overview` 直接返回准确统计 `stats`（含 `blocked` / `waiting` / `activeAgents`）与层级结构，不再由前端重算补洞。
3. 将 `crates/ha-config/src/lib.rs` 中内联的 Role System Prompt 与默认配置表抽离为独立声明式资源（`crates/ha-config/prompts/`）。
4. 落地 Gate：`gate_no_hardcoded_identities` 与 `gate_rust_ontology_invariants`。

### Milestone 2：UI 分层与算子化拆解（`docs/ui/` 原生 ES Module）
1. 拆分 `docs/ui/app.js`（3,285 行）为原生 ES Module 目录（同步更新 `scripts/copy-ui-assets.mjs` 与部署复制清单）：
   - `docs/ui/api/client.js`：唯一 HTTP/SSE 通信层，视图禁止直接调用 `fetch`。
   - `docs/ui/state/store.js`：前端单一状态源与订阅派发。
   - `docs/ui/operators/task-tree.js`：纯函数算子，负责父子树构建、根任务过滤、状态徽标映射与统计计算。
   - `docs/ui/operators/checkpoint-view.js`：纯函数算子，负责三层 Checkpoint 投影（L1 50 字标题 / L2 概要 / L3 详情）。
   - `docs/ui/components/`：纯展示组件（`win-tree.js` 注册表树组件、`checkpoint-node.js`、`status-badge.js`、`plan-checklist.js`）。
   - `docs/ui/views/`：独立视图模块（`session-view.js`、`task-history-view.js`、`board-view.js`、`project-overview.js`、`global-dashboard.js`、`memory-approvals.js`、`debug-pane.js`）。
   - `docs/ui/app.js`：精简为 < 200 行的路由与事件绑定骨架。
2. 落地 Gate：`gate_ui_architecture_and_semantics`（静态结构门禁 + 扩展 `mia-mvp-5-gates.mjs` 锁定任务历史树、会话三层 Checkpoint、主区 Tab 切换与无装饰蓝色）。

### Milestone 3：推理核心与服务层算子化
1. 拆解 `crates/ha-runtime/src/turn_loop.rs`（960 行）：
   - 抽离 `ha-operators::context_op`（纯系统提示词、记忆与 Checkpoint 上下文装配算子）。
   - 抽离 `ha-operators::kernel_tool_dispatch`（按域拆分 `task_tools`、`comm_ticket_tools`、`approval_tools`、`memory_tools`、`checkpoint_tools`、`plan_tools`）。
   - `turn_loop.rs` 收敛为 < 250 行的主状态机骨架。
2. 切分 `crates/ha-runtime/src/memory.rs`（800 行）为单一 owner 模块：
   - `memory.rs`（双层记忆流/审批/午夜收敛）、`task_archive.rs`（任务归档/删除/plan_steps）、`checkpoint_mgmt.rs`（Checkpoint 搜索/编辑/裁剪/上下文构建）。
3. 拆解 `crates/ha-server/src/lib.rs`（1,039 行）：
   - 将 `compact_projected_task`、`compact_checkpoint`、`compact_debug_request` 下沉为 `ha-operators::projection_op`。
   - 路由按域拆分为 `routes/{tasks,agents,checkpoints,memory,workspace,ui}.rs`。
4. 解耦 `ha-operators` 对 `ha-store` 的反向依赖：纯算子与持久化接口通过极简 `JournalSink` trait 隔离，支持纯内存单测。
5. 补齐并锁定 Rust Gate：`gate_checkpoint_3layer_contract`、`gate_memory_two_layer_approval`、`gate_codec_protocol_isolation`。

### Milestone 4：消融旧 TS 双写冗余与收口 CI 唯一真源
1. 物理消融已被 Rust 完整替代的旧 TS 代码：
   - 移除 `packages/kernel/`、`packages/app/`、`packages/code-intel/` 与对应只测旧 TS 的过时测试脚本。
2. 将 `package.json` 的 `pnpm test`、`pnpm ci` 与 `scripts/` 统一绑定到 Rust + UI 全套 Gate（`gate_ci_single_truth`）。
3. 同步更新 `.appsdk/maps/`（`function-map.json`、`mainline-call-map.json`、`verification-map.json`）与项目 `AGENTS.md` 唯一 owner 列表。
4. 全量跑通 `cargo test --workspace`、`pnpm ci`、Mia 真实前端 5-gate 验收与独立 Review，部署并推送至 `origin/main`。

---

## 三、行动项（Action Items）

| 序号 | 关联 Milestone | 负责人 | 具体动作 | 预期产物 | 完成证据 |
|---|---|---|---|---|---|
| AI-1 | M1 | 执行者 | 在 `ha-types` 定义唯一身份/状态常量与方法，替换 Rust 裸字符串并下发强语义投影 | `crates/ha-types`、`ha-server`、`ha-runtime` 更新 | `gate_no_hardcoded_identities` 与 `cargo test` 通过 |
| AI-2 | M1 | 执行者 | 抽离 `ha-config` 内联 Prompt 模板与默认配置为声明式资源 | `crates/ha-config/prompts/` 与精简 `lib.rs` | `cargo test -p ha-config` 通过 |
| AI-3 | M2 | 执行者 | 将 `docs/ui/app.js` 拆分为 `api/`、`state/`、`operators/`、`components/`、`views/` | 模块化 ES Module 前端 + 更新复制脚本 | `node --check`、静态门禁与 Mia 5-gate E2E 通过 |
| AI-4 | M3 | 执行者 | 拆解 `turn_loop.rs`、`memory.rs`、`ha-server/lib.rs` 并解除 `ha-operators` 对 `ha-store` 反向依赖 | `context_op`、`projection_op`、`kernel_tool_dispatch`、`routes/` | `cargo test --workspace` 新增算子/协议/Checkpoint/记忆 Gate 通过 |
| AI-5 | M4 | 执行者 | 物理删除 `packages/{kernel,app,code-intel}`，统一 `pnpm ci` 到 Rust + UI Gate，更新 `.appsdk/maps/` 与 `AGENTS.md` | 精简后唯一真源仓库 | `pnpm ci` 全绿、10086 部署实测、独立 Review 通过 |

---

## 四、执行 Checklist

### Milestone 1：语义唯一源与去硬编码
- [x] 在 `crates/ha-types/src/lib.rs` 增加 `DEFAULT_GLOBAL_PROJECT_ID`、`DEFAULT_CEO_AGENT_KEY`、`TaskStatus::is_live()` / `is_terminal()` 及 `AgentRole` 辅助方法
- [x] 清理 `crates/ha-server`、`crates/ha-runtime`、`crates/ha-config` 中所有业务硬编码 `"gp-mvp"` / `"gp-mvp:ceo"`
- [x] `/api/tasks`、`/api/agents/{key}/state`、`/api/projects/{id}/overview` 下发强语义字段（`role`、`isLive`、`isTerminal`、`ownerDisplayName`、`projectDisplayName` 与完整 `stats`）
- [x] 将 `crates/ha-config/src/lib.rs` 的长段 Prompt 模板抽离为独立资源文件
- [x] 落地并验证 `gate_no_hardcoded_identities`（静态扫描无魔法身份串）
- [x] 落地并验证 `gate_rust_ontology_invariants`（Rust 集成测试锁定核心不变量）

### Milestone 2：UI 分层与算子化
- [ ] 建立 `docs/ui/api/client.js`，收口全部 46 处 `fetch` 与 SSE 订阅
- [ ] 建立 `docs/ui/state/store.js`，移除全局变量与隐式状态 mutation
- [ ] 建立 `docs/ui/operators/task-tree.js` 与 `docs/ui/operators/checkpoint-view.js` 纯函数算子
- [ ] 建立 `docs/ui/components/`（`win-tree.js`、`checkpoint-node.js`、`status-badge.js`、`plan-checklist.js`）
- [ ] 建立 `docs/ui/views/`（`session-view.js`、`task-history-view.js`、`board-view.js`、`project-overview.js`、`global-dashboard.js`、`memory-approvals.js`、`debug-pane.js`）
- [ ] 将 `docs/ui/app.js` 收敛为 < 200 行的入口装配骨架
- [ ] 更新服务器静态资源目录与部署脚本以完整同步子目录到 `~/.humanagent/ui/`
- [ ] 落地并验证 `gate_ui_architecture_and_semantics`（静态结构检查 + Mia 5-gate E2E 回归通过）

### Milestone 3：推理与服务层算子化
- [ ] 抽离 `crates/ha-operators/src/context_op.rs`（系统提示词、记忆、Checkpoint 上下文装配）
- [ ] 抽离 `crates/ha-operators/src/kernel_tool_dispatch.rs`（按域拆分内核工具算子）
- [ ] 抽离 `crates/ha-operators/src/projection_op.rs`（`compact_checkpoint`、`compact_projected_task`、`compact_debug_request`）
- [ ] `crates/ha-runtime/src/turn_loop.rs` 收敛为 < 250 行的主状态机骨架
- [ ] `crates/ha-runtime/src/memory.rs` 拆分为 `memory.rs`、`task_archive.rs`、`checkpoint_mgmt.rs`
- [ ] `crates/ha-server/src/lib.rs` 拆分为 `routes/{tasks,agents,checkpoints,memory,workspace,ui}.rs`
- [ ] 通过 `JournalSink` trait 解除 `ha-operators` 对 `ha-store` 的反向依赖
- [ ] 落地并验证 `gate_checkpoint_3layer_contract`
- [ ] 落地并验证 `gate_memory_two_layer_approval`
- [ ] 落地并验证 `gate_codec_protocol_isolation`

### Milestone 4：消融冗余与收口 CI
- [ ] 物理删除 `packages/kernel/`、`packages/app/`、`packages/code-intel/` 与废弃 TS 测试入口
- [ ] 统一 `package.json` 的 `pnpm test` / `pnpm ci` 到 `cargo test --workspace` + UI 静态与 E2E Gate（`gate_ci_single_truth`）
- [ ] 更新 `.appsdk/maps/` 与 `AGENTS.md` 唯一 owner 映射
- [ ] 编译 release 二进制并部署到 `/opt/homebrew/bin/humanagent-rs` 与 `~/.humanagent/ui/`，重启 `127.0.0.1:10086`
- [ ] 独立 Review 通过，合并推送到 `origin/main` 并清理全部临时 worktree

---

## 五、目标提示词（可直接复制执行）

```text
Collab/AppSDK longhorizon
身份：本目标编排者，对结果、进度和资源收口负责。严格遵循全局与项目 AGENTS.md 及 coding-principals（骨架 + 算子 + 配置），按里程碑增量推进、每步先补 Gate 红测再改唯一 owner，并在真实入口验证。

目标：严格按照 /Volumes/extension/code/humanagent/docs/goals/architecture-operatorization-gate-plan-20261203.md 中的顺序（Milestone 1 → Milestone 2 → Milestone 3 → Milestone 4）与 Checklist，完成 HumanAgent 的 UI/推理分层算子化、全链路 Gate 锁定、去硬编码及旧 TS 冗余代码消融。

长程目标文档：/Volumes/extension/code/humanagent/docs/goals/architecture-operatorization-gate-plan-20261203.md

最终交付与验收：
1. Milestone 1 完成：ha-types 统一身份与状态语义，API 下发强语义视图投影，ha-config Prompt 模板外部化，gate_no_hardcoded_identities 与 gate_rust_ontology_invariants 通过。
2. Milestone 2 完成：docs/ui/app.js 拆分为 <200 行骨架 + api/state/operators/components/views 原生 ES Module，同步部署到 ~/.humanagent/ui/，gate_ui_architecture_and_semantics 与 Mia 5-gate E2E 通过。
3. Milestone 3 完成：turn_loop.rs、memory.rs、ha-server/lib.rs 算子化与按域拆分完成，解除 ha-operators 对 ha-store 反向依赖，gate_checkpoint_3layer_contract、gate_memory_two_layer_approval、gate_codec_protocol_isolation 通过。
4. Milestone 4 完成：物理删除废弃 packages/kernel、packages/app、packages/code-intel，pnpm ci 统一收口到 Rust + UI 全套 Gate，更新 .appsdk/maps/ 与 AGENTS.md；完成独立 Review、127.0.0.1:10086 真实部署验收、推送 origin/main 并清理全部 worktree。

执行规则：
- 所有代码改动必须在独占 Git worktree（/Volumes/extension/playground/humanagent/<task-slug>-<yyyymmdd>）中基于最新 origin/main 进行，严禁直接修改主工作区。
- 每完成一个 Checklist 条目立即回写更新目标文档中的勾选状态与实际验证证据。
- 严禁降低 Gate 断言、严禁保留双写兼容层、严禁重新引入硬编码身份串或无语义装饰色。
- 每个 Milestone 完成后合并推送 origin/main、部署重启 127.0.0.1:10086 验证无误后立即清理该 Milestone 的 worktree，再进入下一 Milestone。
```
