# HumanAgent 持久化运行智能体（Durable Agent）行业术语与提示词架构规范

本文档是 HumanAgent 全仓唯一的**受控行业术语词典（Controlled Vocabulary / Ubiquitous Language）**、**四大持久化运行不变量（Durability Invariants）**与**系统提示词单一归属矩阵（Prompt SSOT Ownership Matrix）**真源。所有开发规则（`AGENTS.md`）、内置技能（`SKILL.md`）与运行期提示词切片（`crates/ha-config/prompts/`）均须以此为准，禁止自造生物隐喻或口语黑话。

## 1. 核心架构定位

HumanAgent 是原生 Rust 构建的 **Durable Multi-Agent Runtime（持久化多智能体运行时）**。确定性内核（Imperative Shell + Declarative PDP）负责预写式事件日志（Append-Only WAL）、单主租约与纪元围栏（Single-Owner Lease & Epoch Fencing）、冷热分层压缩（Ledger Compaction & Indexed Cold Archive）、状态机策略裁决（PDP/PEP Separation）、非法动作空间屏蔽（Invalid Action Masking）以及 KV-Cache 前缀锚定（Prefix Pinning）；大语言模型仅在受控边界内执行开放式意图理解、动态 DAG 编排与工具调用。

## 2. 七大核心域行业标准术语映射表

### 2.1 持久化状态与冷热分层存储（Durable State & Tiered Storage）

| 标准行业术语 | 中文标准译名 | 源码真源 | 已收编/淘汰的旧内部用语 |
| --- | --- | --- | --- |
| Write-Ahead Event Journal (Append-Only WAL) | 预写式追加事件日志 | `crates/ha-store/src/journal.rs`（`JsonlStore`） | 器官日志（Organ Journal） |
| Materialized Snapshot & COW Projection | 物化状态快照与写时复制投影 | `crates/ha-store/src/snapshot.rs`、`Arc<TaskSnapshot>`、`TaskProjectionBytesCache` | 任务热镜像 / 内存快照 |
| Context Checkpoint & Tail Retention | 上下文检查点与尾步保留 | `crates/ha-store/src/checkpoint.rs`、`CheckpointTail` | 历史截断包 / 续接尾巴 |
| Ledger Compaction & Indexed Cold Archive | 账本折叠压缩与索引化冷归档 | `crates/ha-runtime/src/compactor.rs`、`ha-store::archive_pack`（`.pack.jsonl.idx` O(1) 透明回读） | 碎文件打包 / 月度冷备 |
| Monotonic Event Stream & Bounded Replay Ring | 单调序号事件流与有界重放环 | `crates/ha-types/src/sse_frame.rs`（预编码 `Bytes` `SseFrame`、`SseReplayRing`、`sinceSeq` / `Gap->resync`） | 增量 SSE 缓存 |

### 2.2 崩溃恢复、租约围栏与守护进程生命周期（Crash Recovery, Lease Fencing & Daemon Lifecycle）

