# HumanAgent 行业术语映射与提示词架构规范

本文档定义 HumanAgent 内部概念对应的行业标准术语、提示词切片的单一归属矩阵（SSOT）以及编译期静态字节预算门禁。

## 1. 核心架构定位

HumanAgent 是一个原生 Rust 构建的 Durable Multi-Agent Execution Harness。确定性内核负责事件日志、策略裁决、状态机、权限边界和 KV-Cache 前缀稳定性；LLM 只在受控边界内执行开放式意图理解、动态分解和工具调用。

## 2. 内部术语到行业术语对照表

| HumanAgent 内部术语 | 推荐行业标准术语 | 源码真源 / 说明 |
| --- | --- | --- |
| 器官式长程 Harness | Durable Execution Harness / Modular Agent Runtime | `README.md`、`crates/ha-*`；支持崩溃重放与跨会话恢复 |
| 显意识 / 显式 Brain (`:explicit`) | Front-Stage Interaction Coordinator / User-Facing Router | `role_explicit.md`；单并发人机入口、微修改直办、复杂任务委托 |
| 潜意识 / 隐式 Brain (`:implicit`) | Back-Stage Execution Orchestrator / Swarm Supervisor | `role_implicit.md`；动态任务分解与并发 Worker 扇出 |
| 全局 CEO (`global:ceo`) | Top-Level Governance Supervisor | `role_ceo.md`；跨项目路由、集群资源治理与两阶段超时仲裁 |
| 技术大师 (`TechMaster`) | Autonomous Specialist Mode | `role_tech_master.md`；交互代理的专家运行模式，含影子评测进化 |
| 芯片 (`Chip` / `#[compile_chips(typed)]`) | Pure Deterministic Operator / Typed Policy Circuit | `crates/ha-operators/src/subjects/`；零 I/O 纯函数决策单元 |
| 唯一表引擎 (`appsdk_table_engine`) | Declarative Policy Decision Point (PDP) | `global-table-convergence-plan.md`；与运行时 PEP 严格分离 |
| 角色工具掩码 (`RoleSurfaceMask`) | Invalid Action Masking | `crates/ha-config/src/op_contract_table.rs`；在动作空间屏蔽非法动作 |
| 执行权守恒 (`current_owner`) | Single-Owner Liveness Invariant | `execution-authority-dag.md`；未终态任务始终有唯一活跃驱动方 |
| 防踢皮球熔断 | Handoff Loop Circuit Breaker | `execution-authority-dag.md`；防止 Agent 对之间无限循环交接 |
| 狂暴模式 (`berserkMode`) | Multi-Orchestrator Burst Fan-Out Mode | `tail.rs`；允许单条大型需求拆出多个并行 Lead |
| 温缓存续接 (`LiveTurnContext`) | Warm KV-Cache Prefix Pinning / Append-Only Context | `prefix.rs`；冻结静态前缀并保护 BP1–BP4 缓存断点 |
| 免子票 `ReviewReceipt` | Version-Bound Independent Verification Attestation | `review_op/`；绑定 `deliveryVersion` 的只读独立签发证明 |
| 记忆审计员 (`global:memory`) | Offline Episodic-to-Semantic Memory Consolidator | `role_memory.md`；对应 CoALA 认知架构的记忆巩固流程 |
| 巡检哨兵 (`global:patrol`) | Hybrid Deterministic-First Watchdog / Reconciliation Loop | `role_patrol.md`；Track-1 零 Token 脚本探测 + Track-2 异常唤醒 |
| 5s 自动脱管 (`ManagedExecJob`) | Sync-to-Async Continuation / Detached Job Offloading | `tools_workspace_write.md`；长命令转异步作业并释放槽位 |
| 单轮微 DAG (`vdag.exec`) | Intra-Turn Micro-DAG / Batched Tool Execution Plan | `core_identity.md`；单轮组合依赖工具调用以减少往返延迟 |
| 按需技能与热工具面 | Progressive Disclosure | `build.rs`、`ROLE_TOOL_SURFACE_BUDGET_TABLE`、`SKILL.md` |
| `Organ Journal` 与 `Board` 投影 | Event Sourcing + CQRS | `ha-store`（权威写模型）与 `docs/ui/`（可重建只读投影） |
| `ask.user` 挂起与续跑 | Human-in-the-Loop (HITL) Interrupt / Resume | `execution-authority-dag.md`；结构化等待人类选择并恢复原任务 |

## 3. 提示词单一归属矩阵（SSOT Ownership Matrix）

每个编译后角色提示词由 `PROMPT_ROLE_COMPOSITION_TABLE`（`crates/ha-config/src/prompt_table.rs`）按顺序拼接切片而成。每一类规则只允许在一个切片内定义，禁止跨切片重复：

