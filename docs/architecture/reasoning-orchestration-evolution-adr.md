# ADR: HumanAgent 推理与编排架构审计及三阶段演进路线图

- 状态：Accepted（设计共识已锁定，尚未进入代码实施）
- 决策日期：2026-12-24
- 适用范围：编排拓扑与入口路由、工具原语与角色掩码收敛、`ha-runtime` 拆锁与 `ExecutionBackend` 窄腰、进程内 `wasmtime` 密封算子移除、外围业务向 `ha-plugins` 剥离、持久化与崩溃安全缺口补齐、在线 A/B 黄金评测集，以及与 `docs/architecture/ui-v2-react-bff-adr.md` 的并行演进边界
- 非目标：不推翻现有 Append-Only WAL + COW 快照底座、单主租约与纪元围栏、Run-to-Yield 零空转循环、KV-Cache BP1–BP4 前缀锚定、Staged Drain OTA 或单一 Ontology FSM 求值入口；不放弃 AppSDK / 编译期零 I/O 纯芯片门禁

---

## 1. 决策摘要（Q1–Q8 最终共识）

| 决策节点 | 最终结论 | 关键约束与收益锚点 |
| --- | --- | --- |
| Q1 审计主轴 | 全维度架构审计（4 条主线） | 依次过筛编排拓扑与推理效果、运行时边界与代码瘦身、持久化/副作用硬保证、评测与演进机制 |
| Q2 编排拓扑与 Intake 路由 | 确定性绑定优先 + 默认压平为 2 跳 | `intake.rs` 与 `s6_intake_settlement.rs` 取消默认前置 LLM 分类，仅自然语言跨单歧义兜底；前台协调器可直接扇出 Worker / Verifier，`:implicit` 仅留给超大型多子图并发 |
| Q3 角色掩码与工具面 | 激进精简为 15–20 个通用原语 + 正交角色 | 69 个内核工具压缩至 15–20 个高内聚原语（对齐 Claude Code / Codex）；淘汰 `vdag.exec` 与 `edge.op` 间接层；13 套 `RoleSurfaceMask` 收敛为 5–6 个基础角色 + 能力位 |
| Q4 `ha-runtime` 拆锁与后端窄腰 | 按 Bounded Context 拆锁 + 统一 `ExecutionBackend` trait | `RwLock<RuntimeState>` 拆分为 6–7 个独立状态域，明确锁序规则；消除 `http_sse.rs` 中 `agy` / `pi` 硬编码分支 |
| Q5a 进程内 `wasmtime` 去留 | 移除 `wasmtime` 虚拟机层，保留原生纯芯片 | 4 个推理编解码与预算算子（`wire_encode`、`sse_decode`、`hygiene`、`budget`）回归零拷贝原生 Rust 纯芯片/纯函数，继续受编译期零 I/O 门禁约束 |
| Q5b 外围业务剥离 | 分级剥离至 `crates/ha-plugins` | 内核仅保留 `Task`、`Ticket`、`AgentInbox`、`ManagedExecJob` 四大核心账本；将 `bugs.rs`、`patrol_jobs.rs` + `patrol_timer_runtime/`、`hot_override.rs` 经扩展接口剥离 |
| Q6 持久化与崩溃安全 | 按风险分级补齐 3 处硬保证 | P0：`CheckpointData` 落盘 `policy_version` + `tool_schema_version`；P1：`boot_recovery.rs` 补单任务级毒丸隔离；P1：高风险外发工具（`qqbot` / `zterm` / MCP 写操作）补 `tool_call_id` 轻量 WAL 幂等去重 |
| Q7 评测与回放体系 | 仅建在线 A/B 黄金评测集 | 不另建常驻 CI 的离线 WAL 回归样本（状态机重构靠既有单测与编译门保障；Debug 复盘复用 WAL + `policy_version`）；建 15–20 条真模型在线 A/B 评测集验证 Q2/Q3 收益 |
| Q8 演进排期与 UI 关系 | 三阶段推进，与 UI V2 路线图并行解耦 | 阶段一（去 `wasmtime` + Checkpoint 版本号 + A/B 基线）-> 阶段二（Q2 减跳 + Q3 原语收敛并跑 A/B）-> 阶段三（拆锁 + `ExecutionBackend` + 插件剥离 + P1 安全加固） |

---

## 2. 已核验现状基线与保留优势

### 2.1 必须保留的现有底座优势（禁回退）