| 标准行业术语 | 中文标准译名 | 源码真源 | 已收编/淘汰的旧内部用语 |
| --- | --- | --- | --- |
| Deterministic Boot Reconciliation (SESE Recovery) | 确定性启动对账与恢复计划 | `crates/ha-runtime/src/boot_recovery.rs`、`s7_boot_recovery_plan.rs` | 启动自检唤醒 |
| Single-Owner Lease & Epoch Fencing | 单主执行租约与纪元围栏 | `TaskSnapshot::{current_owner, owner_epoch}` | 执行权守恒 |
| Idempotent Delivery Deduplication & Wakeup Relay | 幂等投递去重与唤醒中继 | `delivery_event_id`、`consumed_delivery_ids`、`TaskCategory::WakeupRelay` | 持票唤醒 / 防重回传 |
| Crash-Loop Circuit Breaker (Startup Storm Gate) | 崩溃循环熔断门 | `StartupInferenceGateState`（5 分钟 10 次非计划重启自动挂起推理） | 重启风暴门禁 |
| Staged Drain OTA & LKG Disaster Rollback | 排空暂存热升级与已知良好版本（LKG）回滚 | `crates/ha-operators/src/ota_op.rs`（`PendingReleaseEntry`、`LKG_PROMOTION_TABLE`、`DisasterRollbackState`） | 非暴力重启 / 灾备双备份 |
| External Side-Effect Idempotency & Reconcile-Before-Act | 外部副作用幂等与先核验后执行 | `crates/ha-runtime/src/managed_exec/`、`zterm_bridge.rs`、`qqbot.send`、外部 shell/git 写操作（崩溃重放窗口属 At-Least-Once，重试前须携带幂等键或先只读核验） | 重试补跑 |
| Prompt & Policy Replay Compatibility (Version Pinning / Auto-Upgrade) | 提示词与策略重放版本兼容（版本钉扎 / 自动升级） | `ha_types::task::{CURRENT_POLICY_VERSION="policy-v2", CURRENT_TOOL_SCHEMA_VERSION="tool-schema-v2"}`、`crates/ha-store/src/snapshot.rs`（checkpoint 落盘版本钉扎与不匹配提示）、`crates/ha-server/src/daemon/ota_upgrade.rs` | 升级后旧单兼容 |
| Poison Pill Quarantine & Dead-Letter Isolation | 毒丸任务隔离与死信处置 | `boot_recovery.rs`（单任务级毒丸隔离止损）、`StartupInferenceGateState`、`RETRY_MAX_ATTEMPTS = 10`（反复崩溃或不可收敛任务/消息须隔离止损，禁阻塞同项目健康任务） | 卡死任务 / 坏消息循环 |

### 2.3 事件驱动执行循环与异步作业卸载（Event-Driven Turn Loop & Async Offloading）

| 标准行业术语 | 中文标准译名 | 源码真源 | 已收编/淘汰的旧内部用语 |
| --- | --- | --- | --- |
| Run-to-Yield Actor Loop (Zero-Spin Yield) | 执行至让出循环（零空转等待） | `crates/ha-runtime/src/turn_loop/`、`turn.end` 释放执行槽位并由事件唤醒 | 按需释放 Runtime / 零轮询 |
| Universal Direct Primitives (`tool-schema-v2`) | 通用直调工具原语面 | 20 个通用直调原语（已淘汰 `vdag.exec` 与 `edge.op` / `tool.help` 间接层） | 单轮微 DAG / 13 个 L1 热工具 |
| Sync-to-Async Job Offloading | 同步转异步后台作业卸载 | `crates/ha-runtime/src/managed_exec/`（`>5s` 转 `ManagedExecJob` + `InterruptedByRestart` 对账） | 5s 自动脱管 |
| Bounded Transient Backoff Retry | 有界暂态退避重试 | `RETRY_MAX_ATTEMPTS = 10`（同任务原地退避重试，严禁关单重建根任务） | 同单重试 |
| Non-Destructive Stall Probe & HITL Reminder | 非强杀停滞观测探针与人工提醒升级 | `s7_stall_deadlock_plan::InspectStall`、`DEADLINE_GUARD_TABLE`（零刚性强杀、零启发式自动抢救） | 看门狗抢救 / 刚性硬超时强杀 |

### 2.4 上下文工程与前缀缓存治理（Context Engineering & KV-Cache Governance）

| 标准行业术语 | 中文标准译名 | 源码真源 | 已收编/淘汰的旧内部用语 |
| --- | --- | --- | --- |
| KV-Cache Prefix Pinning & Append-Only Tail | KV 缓存前缀锚定与只追加尾部 | `LiveTurnContext`、`s5_turn_context_plan`（冻结 BP1–BP4 静态前缀） | 温缓存续接 |
| Context-Pressure Checkpoint Rotation | 上下文水位驱动检查点轮转 | `prepare_step_context_budget`（仅按 `context_window_tokens × compact_threshold_percent` 与 `max_tokens` 触发，无人工步数上限） | 步数轮转 / 人工请求预算 |
| Progressive Tool & Skill Disclosure | 工具与技能渐进式披露 | 20 个 `tool-schema-v2` 通用直调原语（已淘汰 `edge.op(action="tool_help")` 与 `vdag.exec` 间接层）+ 用户消息尾追加 `$skill` | 热冷工具面 / 按需加载技能 |