| 提示词切片文件 | 唯一归属规则（Single Source of Truth） | 禁止在其他切片重复的内容 |
| --- | --- | --- |
| `core_identity.md` | 系统身份、核心优先与反过度防御原则、`vdag.exec`、按需加载技能、安全底线 | 角色特有路由与退出细则 |
| `user_relation_explicit_ceo.md` | `user.present` 与 `user.reply`、Non-Local First（禁 `python3 -m http.server` / `localhost`）、Mandatory Closeout Summary (结束总结)、4-Way Exit Contract、Peer Voice、QQBot Where-In Where-Out | `role_explicit.md` 和 `role_ceo.md` 不再复述退出矩阵、结束总结或本地服务禁令 |
| `problem_explicit_ceo.md` | 同任务重试、交付裁决、Mid-Flight Change Ladder（`steer` -> `rewire` -> `stop`）、本地自决与向 `global:ceo` 升级的两条唯一通道 | `role_explicit.md` 和 `role_ceo.md` 不再复述三步变更阶梯或四路退出 |
| `ticket_manage_issuer.md` | Fast Lane vs 同项目工程（`bugIds` 可选）vs 跨项目 Ticket、单 Lead 默认策略与 `berserkMode`、Ticket 生命周期 | `role_explicit.md` 不再重复 `berserkMode` 或 `bugIds` 规则 |
| `role_explicit.md` | `<projectId>:explicit` 独有规则：首步标题、微修改直办 vs 复杂任务交单一 Implicit Lead、`<goal-patch-pointer>` 传播、3-Bucket 边界、CUA 委托、单项目定时器与 QQBot 前缀 | 不重复共享交付、变更阶梯或退出矩阵 |
| `role_ceo.md` | `global:ceo` 独有规则：工作区接入与跨项目路由、两阶段 5 分钟超时仲裁、`user.habits_save`、主动 `qqbot.send`、全局任务（简单直办 vs 复杂规格对齐后交 `global:implicit`）、多机与全局单例 | 不重复共享交付、变更阶梯或退出矩阵 |
| `role_implicit.md` | `<projectId>:implicit` 独有规则：3–5 步熔断、单轮并行扇出、Mid-Flight Change Ladder、L0 直闭与 L2 收口审查 | `board_monitor_implicit.md` 不再复述变更阶梯 |
| `board_monitor_implicit.md` | 事件优先消费（免冗余 `swarm.list`/`swarm.read`）、`<unread-inbox>` 自动领单、下游调度与零轮询让出 | 不再复述 Mid-Flight Change Ladder |

## 4. 编译期提示词预算与卫生门禁

`PROMPT_ROLE_COMPOSITION_TABLE` 与 `STANDALONE_PROMPT_TABLE` 分别声明角色提示词和独立任务提示词的字节上限。`crates/ha-config/build.rs` 在编译期执行硬断言，超限直接编译失败。

| 角色 ID | 编译产物 | `max_compiled_bytes` | 说明 |
| --- | --- | --- | --- |
| `ceo` | `ceo.md` | 14,200 | 当前约 12.3 KB（基线 22.8 KB） |
| `explicit` | `explicit.md` | 14,200 | 当前约 12.3 KB（基线 23.2 KB） |
| `implicit` | `implicit.md` | 9,600 | 当前约 8.3 KB（基线 12.5 KB） |
| `tech_master` | `tech_master.md` | 11,200 | 当前约 9.7 KB（基线 18.4 KB） |
| `worker` | `worker.md` | 5,900 | 当前约 5.1 KB（基线 8.0 KB） |
| `patrol` | `patrol.md` | 6,000 | 当前约 5.2 KB（基线 7.3 KB） |
| `reviewer` | `reviewer.md` | 5,200 | 当前约 4.5 KB（基线 6.0 KB） |
| `memory` | `memory.md` | 4,700 | 当前约 4.1 KB（基线 5.6 KB） |
| `auditor` | `auditor.md` | 4,200 | 当前约 3.6 KB（基线 5.2 KB） |

| 独立提示词 ID | 文件 | `max_bytes` | 说明 |
| --- | --- | --- | --- |
| `boot_graph_check` | `prompts/boot_graph_check.md` | 1,300 | 当前 1,061 B |
| `dead_upstream_audit` | `prompts/dead_upstream_audit.md` | 1,700 | 当前 1,386 B |
| `dead_upstream_cleanup` | `prompts/dead_upstream_cleanup.md` | 850 | 当前 656 B |
| `tech_master_periodic_retrospective` | `prompts/tech_master_periodic_retrospective.md` | 1,900 | 当前 1,553 B（原 3,497 B） |

`crates/ha-config/tests/lean_role_contract.rs` 额外锁死以下卫生门禁：
- 仓库根 `AGENTS.md` 字符数 `<= 6,000`（防止在任何角色下发生运行期静默截断）。
- `.agents/skills/` 与 `crates/ha-config/skills/` 零重名（单一真源）。
- `crates/ha-config/prompts/*.md` 全部纳入 `STANDALONE_PROMPT_TABLE`（零未纳管孤儿提示词）。
- `prompts/items/*.md` 单行长度 `<= 700` 字节（防止超长段落引发 Lost in the Middle）。
- 内置 Skill L0 `description` 长度 `<= 165` 字符（保护静态前缀 Token 预算）。
