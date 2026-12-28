# HumanAgent 项目开发与架构规则

## 1. 系统定位与唯一归属（System Identity & Single Owners）

HumanAgent 是原生 Rust 构建的 **Durable Multi-Agent Runtime（持久化多智能体运行时）**。确定性内核掌管预写式事件日志（Append-Only WAL）、单主执行租约（Single-Owner Lease）、冷热分层存储、声明式策略裁决（PDP/PEP Separation）、上下文检查点与崩溃对账恢复；外部 CLI/DSH 仅为可插拔执行后端。受控行业术语与提示词 SSOT 见 `docs/architecture/terminology-and-prompt-architecture.md`。

| 职责域 | 唯一归属目录 |
| --- | --- |
| 领域本体、身份契约、生命周期枚举与预编码 SSE 帧 | `crates/ha-types` |
| 编译期架构门禁共享扫描原语 | `crates/ha-compile-gate` |
| 配置解析、角色 Prompt 切片组装表与工具动作掩码表 | `crates/ha-config` |
| Append-Only WAL（`JsonlStore`）、快照折叠、检查点与冷归档索引回读 | `crates/ha-store` |
| 零 I/O 纯算子层（`code_intel/`、原生协议编解码与 `subjects/` 类型化纯芯片；无进程内 `wasmtime`） | `crates/ha-operators` |
| 运行时 PEP 状态机、7 个 Bounded Context 锁（L1–L7）、Run-to-Yield 调度、启动对账、账本压缩与集群编排 | `crates/ha-runtime` |
| 内核外置通道、统一 `ExecutionBackend` 与外围插件（`qqbot`、`pi_backend`、`agy_backend`、`hot_override`、`patrol_jobs`） | `crates/ha-plugins` |
| 原生桌面感知与控制执行器（Computer Use Agent） | `crates/ha-cua` |
| HTTP/SSE 入口、有界重放环、Daemon 与跨机代理（`humanagent-rs`） | `crates/ha-server` |
| Web/WASM 只读呈现层与多端外壳（CQRS 纯投影，零推理逻辑） | `crates/ha-ui`、`docs/ui/`、`clients/` |

## 2. 核心优先与反过度防御工程铁律（Core-First & Anti-Defensive Law）

- **Core-First 直达单一真源**：始终优先在唯一 Owner 模块落地用户明确要求的核心目标，先跑通主干再按需增补；在途非阻断补充不打断当前核心主线。
- **四条反过度防御硬禁令**：（1）**禁止防御性编程**；（2）**禁止契约外防御性校验**；（3）**禁止小概率事件防护仪式**；（4）**用户未交代事项不做**。
- **全局零冗余内部哈希**：除外部标准协议强制要求（如 RFC 7636 OAuth PKCE `S256`）外，严禁自造 SHA-256 文件校验清单、树指纹或内部哈希别名。

## 3. 四大持久化与控制面硬不变量（Durability & Control-Plane Invariants）

- **Append-Only WAL & Tiered Storage**：`~/.humanagent` 为运行期唯一数据根（严禁在仓库内落盘 session、journal、checkpoint、memory 或 lock；DSH 日志不得作为真相）。`JsonlStore` WAL 为唯一权威写模型；内存 `Arc<TaskSnapshot>` COW 快照与月度冷归档索引（`.pack.jsonl` + `.pack.jsonl.idx` O(1) 透明回读）均为可重建派生视图；SSE 增量流统一由预编码 `Bytes` `SseReplayRing`（`sinceSeq` 追平 / `Gap->resync`）分发。
- **Single-Owner Lease, Epoch Fencing & Deterministic Recovery**：任何未终态 `Task` 必有唯一持租方（`current_owner` + 单调 `owner_epoch`），任务关闭前租约须明确移交（`task.close` / `task.handoff` / 交回 `creator_id` / `ask.user`）。框架不理解语义，严禁基于静默时长、墙钟时长上限、待验收空闲时长、孤儿等待时长或重启/工具调用空转模式刚性判失败或强杀任务；仅保留确定性 SESE 启动对账（`boot_recovery`）、同任务有界暂态退避重试（最多 10 次）、只读观测 `InspectStall`、两阶段人工提醒升级及显式人类 `stop`；`steer/stop` 须生成收拢 Checkpoint。`External Side-Effect Idempotency (Reconcile-Before-Act)`：高风险外部写工具（`qqbot`/`zterm`/MCP 写操作）基于 `tool_call_id` 写入轻量 WAL 幂等去重记录，跨崩溃重放前先核验真实状态。`Poison Pill Quarantine`：`boot_recovery` 实施单任务级毒丸隔离止损并留证，禁阻塞同项目健康任务。
- **KV-Cache Prefix Pinning & Context-Pressure Rotation**：运行期严禁人工工具调用次数或步数预算截断，仅以模型标准 `context_window_tokens × compact_threshold_percent` 触发检查点轮转及 `max_tokens` 输出约束；冻结 BP1–BP4 静态前缀，动态消息、唤醒回执与 `$skill` 仅尾部追加。`Four-Tier Cognitive Memory`：严格隔离 `Working` / `Episodic` / `Semantic` / `Procedural` 四层，`AGENTS.md` / `prompts/` / `SKILL.md` 属 Procedural 层禁堆一次性复盘。`Prompt & Policy Replay Compatibility`：Checkpoint 落盘钉扎 `policy_version`（`policy-v2`）与 `tool_schema_version`（`tool-schema-v2`），跨 OTA 变更保障在途检查点兼容重放。
- **PDP / PEP Separation & Passive HITL**：一切策略统一由 `appsdk_table_engine`（固定 `rev = c1a255e9`）与零 I/O `#[compile_chips(typed)]` 原生纯芯片（PDP）裁决；`KernelRuntime` 按 7 个 Bounded Context 拆锁（`L1 config -> L2 workspaces -> L3 scheduler -> L4 mailbox -> L5 exec_pool -> L6 provider -> L7 patrol`），外部后端经统一 `ExecutionBackend` 窄腰挂载；严禁绕表分支、双写状态机、空冷槽 `CompositeChip<()>`、魔法字符串控制流或静默吞错（`let _ =` / `.catch(() => {})`）。框架严格被动，未经显式调用 `ask.user` 严禁伪造 `requiresHuman = true`。