### 2.5 分层多智能体拓扑与契约交接（Hierarchical Actor Topology & Contract Handoff）

| 标准行业术语 | 中文标准译名 | 源码真源 | 已收编/淘汰的旧内部用语 |
| --- | --- | --- | --- |
| Top-Level Governance Supervisor | 全局治理监督器 | `global:ceo`（`role_ceo.md`；跨项目路由、集群治理、两阶段超时仲裁） | 全局 CEO |
| Front-Stage Interaction Coordinator | 前台交互协调器 | `<projectId>:explicit`（`role_explicit.md`；确定性 Intake 优先，单并发人机入口、微改直办、默认 2 跳直接扇出 Worker/Verifier） | 显意识 / 显式 Brain |
| Back-Stage DAG Orchestrator | 后台 DAG 编排器 | `<projectId>:implicit`（`role_implicit.md`；仅用于超大型多子图并发编排、3–5 步熔断拆解与汇聚收口） | 潜意识 / 隐式 Brain |
| Multi-Orchestrator Burst Fan-Out | 多编排器突发并行扇出 | `ProjectConcurrencyConfig::berserk_mode`（允许单条大型需求并行拉起多个 Orchestrator） | 狂暴模式 |
| Scoped Leaf Worker | 作用域隔离执行器 | `SubagentRole::Worker`（`role_worker.md`；受 `writeScope` 约束的单作者执行切片） | 叶子 Worker |
| Supervision Tree & Durable Actor Mailbox | 监督树与持久化 Actor 邮箱 | `global:ceo -> :explicit -> :implicit -> worker` 故障吸收与分级升级链、`crates/ha-runtime/src/inbox.rs`（`agent-inbox.json` 持久化优先级邮箱） | 三桶边界 / 通知收件箱 |
| Cross-Project SLA Commitment (`Ticket` vs. `Task`) | 跨项目契约工单与域内执行任务分离 | `ha-runtime::tickets`（仅跨项目契约） vs. `Task`（同项目内部执行单元） | 内部派票 / 跨项目票据 |
| Mid-Flight Steering & Live DAG Rewiring | 在途引导与动态 DAG 重布线 | `swarm.send(steer\|queue)` -> `swarm.rewire / dependsOn` -> `swarm.stop` | 中途变更三步阶梯 |
| Version-Bound Verification Attestation | 版本绑定独立核验签收 | `deliveryVersion` + `ReviewReceipt` + `Handoff Loop Circuit Breaker`（10 轮上限） | 免子票终审 / 防踢皮球熔断 |

### 2.6 声明式策略控制面与外置插件隔离（Declarative Policy Plane & Out-of-Core Plugins）

| 标准行业术语 | 中文标准译名 | 源码真源 | 已收编/淘汰的旧内部用语 |
| --- | --- | --- | --- |
| PDP / PEP Separation | 策略决策点（PDP）与执行点（PEP）分离 | `appsdk_table_engine` + `#[compile_chips(typed)]`（零 I/O 纯函数 PDP）与 `ha-runtime`（PEP） | 表引擎 + 芯片 |
| Invalid Action Masking | 非法动作空间屏蔽 | `RoleSurfaceMask`、`TurnToolPolicy`（在采样前物理裁剪越权工具） | 角色工具掩码 |
| Fail-Closed Admission Gate | 故障关闭准入门禁 | `SWARM_DISPATCH_ADMISSION_TABLE`、工作区授权路径沙箱 | 准入表拦截 |
| Out-of-Core Channel & Adapter Plugins | 内核外置通道与执行后端插件 | `crates/ha-plugins`（`qqbot`、`pi_backend`、`agy_backend`、`ext_cli_common`、`hot_override`、`patrol_jobs`；经 `ExecutionBackend` / `EdgeGatewayPlugin` / `HotOverridePlugin` / `PatrolPlugin` 窄腰反转；`bugs.rs` 与 `timers.rs`/`watchdog/`/`patrol_sub.rs` 按 `build.rs` G4/G7a 保留内核） | 边缘通道抽离 |