- Append-Only WAL + COW 快照：`crates/ha-store/src`（7 个文件，4,020 行），职责清晰且可随时重建派生视图。
- Single-Owner Lease & Epoch Fencing：`current_owner` + 单调 `owner_epoch` CAS 围栏。
- Run-to-Yield 零空转循环：`crates/ha-runtime/src/turn_loop`（8 个文件，6,439 行），执行完即释放槽位等待事件唤醒。
- KV-Cache BP1–BP4 前缀锚定与上下文水位轮转：无人工工具步数上限，仅按上下文水位触发检查点轮转。
- Staged Drain OTA 与单一 Ontology FSM 求值入口（见 `docs/architecture/fsm-evaluation-authority.md`）。

### 2.2 实测代码基线（`wc -l` 实测）

- `crates/ha-runtime/src`：99 个 `.rs` 文件、71,217 行（含顶层平铺 33 个 `.rs` 文件）：
  - `intake.rs`：2,602 行
  - `bugs.rs`：2,083 行
  - `patrol_jobs.rs`：2,077 行
  - `patrol_timer_runtime/`：6 个文件、2,134 行
  - `hot_override.rs`：2,001 行
  - `boot_recovery.rs`：868 行
  - `turn_loop/vdag_exec.rs`：762 行
  - `turn_loop/stream/http_sse.rs`：1,216 行
  - `dispatch/edge_tools.rs`：498 行
  - `plugins.rs`：24,166 B（已具备将 `ha-runtime` 与 `ha-plugins` Cargo 解耦的宿主契约模式）
- `crates/ha-operators/src`：258 个 `.rs` 文件、113,054 行：
  - `subjects/`：150 个文件、63,287 行（含 `s6_escalation_intake/s6_intake_settlement.rs` 1,466 行）
  - `fsm/`：43 个文件、22,350 行
  - `wasm_chips/`：6 个文件、2,620 行
- `crates/ha-config/src`：20 个 `.rs` 文件、10,465 行（含 `op_contract_table.rs` 2,274 行；13 套 `RoleSurfaceMask`；69 个内核工具；13 个 L1 热工具，其中 `edge.op` 含 24 个子动作、`vdag.exec` 为单轮微 DAG 入口）
- `crates/ha-plugins/src`：11 个 `.rs` 文件、7,178 行
- `crates/ha-types/src`：25 个 `.rs` 文件、8,898 行

---

## 3. 主线一：编排拓扑、确定性 Intake 与极简原语（Q2 + Q3）

### 3.1 确定性 Intake 优先 + 默认 2 跳压平（Q2）

- 问题：`intake.rs`（2,602 行）与 `s6_intake_settlement.rs`（1,466 行）在进入主轮次前执行默认 LLM 分类（`ExplicitIntakeDecision::RouteTask` vs `Dispatch`），增加首响 RTT 与误判面；同时强制 `ceo -> explicit -> implicit -> worker -> reviewer` 多跳链条导致上下文衰减与延迟放大。
- 目标改造：
  1. Intake 改为确定性会话/任务绑定优先（已有会话/任务上下文直接路由，零前置 LLM 分类开销）；仅在出现真实自然语言跨单歧义时触发轻量 LLM 路由兜底。
  2. 默认执行链压平为 2 跳：前台协调器（`<projectId>:explicit`）可直接扇出 `Worker` 与独立 `Verifier`；后台 `:implicit` 编排层仅在超大型多子图并发拆解场景按需启用。

### 3.2 极简 15–20 个通用原语与正交角色收敛（Q3）

- 问题：13 套 `RoleSurfaceMask`（含 `AUDITOR`/`SUB_AUDITOR`/`SUB_REVIEWER`、`TECH_MASTER`/`SUB_TECH_MASTER`、`DESIGN_AUTHOR`/`DESIGN_READONLY` 等重复派生角色）与 69 个内核工具（外加 `edge.op` 24 个子动作间接层与 `vdag.exec`）显著抬高 schema 体积、模型路由错配率与维护成本。
- 目标改造：
  1. 内核工具从 69 个收敛至 15–20 个高内聚通用原语（对齐 Claude Code / Codex）：文件读/写/编辑、结构化检索、Shell/Exec、Task 与 Checkpoint、Swarm 扇出/引导/停止、结构化 HITL `ask.user`、用户回复/呈报、最小外发通道/MCP 桥接。
  2. 淘汰 `vdag.exec`（`crates/ha-runtime/src/turn_loop/vdag_exec.rs`，762 行），并发调用直接交由前沿模型原生 parallel tool calls 承担。
  3. 淘汰 `edge.op` 间接层（`crates/ha-runtime/src/dispatch/edge_tools.rs`，498 行）及 `crates/ha-config/src/tools.rs:136-221` 的 `render_tool_help_json` 冷发现迂回。
  4. 将 13 套 `RoleSurfaceMask` 收敛为 5–6 个正交基础角色（如 CEO / Coordinator / Orchestrator / Worker / Verifier / Sentinel），原 TechMaster、Design 等差异通过能力位表达而非复制角色掩码。