## 4. 分层多智能体拓扑、本体与安全边界（Topology, Ontology & Safety）

- **分层拓扑与工具面**：确定性 Intake 优先，`Front-Stage Interaction Coordinator (<project>:explicit)` 负责单并发人机交互、微改直办及默认 2 跳直接扇出 Worker/Verifier，`:implicit` 仅留给超大型多子图并发；外部可寻址边界严格止步于 `<project>:explicit` 与 `global:ceo`。工具面收敛为 `tool-schema-v2` 20 个通用直调原语（淘汰 `vdag.exec` 与 `edge.op`/`tool.help` 间接层）。对账与巡检遵循 `Level-Triggered Reconciliation`。
- **单一账本入口与插件边界**：`bugs.jsonl`（受 `ha-runtime/build.rs` G4 约束）与 `tickets.jsonl` 仍由内核 `ha-runtime/src/{bugs,tickets}.rs` 唯一读写；`hot_override` 与 `patrol_jobs`（4,072L）已剥离至 `ha-plugins`（内核仅留薄代理门面，`watchdog/`/`timers.rs`/`patrol_sub.rs` 受 G7a 与核心锁序约束保留内核）。`Ticket` 仅承载跨项目 SLA 协作承诺，同项目核验使用 `Task` + `ReviewReceipt`；`turn.end` 与工程验收解耦，仅 `adjudicate_engineering_delivery_acceptance` 驱动成功关单。
- **全局 UI 设计规范**：任何界面改动前必须先读根目录 `DESIGN.md`（全界面视觉与交互规范），改后按 `@google/design.md lint DESIGN.md` 校验，并以其审计和约束现有 UI。
- **只读与宿主机安全红线（唯一硬拦截边界）**：框架仅对危及宿主机的危险命令（`diskutil erase*`、`mkfs*`、`rm -rf /`、`rm -rf ~`、`dd of=/dev/*`、`chmod -R 777 /`、`tmux kill-server`）、敏感凭证路径（`~/.ssh`/`~/.aws`/`~/.gnupg`）、WAL 并发 CAS 冲突与物理上下文窗口执行硬拦截；工作流、验收回执、Bug/Ticket 关单、表单字段、`write_scope` 子路径、纯文本退出合同、评审轮次与重试次数均采用非阻断软化引导，不刚性拦截或强杀任务。主界面不透传内部机械标识；`global:memory` 离线记忆巩固只读隔离；`~/.rcc` 为只读外部 Provider 真源。

## 5. 工作边界、门禁与 Staged Drain OTA 交付

- **编译门与冻结芯片**：唯一治理门禁入口为 `appsdk verify .`（AppSDK `0.1.0044` + `.agents/skills/verify-humanagent/`；表声明遵循 `~/.agents/skills/appsdk-project-governance/references/table-spec.md` `Table Taxonomy v1` 与 `table_tool.py check-standard`）。默认冻结 `crates/ha-operators/src/subjects/*.rs`，修改芯片须先建 Bug、具备白盒+黑盒双复现并经 `chip-change-gate` 校验，严禁放宽 `crates/ha-{config,operators,runtime,server}/build.rs`。
- **三层演化与慢进化基座门禁**：Tier 1 基座文件（`config/slow-evolution-bedrock.json` 或含 `// @evolution:slow-bedrock` 标记）默认封存，仅限显式 `BUG-...` 缺陷修复或 `BEDROCK_DEFECT_APPROVED=1` 修改，由 `node scripts/slow-evolution-gate.mjs` 强制校验；数值参数优先走热重载 `BedrockTunables`，改后通过 `scripts/stage-ota-release.sh --seal-bedrock` 重新封存。
- **独占 Worktree 与临时目录**：新任务必须使用独占 Git worktree（通过 `~/.local/bin/wt-new <slug>` 创建，完成后 `wt-ship` / `wt-clean`），严禁在主仓库内或系统 `/tmp`、`/private/tmp`、`$TMPDIR` 创建工作树或临时副本；测试与验证临时目录统一使用 `/Volumes/extension/tmp/humanagent/`；`/Volumes/extension/code/dsh` 仅只读参考。
- **Staged Drain OTA 与签名验收**：标准交付流为「独占 worktree 提交 -> 聚焦测试与验收 -> 合并 `main` 并推送 `origin/main`」（删除、回滚、迁移、force push 须单独授权）。日常发布一律走 `scripts/stage-ota-release.sh`（`humanagent-rs daemon stage`）暂存 `releases/pending/` 排空切换，严禁直接执行 `humanagent-rs daemon restart` 打断长程推理；macOS 签名固定走 `scripts/install-macos-signed.sh`，Android 签名与 OTA 见 `.agents/skills/client-signing-and-ota/SKILL.md`；实证验收走 `.agents/skills/verify-humanagent/scripts/verify-humanagent.sh self-proof` 与 `pnpm run e2e:ui:v2`（`e2e:mia:rust` 为兼容别名，`pnpm run verify:empirical` 一次跑完）。