### 2.7 人机回环仲裁、确定性巡检与记忆巩固（HITL Arbitration, Reconciliation & Memory）

| 标准行业术语 | 中文标准译名 | 源码真源 | 已收编/淘汰的旧内部用语 |
| --- | --- | --- | --- |
| Structured HITL Interrupt & Resume | 结构化人机回环中断与恢复 | `ask.user(spec_confirm\|approval_blocker)`（严格区分 `requiresHuman=false` 的内部 Agent 请示） | 挂起等人类审批 |
| Two-Stage HITL Timeout Escalation | 两阶段人机超时仲裁升级 | `HumanTimeoutEscalationStage`（5min 常驻规则匹配/外部提醒 -> 10min 可逆项自主裁决） | CEO 超时接管 |
| Dual-Track Reconciliation Sentinel | 双轨确定性对账哨兵（Level-Triggered Reconciliation Loop） | `global:patrol`（`role_patrol.md`；Track-1 零 Token 脚本探针 + Track-2 增量 `deltaLog` 对账，按真实状态幂等收敛，不依赖边缘事件不丢包） | 巡检哨兵 |
| Offline Episodic-to-Semantic Memory Consolidator | 离线情景到语义记忆巩固器 | `global:memory`（`role_memory.md`；串行单例提炼本体与可复用规则，经 `propose_approval` 入库） | 记忆审计员 |
| Four-Tier Cognitive Memory (CoALA: Working / Episodic / Semantic / Procedural) | 四层认知记忆分层 | `Working`（`LiveTurnContext`）、`Episodic`（`journal.jsonl` + 冷归档）、`Semantic`（`ha-runtime/src/memory`）、`Procedural`（`AGENTS.md`、`crates/ha-config/prompts/`、`SKILL.md`） | 规则与记忆混放 |
| Shadow-Evaluated Hot Prompt Evolution | 影子评测热覆盖自进化 | `crates/ha-plugins/src/hot_override.rs`（`ha-runtime/src/hot_override.rs` 薄代理门面）、`tech_master_evolution.rs`（仅限 `TechMaster` Autonomous Specialist 隔离叠加） | 技术大师进化覆盖层 |

### 2.8 决策表分层：策略 PDP 表 vs 呈现分类表（Presentation Table）

| 标准行业术语 | 中文标准译名 | 源码真源 | 已收编/淘汰的旧内部用语 |
| --- | --- | --- | --- |
| Policy Decision Table (PDP) | 策略决策表 | `ha-operators`（`subjects/`、`fsm/` 与顶层表模块）、`ha-config`、`ha-types` 中承载准入/路由/生命周期/权限判定的 `@table:decisions` | 规则表 / 决策表 |
| Presentation Table | 呈现分类表 | `ha-ui` 的 `UiV2*`、`TaskStatusShortLabel`、`SpaceRoleHeaderState`、`TaskRuntimeWorking`、`TaskCartoonRole`、`UiV2AssetExt`、`UiV2ProviderScope`；`ha-types::task_projection_core` 的 `TaskTimelineBucket` / `TaskAttentionClass` | 展示表 / UI 决策表 |

- Presentation Table 只决定视觉、文案与纯投影分类，不构成策略裁决，**不得**被用作权限、准入或生命周期判定依据；遵守 `ha-ui` 只消费后端投影（CQRS 只读呈现层）的边界。
- Policy Decision Table 由 PEP 单一消费（`appsdk_table_engine::decide / find_rule` 或 `#[compile_chips]`），禁止在 PEP 写同义 `if` 分支。
- 两类表都受 `table_tool.py audit` 与编译门的同一套约束（G1 禁止手工扫表；G7 要求声明 `@table:decisions` 的文件零 IO）；区别只在语义归属，评审与命名按上表区分，避免把 presentation table 当成 PDP 或反过来。