- 需同步更新/退役的已核验耦合点：
  - `crates/ha-config/src/op_contract_table.rs:1290, 1424-1436`
  - `crates/ha-config/src/tool_display_table.rs:128-129`
  - `crates/ha-config/src/lib.rs:695`
  - `tests/release/step3-high-density-ops-vdag.test.mjs`
  - `tests/fixtures/ui-schema.json`
  - `crates/ha-config/prompts/items/`（同步更新角色提示词切片，保持 SSOT 无重复）

---

## 4. 主线二：运行时边界、后端窄腰、`wasmtime` 移除与插件剥离（Q4 + Q5a + Q5b）

### 4.1 `RuntimeState` 按 Bounded Context 拆锁（Q4a）

- 问题：`crates/ha-runtime/src/lib.rs:138-250` 中单一 `RwLock<RuntimeState>` 塞入 40+ 跨领域可变状态（tasks、queue、inbox、patrol、managed_exec、provider_pool、timers、workspaces、policy_overrides 等），既加剧锁竞争也破坏领域边界。
- 目标改造：
  - 拆分为 6–7 个独立 Bounded Context 状态域：`TaskScheduler`、`MailboxHub`、`ManagedExecPool`、`ProviderRouter`、`PatrolRuntime`（阶段三剥离前过渡）、`WorkspaceRegistry`、`RuntimeConfig`。
  - `KernelRuntime` 退化为薄 Composition Root，仅持有并装配各域句柄。
  - 强制制定并记录跨域锁获取顺序（Lock Ordering），严禁逆序加锁引发死锁。

### 4.2 统一 `ExecutionBackend` 窄腰（Q4b）

- 问题：`crates/ha-runtime/src/turn_loop/stream/http_sse.rs:88-120` 在核心流循环中按名称硬编码 `is_agy_backend`、`is_pi_backend`、`agy_prepared`、`pi_prepared` 与 `StreamStepRoute::AgyBranch`，插件边界泄露进内核主循环。
- 目标改造：
  - 在 `crates/ha-runtime/src/plugins.rs` 扩展统一 `ExecutionBackend` trait（`prepare_turn`、`stream_step`、`steer`、`abort`、`clear_session`）。
  - 原生 HTTP/SSE、`pi_backend`、`agy_backend` 及未来 CLI 后端均作为平等实现接入同一契约，彻底移除 `http_sse.rs` 中的后端名称分支。

### 4.3 移除进程内 `wasmtime` 密封算子层（Q5a）

- 明确边界：本项不放弃 AppSDK 或纯芯片架构。仓库其余约 146 个芯片本身即编译为原生 Rust；仅 4 个协议与预算算子（`wire_encode`、`sse_decode`、`hygiene`、`budget`）额外包裹了进程内 `wasmtime 49` + Cranelift JIT 虚拟机。
- 工程收益：消除重型 `wasmtime` / `cranelift` / `regalloc2` 编译与二进制体积负担（移除 `Cargo.toml:58-78` 的 7 段 `opt-level = 3` 补丁）；消除每次模型请求与 SSE 分片的线性内存 JSON 往返拷贝；规则逻辑零重写，继续由编译期零 I/O 门禁约束。
- 6 项精确移除清单：
  1. `Cargo.toml:25`（`wasmtime = "49.0.4"`）及第 58–78 行 dev profile `opt-level = 3` 补丁。
  2. `crates/ha-operators/src/wasm_chips/`（6 个文件、2,620 行）及调用点：`codec_anthropic.rs:16`、`codec_responses.rs:43,50`、`codec_transport.rs:8,264-396`、`crates/ha-operators/src/lib.rs:56,125-127,297-376`、`subjects/s7_telemetry/stats_op.rs:1009`、`crates/ha-runtime/src/lib.rs:318`、`crates/ha-runtime/src/turn_loop/tool_exec.rs:1053`。
  3. `crates/ha-operators/src/subjects/mod.rs:96, 215-218`（将 4 处 `sealed_chip(...)` 迁移为原生纯芯片注册）。
  4. `crates/ha-operators/tests/wasm_chips_blackbox.rs`（保留全部黑盒行为向量，目标切换为原生 Rust 函数）。
  5. `scripts/install-appsdk-sealed-chips.py`、`scripts/install-ci-tools.sh:5`、`scripts/run-ci.mjs:261`、`tests/release/ci-selection-table.test.mjs:46,63,113`。
  6. `scripts/tools/chip-netlist.py:49,849-886`（清理 `WASM_BRIDGE_HINTS` 与 `wasm_chips` 元数据字段）。

