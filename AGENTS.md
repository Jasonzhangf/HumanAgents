# HumanAgent 项目规则

## 项目定位

HumanAgent 是原生 Rust 构建的 Durable Multi-Agent Execution Harness（持久化多智能体执行基座）：内核拥有器官、任务、指令、执行轮次、操作、checkpoint、错误策略与恢复责任；DSH 只是可替换的执行后端。`docs/ui/` 为分层原生 ES Module 呈现层，历史 TS 包已物理消融。

## 唯一 owner

| 职责 | 唯一目录 |
| --- | --- |
| 领域类型、身份常量、状态生命周期与错误契约 | `crates/ha-types` |
| 编译期门禁共享扫描原语 | `crates/ha-compile-gate` |
| 配置解析、角色 Prompt 模板与工具白名单 | `crates/ha-config` |
| 权威 Organ Journal（JSONL）与分层 Checkpoint 索引 | `crates/ha-store` |
| 纯算子层（`code_intel/`、协议编解码、`subjects/` 芯片） | `crates/ha-operators` |
| 运行时状态机、调度、审批、巡检与集群编排 | `crates/ha-runtime` |
| HTTP/SSE 入口、路由、Daemon 与远端节点代理（`humanagent-rs`） | `crates/ha-server` |
| Web 呈现层（仅消费后端 API 投影，无推理逻辑） | `docs/ui/`（运行根 `~/.humanagent/ui/`） |
| 多端原生外壳与共享 bridge | `clients/{macos,android,harmony,shared-bridge}/` |

## 硬约束

- DSH 解耦与唯一运行根：高层不得导入 DSH 身份或日志格式作为真相；`~/.humanagent` 是运行时唯一 root，严禁在仓库内持久化 session、journal、checkpoint、memory 或 lock。Index 可删除重建，Journal 必须权威可校验。
- 表驱动唯一 PDP 与零补丁红线：决策统一由 `appsdk_table_engine`（固定 `rev = c1a255e9`）与零 IO `#[compile_chips(typed)]` 纯芯片裁决；禁止绕表、双写状态机、打补丁、魔法字符串控制流、静默吞错（`let _ =` / `.catch(() => {})`）或自动兜底伪造审批。未表化离散分支须首轮表化收编并删旧分支；框架严格被动，未经显式调用 `ask.user` 不得标为 `requiresHuman = true`。
- 角色职责与跨项目封装：`Explicit` 负责用户交互、简单问答、最小只读查询与零歧义微修改（`<= 2` 个非高风险文件），复杂或多步工程经 `swarm.spawn` 整体交单一 `Implicit` 编排执行；外部可访问颗粒度严格止步于 `<project>:explicit` 与 `global:ceo`，禁止跨项目直连 `:implicit`。
- 只读边界与破坏性拒绝：只读请求严禁升级为写操作；危及宿主机的命令（`diskutil erase*`、`mkfs`、`rm -rf /`、`rm -rf ~`、`dd of=/dev/*`、`chmod -R 777 /`、`tmux kill-server`）必须拒绝。
- 执行权守恒与暂态重试：任务关闭前执行权必须有唯一接收方（`task.close` / `task.handoff` / 交回 `creator_id` / `ask.user`）；暂态错误在同一任务上自动退避重试最多 10 次；`steer` 须产生收拢 checkpoint。
- 本体与单一读写入口：`bugs.jsonl` 仅 `crates/ha-runtime/src/bugs.rs` 读写，`tickets.jsonl` 仅 `crates/ha-runtime/src/tickets.rs` 读写；`Ticket` 仅表达跨项目协作（同项目内部执行与审查用 `Task` / 免子票 `ReviewReceipt`）；`SWARM_DISPATCH_ADMISSION_TABLE` 为唯一准入真源（`ArchiveRequirement::None`，`bugIds` 可选，显式传入非法/关闭/跨项目 ID 一律 Fail-Closed 拒绝）；`turn.end` 与工程验收解耦，仅 `adjudicate_engineering_delivery_acceptance` 驱动成功关单。
- 编译门与冻结芯片：`crates/ha-{operators,runtime,server}/build.rs` 禁止绕表、空冷槽 `CompositeChip<()>`、越权直写与吞错；默认冻结 `crates/ha-operators/src/subjects/*.rs`，改芯片必须先建 Bug、白盒+黑盒双复现并经 `chip-change-gate` 校验，严禁放宽 `build.rs`。
- UI 与外部配置真源：主界面仅呈现用户可读语义阶段与必要信息，不透传内部机械标识；记忆 Agent 只读非破坏性且与主线隔离；RCC `~/.rcc` 为只读外部 Provider 配置真源，不改写不提交凭据。

## 工作边界与临时目录

- 治理校验唯一入口：`appsdk verify .`（`.appsdk/project.json` 为 AppSDK `0.1.0042` 并绑定 `.agents/skills/verify-humanagent/`）。术语映射与提示词 SSOT 见 `docs/architecture/terminology-and-prompt-architecture.md`。
- 新任务使用独占 Git worktree，唯一落盘根为 `/Volumes/extension/playground/humanagent/<slug>-<yyyymmdd>`（通过 `~/.local/bin/wt-new <slug>` 创建）；严禁在仓库内、`/Volumes/extension/worktrees/`、系统盘或 `/tmp` 新建。
- 临时目录硬禁止：严禁在 `/tmp`、`/private/tmp`、`$TMPDIR`（含 `/var/folders`）创建工作树或临时副本，统一使用 `/Volumes/extension/tmp/humanagent/`。
- DSH 源码仅只读参考，禁止写入 `/Volumes/extension/code/dsh`。

## 交付、签名与验收

- 标准交付默认授权：独占 worktree 提交 -> 聚焦测试与验收 -> PR 合并 `main` 并推送 `origin/main`（`~/.local/bin/wt-ship`）。删除、回滚、迁移、force push、清他人 worktree 须单独授权。
- 非暴力重启（OTA 优先）：日常发布通过 `scripts/stage-ota-release.sh`（或 `humanagent-rs daemon stage`）暂存 `releases/pending/`，严禁命令行直接执行 `humanagent-rs daemon restart` 打断长程推理。
- macOS 与 Android 签名固定入口：macOS 客户端/CUA/Daemon OTA 一律走 `scripts/install-macos-signed.sh`（禁 ad-hoc）；Android 安全区、APK v1+v2+v3 签名与 OTA 细则见 `.agents/skills/client-signing-and-ota/SKILL.md`。
- 实证验收：HTTP/CLI 隔离自证走 `.agents/skills/verify-humanagent/scripts/verify-humanagent.sh self-proof`；WebUI 端到端 5 条用户路径验收走 `tests/e2e/mia-mvp-5-gates.mjs`（`pnpm run e2e:mia:rust`）。