## 3. 四大持久化运行不变量（Durability Invariants）

1. **Storage Invariant（存储分层不变量）**：`JsonlStore` Append-Only WAL 是唯一权威写模型；内存 `Arc<TaskSnapshot>` COW 快照、增量折叠缓存与 `.pack.jsonl.idx` 月度冷归档字节偏移索引均为可随时丢弃重建的派生只读视图（Event Sourcing + CQRS）。
2. **Liveness & Fencing Invariant（活性与租约围栏不变量）**：任何非终态 `Task` 始终有且仅有一个活跃持租方（`current_owner` + 单调 `owner_epoch` CAS 围栏）；依托 `Supervision Tree` 故障隔离与 `Poison Pill Quarantine`（超限或反复崩溃/不可收敛任务须隔离止损，禁阻塞健康任务）保障全局活性；外部写操作跨崩溃重放属 At-Least-Once，须遵守 `External Side-Effect Idempotency / Reconcile-Before-Act`；框架不因静默/墙钟/空转模式刚性强杀任务，仅通过确定性 SESE 启动对账、有界暂态退避重试、只读 `InspectStall` 观测与两阶段 HITL 提醒升级保障可见性与不死锁。
3. **Context & Budget Invariant（上下文与自然水位不变量）**：运行期严禁人工工具调用次数或步数上限截断；仅受模型标准 `context_window_tokens × compact_threshold_percent` 触发 `Context-Pressure Checkpoint Rotation` 及 `max_tokens` 输出约束，一切运行期消息与 `$skill` 注入严格 `Append-Only` 以保护 BP1–BP4 KV-Cache 前缀；严格遵守 `Four-Tier Cognitive Memory` 四层归属（Procedural 层保持精简前缀锚定）与 `Prompt & Policy Replay Compatibility`（跨 OTA 改动须保障在途检查点兼容重放或版本钉扎）。
4. **Control-Plane Invariant（控制面不变量）**：一切状态迁移与权限准入均由零 I/O PDP（`appsdk_table_engine` + `@chip:circuit-pure`）单点裁决；PEP 严禁绕表分支、静默吞错或未经 `ask.user` 伪造 `requiresHuman = true`。

## 4. 提示词单一归属矩阵（Prompt SSOT Ownership Matrix）

每个编译后角色提示词由 `PROMPT_ROLE_COMPOSITION_TABLE`（`crates/ha-config/src/prompt_table.rs`）按顺序拼接原子切片而成。每类规则只允许在一个切片内定义，严禁跨切片复述：