### 4.4 外围业务分级剥离至 `crates/ha-plugins`（Q5b）

- 内核定位：`ha-runtime` 仅保留四大核心执行账本：`Task`、`Ticket`、`AgentInbox`、`ManagedExecJob`。
- 待剥离外围模块（沿用 `qqbot` 已验证的 `crates/ha-runtime/src/plugins.rs` 依赖反转模式）：
  - `crates/ha-runtime/src/bugs.rs`（2,083 行）
  - `crates/ha-runtime/src/patrol_jobs.rs`（2,077 行）+ `crates/ha-runtime/src/patrol_timer_runtime/`（6 个文件、2,134 行）
  - `crates/ha-runtime/src/hot_override.rs`（2,001 行）
- 治理衔接：涉及受控芯片的结构性拆分或迁移须走 `chip-change-gate record-split / verify-split / check` 流程，并同步更新 `crates/ha-config/src/chip_registry.rs` 与 `chip-netlist`，严禁伪造 `BUG-xxx` 占位单。

---

## 5. 主线三：补齐三处持久化与崩溃安全缺口（Q6）

### 5.1 P0：Checkpoint 版本钉扎（`policy_version` + `tool_schema_version`）

- 现状：`crates/ha-types/src/task.rs:318` 定义的 `CheckpointData` 与 `crates/ha-store/src/checkpoint.rs` 尚无策略或工具 schema 版本字段。
- 改造：
  - 在 `CheckpointData` 增加向后兼容的可选字段 `policy_version: Option<String>` 与 `tool_schema_version: Option<String>`（`#[serde(default, skip_serializing_if = "Option::is_none")]`）。
  - 明确跨 OTA 不匹配重放语义：当恢复的 Checkpoint `tool_schema_version` 与当前运行时不一致（例如 Q3 精简前 69 工具的在途任务升级到 15–20 原语运行时），保留摘要与尾步事实，但重置活跃工具声明并注入确定性的 schema 变更说明，禁止继续重放已退役工具名（如 `vdag.exec`、`edge.op`）。

### 5.2 P1：单任务级毒丸隔离（Poison Pill Quarantine）

- 现状：`crates/ha-runtime/src/boot_recovery.rs`（868 行）目前仅有全局 `StartupInferenceGateState`（5 分钟 10 次重启直接挂起全局推理）。
- 改造：补充单任务/单邮箱项级崩溃计数与 `Quarantined` 死信隔离状态，留存完整诊断证据，防止单个损坏或不可收敛任务拖停健康任务或触发全局停摆。

### 5.3 P1：高风险外发工具内核级幂等去重

- 现状：外部副作用幂等主要依赖 `Reconcile-Before-Act` 提示词纪律；在“远端已执行但 `tool.result` 未落盘 WAL”的崩溃窗口存在重复执行风险。
- 改造：仅为高风险外发工具（`qqbot` 发送、`zterm` 远端命令派发、外部 MCP 写操作）增加基于 `tool_call_id` / `idempotency_key` 的轻量 WAL 幂等去重标记；不对普通本地 shell 命令实施重型全量 Transactional Outbox。

---

## 6. 主线四：在线 A/B 黄金评测集（Q7）

- 明确取舍：
  - 不另建常驻 CI 的离线 WAL 回放样本套件；状态机重构安全性继续依靠既有 Rust 单元测试、`boot_recovery` 测试与编译期门禁保障，生产故障 Debug 复盘直接使用现有 `journal.jsonl` 配合新增 `policy_version`。
  - 专门建设 15–20 条真模型在线 A/B 黄金评测集，用于阶段二（Q2/Q3）架构改造前后的实证对比（按重大里程碑手动触发，不阻塞日常小修 CI）。
