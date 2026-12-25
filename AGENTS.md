# HumanAgent 项目开发与架构规则

## 1. 系统定位与唯一归属（System Identity & Single Owners）

HumanAgent 是原生 Rust 构建的 **Durable Multi-Agent Runtime（持久化多智能体运行时）**。确定性内核掌管预写式事件日志（Append-Only WAL）、单主执行租约（Single-Owner Lease）、冷热分层存储、声明式策略裁决（PDP/PEP Separation）、上下文检查点与崩溃对账恢复；外部 CLI/DSH 仅为可插拔执行后端。受控行业术语与提示词 SSOT 见 `docs/architecture/terminology-and-prompt-architecture.md`。

| 职责域 | 唯一归属目录 |
| --- | --- |
| 领域本体、身份契约、生命周期枚举与预编码 SSE 帧 | `crates/ha-types` |
| 编译期架构门禁共享扫描原语 | `crates/ha-compile-gate` |
| 配置解析、角色 Prompt 切片组装表与工具动作掩码表 | `crates/ha-config` |
| Append-Only WAL（`JsonlStore`）、快照折叠、检查点与冷归档索引回读 | `crates/ha-store` |
| 零 I/O 纯算子层（`code_intel/`、协议编解码、`subjects/` 类型化策略芯片） | `crates/ha-operators` |
| 运行时 PEP 状态机、Run-to-Yield 调度、启动对账、账本压缩与集群编排 | `crates/ha-runtime` |
| 内核外置通道与执行后端插件（`qqbot`、`pi_backend`、`agy_backend`） | `crates/ha-plugins` |
| 原生桌面感知与控制执行器（Computer Use Agent） | `crates/ha-cua` |
| HTTP/SSE 入口、有界重放环、Daemon 与跨机代理（`humanagent-rs`） | `crates/ha-server` |
| Web/WASM 只读呈现层与多端外壳（CQRS 纯投影，零推理逻辑） | `crates/ha-ui`、`docs/ui/`、`clients/` |

## 2. 核心优先与反过度防御工程铁律（Core-First & Anti-Defensive Law）

- **Core-First 直达单一真源**：始终优先在唯一 Owner 模块落地用户明确要求的核心目标，先跑通主干再按需增补；在途非阻断补充不打断当前核心主线。
- **四条反过度防御硬禁令**：（1）**禁止防御性编程**；（2）**禁止契约外防御性校验**；（3）**禁止小概率事件防护仪式**；（4）**用户未交代事项不做**。
- **全局零冗余内部哈希**：除外部标准协议强制要求（如 RFC 7636 OAuth PKCE `S256`）外，严禁自造 SHA-256 文件校验清单、树指纹或内部哈希别名。

## 3. 四大持久化与控制面硬不变量（Durability & Control-Plane Invariants）

- **Append-Only WAL & Tiered Storage**：`~/.humanagent` 为运行期唯一数据根（严禁在仓库内落盘 session、journal、checkpoint、memory 或 lock；DSH 日志不得作为真相）。`JsonlStore` WAL 为唯一权威写模型；内存 `Arc<TaskSnapshot>` COW 快照与月度冷归档索引（`.pack.jsonl` + `.pack.jsonl.idx` O(1) 透明回读）均为可重建派生视图；SSE 增量流统一由预编码 `Bytes` `SseReplayRing`（`sinceSeq` 追平 / `Gap->resync`）分发。
- **Single-Owner Lease, Epoch Fencing & Deterministic Recovery**：任何未终态 `Task` 必有唯一持租方（`current_owner` + 单调 `owner_epoch`），任务关闭前租约须明确移交（`task.close` / `task.handoff` / 交回 `creator_id` / `ask.user`）。后台零启发式代填或自动抢救，仅保留确定性 SESE 启动对账（`boot_recovery`）、同任务有界暂态退避重试（最多 10 次）、硬超时 Fail-Fast 与显式 `InspectStall`；`steer/stop` 须生成收拢 Checkpoint。`External Side-Effect Idempotency (Reconcile-Before-Act)`：外部写操作跨崩溃重放属 At-Least-Once，重试前须带幂等键或先只读核验真实状态。`Poison Pill Quarantine`：超限或反复崩溃/不可收敛任务与邮箱项须隔离止损并留证，禁阻塞健康任务。
- **KV-Cache Prefix Pinning & Context-Pressure Rotation**：运行期严禁人工工具调用次数或步数预算截断，仅以模型标准 `context_window_tokens × compact_threshold_percent` 触发检查点轮转及 `max_tokens` 输出约束；冻结 BP1–BP4 静态前缀，动态消息、唤醒回执与 `$skill` 仅尾部追加。`Four-Tier Cognitive Memory`：严格隔离 `Working` / `Episodic` / `Semantic` / `Procedural` 四层，`AGENTS.md` / `prompts/` / `SKILL.md` 属 Procedural 层禁堆一次性复盘。`Prompt & Policy Replay Compatibility`：跨 OTA 修改提示词、工具契约或状态表必须保障在途检查点兼容重放或版本钉扎。
- **PDP / PEP Separation & Passive HITL**：一切策略统一由 `appsdk_table_engine`（固定 `rev = c1a255e9`）与零 I/O `#[compile_chips(typed)]` 纯芯片（PDP）裁决；严禁绕表分支、双写状态机、空冷槽 `CompositeChip<()>`、魔法字符串控制流或静默吞错（`let _ =` / `.catch(() => {})`）。框架严格被动，未经显式调用 `ask.user` 严禁伪造 `requiresHuman = true`（严格区分内部 Agent 请示与人类 HITL 中断）。