| 提示词切片文件 | 唯一归属规则（Single Source of Truth） | 禁止在其他切片重复的内容 |
| --- | --- | --- |
| `core_identity.md` | Durable Runtime 身份、Core-First 与四条反过度防御纪律、Run-to-Yield 零空转循环、20 个 `tool-schema-v2` 通用直调原语、Progressive Skill Disclosure 与安全硬红线 | 角色特有路由或退出细则 |
| `tools_workspace_write.md` | `Scoped Write Ownership`、`Hard Host-Safety Redlines`、`Sync-to-Async Job Offloading` 与 `External Side-Effect Idempotency (Reconcile-Before-Act)` | 其他切片不再重复宿主机命令黑名单或异步作业卸载规则 |
| `user_relation_explicit_ceo.md` | `user.present` / `user.reply`、Non-Local First（禁 `python3 -m http.server` / `localhost`）、Mandatory Closeout Summary (结束总结)、4-Way Exit Contract、Structured HITL Interrupt（`ask.user`）、QQBot 原路进出 | `role_explicit.md` 和 `role_ceo.md` 不再复述退出矩阵、结束总结或本地服务禁令 |
| `problem_explicit_ceo.md` | 有界暂态退避重试、Version-Bound 交付裁决、Mid-Flight Change Ladder（`steer/queue -> rewire -> stop`）、域内自决与向 `global:ceo` 升级的两条唯一通道 | `role_explicit.md` 和 `role_ceo.md` 不再复述三步变更阶梯或四路退出 |
| `ticket_manage_issuer.md` | Fast Lane vs 同项目工程 `Task`（`bugIds` 可选）vs 跨项目 SLA `Ticket`、单 Orchestrator 默认策略与 `Multi-Orchestrator Burst Fan-Out`（`berserkMode`）、Ticket 生命周期 | `role_explicit.md` 不再重复 `berserkMode` 或 `bugIds` 规则 |
| `role_explicit.md` | `Front-Stage Interaction Coordinator (<projectId>:explicit)` 独有规则：首步标题、微改直办 vs 复杂任务委托单一 `:implicit` Orchestrator、`<goal-patch-pointer>` 追加传播、`Supervision Escalation Boundary`、Worker CUA 委托、单项目定时器与 QQBot 前缀 | 不重复共享交付、变更阶梯或退出矩阵 |
| `role_ceo.md` | `Top-Level Governance Supervisor (global:ceo)` 独有规则：工作区接入与跨项目 SLA Ticket 路由、Two-Stage HITL Timeout Escalation（2×5m）、`user.habits_save`、主动告警、全局任务分流（直办 vs 规格确认后交 `global:implicit`）、多机租约（`active_ceo` / `local_president`）与全局单例 | 不重复共享交付、变更阶梯或退出矩阵 |
| `role_implicit.md` | `Back-Stage DAG Orchestrator (<projectId>:implicit)` 独有规则：Hard 3–5 Step Circuit Breaker、单轮并发扇出、Mid-Flight Change Ladder、L0 直闭与 L2 Version-Bound `ReviewReceipt` 收口 | `board_monitor_implicit.md` 不再复述变更阶梯 |
| `board_monitor_implicit.md` | 事件驱动唤醒消费（免冗余 `swarm.list`/`swarm.read`）、`<unread-inbox>` 内核自动领单、Live DAG 扇出与 Zero-Spin Yield | 不再复述 Mid-Flight Change Ladder |

## 5. 编译期提示词预算与卫生门禁

`PROMPT_ROLE_COMPOSITION_TABLE` 与 `STANDALONE_PROMPT_TABLE` 声明角色提示词与独立提示词的静态字节上限，`crates/ha-config/build.rs` 与 `crates/ha-config/tests/lean_role_contract.rs` 在编译与测试期强制校验：

| 角色 ID | 行业标准角色名 | 编译产物 | `max_compiled_bytes` |
| --- | --- | --- | --- |
| `ceo` | Top-Level Governance Supervisor | `ceo.md` | 14,200 |
| `explicit` | Front-Stage Interaction Coordinator | `explicit.md` | 14,200 |
| `implicit` | Back-Stage DAG Orchestrator | `implicit.md` | 9,600 |
| `tech_master` | Autonomous Specialist Mode | `tech_master.md` | 11,200 |
| `worker` | Scoped Leaf Execution Worker | `worker.md` | 5,900 |
| `patrol` | Dual-Track Reconciliation Sentinel | `patrol.md` | 6,000 |
| `reviewer` | Independent Verification Reviewer | `reviewer.md` | 5,200 |
| `memory` | Offline Memory Consolidator | `memory.md` | 4,700 |
| `auditor` | Independent Deep Audit Agent | `auditor.md` | 4,200 |

额外静态卫生门禁：
- 仓库根 `AGENTS.md` 字符数 `<= 6,000`（防止在任何角色上下文下发生运行期静默截断）。
- `.agents/skills/` 与 `crates/ha-config/skills/` 零重名（单一真源）。
- `crates/ha-config/prompts/*.md` 全部纳入 `STANDALONE_PROMPT_TABLE`（`boot_graph_check <= 1,300B`、`dead_upstream_audit <= 1,700B`、`dead_upstream_cleanup <= 850B`、`tech_master_periodic_retrospective <= 1,900B`）。
- `prompts/items/*.md` 单行长度 `<= 700` 字节；内置 Skill L0 `description` 长度 `<= 165` 字符。