- 判定与统计标准：
  - 全部任务由外部确定性校验器客观判分（编译、单测、黑盒行为断言），严禁模型自评。
  - 必覆 5 类切片：单文件微修改、多文件特性+测试、故障排查修复、需 `ask.user` 澄清的歧义需求、跨项目/多 Worker 协同。
  - 必采 5 项指标：校验通过率、首响延迟（TTFT / 前置开销）、总编排跳数、工具调用出错率、KV-Cache 命中率（复用 `stats_op` / `model_sample_op`）。
  - 对比要求：遵循交替配对 A/B 实测（`>= 5` 次交替运行），数据不足或无显著区间时判 `inconclusive`，禁止凭体感宣称优化成功。

---

## 7. 三阶段演进路线图与 UI V2 路线图并行关系（Q8）

与 `docs/architecture/ui-v2-react-bff-adr.md` 的解耦关系：
- UI ADR 的 Phase 0–1（`ts-rs`、manifest 扩展、BFF ViewModel 契约）可与本 ADR 阶段一并行推进。
- 阶段一移除 `wasmtime` 后，双线 Rust 编译与测试效率立即共同受益。
- 阶段二收敛工具与角色掩码后，UI BFF ViewModel 的动作掩码与工具展示字段自然瘦身，但对外保持 `apiVersion: "1.1.0"` 兼容。

### 阶段一：编译提速、版本兜底与评测基线

1. 按第 4.3 节 6 项清单移除进程内 `wasmtime` 密封芯片层，实测记录改造前后的干净编译耗时、二进制体积与 SSE 转发延迟。
2. 落地 P0 `CheckpointData` 的 `policy_version` + `tool_schema_version` 落盘与跨 OTA 不匹配处理逻辑。
3. 搭建 15–20 条在线 A/B 黄金评测集并在现有架构上采集基线 A（Baseline A）数据。
- 退出标准：`cargo build --release --bin humanagent-rs` 与 `wasm_chips_blackbox.rs`（原生目标）全绿；Checkpoint 向后兼容单测全绿；Baseline A 指标落盘。

### 阶段二：推理与编排核心升级（A/B 实证）

1. 落地 Q2 确定性会话/任务 intake 绑定优先与默认 2 跳压平（保留 `:implicit` 用于超大型多子图并发）。
2. 落地 Q3 69 工具 -> 15–20 通用原语收敛、淘汰 `vdag.exec` 与 `edge.op`、13 套 `RoleSurfaceMask` 收敛为 5–6 个正交基础角色 + 能力位，同步更新提示词切片、`ui-schema.json` 与 `step3-high-density-ops-vdag.test.mjs`。
3. 在同一黄金评测集上跑候选 B（Candidate B），完成与 Baseline A 的配对 A/B 对比。
- 退出标准：新工具与角色契约测试全绿；在途旧版本 Checkpoint（无新工具 schema）可确定性兼容恢复；A/B 实证确认通过率不退化且延迟/跳数/工具错误率有统计可信改善。

### 阶段三：内核边界、插件剥离与崩溃安全加固

1. 将 `KernelRuntime` 的 `RwLock<RuntimeState>` 拆分为 6–7 个独立 Bounded Context 状态域并文档化跨域锁序。
2. 在 `crates/ha-runtime/src/plugins.rs` 落地统一 `ExecutionBackend` trait，清除 `http_sse.rs` 中 `agy` / `pi` 硬编码分支。
3. 将 `bugs.rs`、`patrol_jobs.rs` + `patrol_timer_runtime/`、`hot_override.rs` 经扩展接口剥离至 `crates/ha-plugins`。
4. 落地 P1 单任务级毒丸隔离（`boot_recovery.rs`）与 P1 高风险外发工具 `tool_call_id` 轻量 WAL 幂等去重（`qqbot` / `zterm` / MCP 写操作）。
5. 同步更新 `AGENTS.md`、`docs/architecture/module-map.md`、`docs/architecture/terminology-and-prompt-architecture.md` 与对应 Skill 文档。
- 退出标准：全量 `cargo test --workspace`、`appsdk verify .`、`chip-change-gate` 与 `verify-humanagent.sh self-proof` 全绿；`ha-runtime` 仅保留四大核心状态账本且与 `ha-plugins` 保持零反向 Cargo 依赖。