## 4. 分层多智能体拓扑、本体与安全边界（Topology, Ontology & Safety）

- **分层拓扑与跨项目封装**：`Supervision Tree` 经 `Durable Actor Mailbox`（`agent-inbox.json`）驱动分层故障吸收与分级升级：`Front-Stage Interaction Coordinator (<project>:explicit)` 负责单并发人机交互、只读查询与零歧义微修改（`<= 2` 个非高危文件），复杂工程经 `swarm.spawn` 整体移交单一 `Back-Stage DAG Orchestrator (<project>:implicit)` 并发扇出 `Scoped Leaf Worker`；外部可寻址边界严格止步于 `<project>:explicit` 与 `Top-Level Governance Supervisor (global:ceo)`，严禁跨项目直连 `:implicit`。对账与巡检遵循 `Level-Triggered Reconciliation`（按真实状态幂等收敛）。
- **单一账本入口与验收解耦**：`bugs.jsonl` 仅 `crates/ha-runtime/src/bugs.rs` 读写，`tickets.jsonl` 仅 `crates/ha-runtime/src/tickets.rs` 读写。`Ticket` 仅承载跨项目 SLA 协作承诺，同项目执行与核验使用 `Task` + 版本绑定 `ReviewReceipt`（`Version-Bound Verification Attestation`）；`SWARM_DISPATCH_ADMISSION_TABLE` 为唯一 Fail-Closed 准入真源（`bugIds` 可选，非法/跨项目 ID 拒绝）；`turn.end` 与工程验收解耦，仅 `adjudicate_engineering_delivery_acceptance` 驱动成功关单。
- **只读与宿主机安全红线**：只读请求严禁升级为写操作；拒接危及宿主机的命令（`diskutil erase*`、`mkfs*`、`rm -rf /`、`rm -rf ~`、`dd of=/dev/*`、`chmod -R 777 /`、`tmux kill-server`）；主界面不透传内部机械标识；`global:memory` 离线记忆巩固只读隔离；`~/.rcc` 为只读外部 Provider 真源。

## 5. 工作边界、门禁与 Staged Drain OTA 交付

- **编译门与冻结芯片**：唯一治理门禁入口为 `appsdk verify .`（AppSDK `0.1.0044` + `.agents/skills/verify-humanagent/`；表声明遵循 `~/.agents/skills/appsdk-project-governance/references/table-spec.md` `Table Taxonomy v1` 与 `table_tool.py check-standard`）。默认冻结 `crates/ha-operators/src/subjects/*.rs`，修改芯片须先建 Bug、具备白盒+黑盒双复现并经 `chip-change-gate` 校验，严禁放宽 `crates/ha-{config,operators,runtime,server}/build.rs`。
- **独占 Worktree 与临时目录**：新任务必须使用独占 Git worktree（通过 `~/.local/bin/wt-new <slug>` 创建，完成后 `wt-ship` / `wt-clean`），严禁在主仓库内或系统 `/tmp`、`/private/tmp`、`$TMPDIR` 创建工作树或临时副本；测试与验证临时目录统一使用 `/Volumes/extension/tmp/humanagent/`；`/Volumes/extension/code/dsh` 仅只读参考。
- **Staged Drain OTA 与签名验收**：标准交付流为「独占 worktree 提交 -> 聚焦测试与验收 -> 合并 `main` 并推送 `origin/main`」（删除、回滚、迁移、force push 须单独授权）。日常发布一律走 `scripts/stage-ota-release.sh`（`humanagent-rs daemon stage`）暂存 `releases/pending/` 排空切换，严禁直接执行 `humanagent-rs daemon restart` 打断长程推理；macOS 签名固定走 `scripts/install-macos-signed.sh`，Android 签名与 OTA 见 `.agents/skills/client-signing-and-ota/SKILL.md`；实证验收走 `.agents/skills/verify-humanagent/scripts/verify-humanagent.sh self-proof` 与 `pnpm run e2e:ui:v2`（`e2e:mia:rust` 为兼容别名，`pnpm run verify:empirical` 一次跑完）。
