# HumanAgent 项目规则

## 项目定位

HumanAgent 是独立的长程器官式 Harness。它拥有器官、任务、指令、执行轮次、操作、checkpoint、错误策略和恢复责任；DSH 只是可替换的执行后端。

当前项目处于 `MVP-IMPLEMENTATION`：用户已批准 MVP；生产推理与运行时内核为原生 Rust 工作区 `crates/ha-*`（`humanagent-rs`），`docs/ui/` 为分层原生 ES Module 前端呈现层（`api/`、`state/`、`operators/`、`components/`、`views/`），历史 TS 双写冗余包已物理消融。DSH 仍只是可替换执行后端；MVP 不接 DSH provider。

## 唯一 owner

- 领域类型、身份常量、状态生命周期与错误契约：`crates/ha-types`。
- 编译期门禁共享扫描原语（`collect_rs_files`、手动扫表/吞错检查）：`crates/ha-compile-gate`，由 `ha-operators`、`ha-runtime`、`ha-config` 的 `build.rs` 共用。
- 配置解析与外部化配置资源（`loader/`、`schema.rs`、`skills.rs`）、角色 Prompt 模板与工具白名单：`crates/ha-config`（`prompts/*.md`）。
- 权威 Organ Journal（JSONL）与分层 Checkpoint 索引：`crates/ha-store`。
- 纯算子层（`checkpoint_op`、`code_intel/`、`context_op`、`projection_op`、`intake_op`、`retry_op`、`task_ops`、`tool_ops/`、`web_search_op/`、`codec_responses`、`codec_anthropic`）：`crates/ha-operators`；Responses 与 Anthropic 保持独立协议实现（`code_intel/` 承载代码智能检索算子与源码分析引擎）。
- 运行时核心状态机与编排骨架（`dispatch/`、`turn_loop/`、`task_lifecycle/`、`escalation/`、`patrol_timer_runtime/`、`browser_bridge/`、`cluster/`、`memory/`、`agy_backend/`、`web_search/`、`workspace/`）：`crates/ha-runtime`。
- HTTP/SSE 入口与静态前端资源托管、路由、Daemon 生命周期与远端节点代理（`routes/`、`daemon/`、`node_proxy/`；`lib.rs` 的 router builder 为唯一 HTTP 组装入口）：`crates/ha-server`（二进制 `humanagent-rs`）。
- 多端共享协议 v1（bootstrap 与 native bridge 语义）：由 `docs/ui/api/bridge.js` 与各端原生薄桥对齐。
- 前端呈现与交互（仅消费后端 API 投影，无直接推理逻辑）：`docs/ui/`（部署运行时目录 `~/.humanagent/ui/`）。
- 原生平台外壳：`clients/macos/`、`clients/android/`、`clients/harmony/`；平台共用的 JS/native bridge 与协议向量：`clients/shared-bridge/`。

## 硬约束

- 高层设计必须可脱离 DSH；高层不得导入 DSH 的 `SessionId`、事件类型或日志格式作为自身身份和状态。
- UI 必须可在没有 DSH 的情况下呈现 Organ/Task/Cycle/Checkpoint/Attention；DSH WebUI 只能作为可选的视觉实现或执行细节面。
- 开发仓库只承载源码、文档和测试；`~/.humanagent` 是项目 runtime 的唯一 root（显式 agent）。禁止在 project workspace 中持久化 session、journal、checkpoint、index、artifact、memory、user profile 或 runtime lock。
- Organ Journal 决定任务状态和恢复责任；DSH Session Log 只证明模型请求、工具调用和具体执行过程。两者不得互相冒充。
- 控制面与业务 payload 分离。retry、degrade、steer、continuation、health、debug、checkpoint 等控制真相不得写入请求/响应业务字段、metadata 或日志后再重建。
- 根因治理、表驱动 FSM 与零补丁红线（实施、独立审查与显式审批通用强制条款）：决策声明由各业务唯一 owner 维护；统一求值依赖为 AppSDK Table Engine v1（Rust crate `appsdk-table-engine`，导入 `appsdk_table_engine`），HumanAgent 仅做类型适配。禁止本地或表私有的匹配、授权、迁移裁决、预选与二次改判。正式来源、固定版本、CLI 和验收约定见 [全局表收敛计划](docs/architecture/global-table-convergence-plan.md#表规则的唯一求值边界)。统一操作入口 `POST /api/op/{resource}/{id}` 与前端 `docs/ui/operators/op-table.js` 只消费服务端投影，不另行裁决。任何缺陷修复必须直击唯一 owner 与架构根因，严禁使用绕过（bypass）、打补丁（band-aid）、魔法字符串/中文前缀控制流、脱离状态生命周期的静态全局缓存、静默吞错（`let _ =` / `.catch(() => {})`）或临时兜底掩盖问题。凡缺陷修复或改动触及尚未表化/未芯片化的离散状态或策略分支，首轮必须一次性将受影响路径重构为唯一 `appsdk_table_engine` 声明式规则表与零 IO `#[compile_chips(typed)]` 纯芯片电路（运行时只留 IO、锁与持久化薄壳）并物理消融旧分支，严禁先打命令式补丁、二轮再重构。独立 Reviewer 审查发现补丁式绕过或双写状态机时必须直接判定 `verdict="rejected"` 打回重修；显式 Agent 与 CEO 在验收及审批环节同样必须执行本红线，严禁批准或放行任何补丁式修复。
- 严禁兜底与被动框架红线（内部自决、严禁自动转换）：HumanAgent 全局默认依靠显式设计而非兜底，无明确设计时错就错，严禁在投影层（`projection.rs`）、轮次收尾（`http_sse.rs`）、依赖调度（`task_lifecycle`）、工具执行（`tool_exec.rs`）、选项归一化（`escalation_op.rs`）或前端选择器（`status-selector.js`）编写兜底逻辑、伪造 `PendingApproval`、自动补全默认文案/可点击选项或把未收口/报错自动转换为审批。框架严格被动：只透传明确决策并校验明确合同，不明确的决策与契约违约直接显式报错（`task.failed` / 工具报错）；内部事项由显式 Agent 自主决定，未经显式 Agent / CEO 显式调用 `ask.user`（或明确 `approval.escalate` 至 `human`）并手动填写内容的事项，绝不得标记 `requiresHuman = true` 或进入人类审批界面。
- `steer` 只能启动标准停止 operation；取消模型请求不等于停止完成。停止必须有收拢 checkpoint 和实际副作用结果。
- 后台错误默认分层处置、局部降级并保留恢复责任；前台错误立即反馈。降级不能降低权限、正确性或验收标准。
- 偶发或暂态错误必须自动重试，最多 10 次退避重试；10 次后仍失败才向用户显式暴露错误。重试必须保持同一任务语义，不得另起新任务或丢失原任务上下文。
- 恢复状态必须准确且可独立读取；上下文窗口和汇报窗口可以有界淘汰。摘要不能代替恢复状态。
- 显式 Brain 职责边界：显式 Brain 负责用户交互与编排。可基于已有信息回答简单问题、做最小只读查询、处理零歧义微修改（`<= 2` 个非高风险文件）、查询进度、处理业务档案和验收回传。复杂或多步骤工程任务通过 `swarm.spawn` 整体交给唯一 Implicit Leader，在途任务按原任务更新。执行中途需要用户输入时，显式 Brain 做 relay：把问题交回用户，并将回答回传以继续执行。显式 Brain 与隐式 Brain 各有责任区间，不得越权。新建任务表单的提交本身就是用户对该新任务的确认，显式 Brain 在同一次提交处理中整理并按 FIFO 投递 `RequirementEnvelope`，不再要求第二次确认。已有任务的目标、范围或处理方式变更仍须单独确认。隐式 Brain 负责分类队列、运行任务更新、资源准入和 Pipeline 创建。steer/停止/权限撤销等控制命令不得混入业务需求队列或 task payload。Web search 只是旁支优化，不是交付主线。
- 跨项目封装红线（外部颗粒度边界）：外部可访问与管理的颗粒度严格止步于项目的 `<project>:explicit`（及全局 `global:ceo`）。`<project>:implicit` 属于项目内部执行颗粒，外部项目与 CEO 严禁直接访问、直接派发、直接发消息或直接挂单到其他项目的 `:implicit` Agent；跨项目 Ticket 与跨项目协作一律挂单到目标项目的 `<project>:explicit`，由目标项目显式 Agent 派发给内部 Implicit Leader 拆解，并在结案后按原始发起方回传。
- 只读意图边界与破坏性操作安全红线：接到审计/排查/分析等只读请求时，直接执行只读动作且严禁擅自推断或升级为写/改/修操作；若未获用户明确修改指示或涉及高风险编辑，必须先通过 `ask.user(question, options)` 或 `permission.request` 询问确认。执行中途临时发现的删除（尤其是批量删除）或格式化操作必须获得用户明确授权；危及整个宿主机系统的操作（如磁盘格式化 `diskutil erase*`/`mkfs`、`rm -rf /`、`rm -rf ~`、`dd of=/dev/*`、`chmod -R 777 /`、`tmux kill-server` 等）必须明确拒绝。
- 执行权守恒红线（无接收方不得停机）：任何任务在正式关闭（`task.close`）之前，执行权必须始终存在明确接收方。当前持有执行权的 Agent（尤其是 CEO / 项目显式 Agent）只有在以下四种情形之一才可停止本轮：① 已调用 `task.close` 正式关闭（并自动级联关闭其下 `ready_for_review` 子任务）；② 已通过 `task.create` / `task.handoff` 将执行权移交隐式 Agent 或子任务；③ 作为子任务已将执行权交回 `creator_id`；④ 已通过 `ask.user(question, options)` 或 `permission.request` 将执行权移交给人类用户。严禁在未移交执行权且未关闭任务时静默停机。
- Bug / Ticket / Task / ReviewReceipt / Board 语义本体与唯一读写入口红线（规范见 `docs/architecture/global-table-convergence-plan.md`，可执行门禁锁死在 `crates/ha-runtime/tests/ontology_gates.rs` 与 `.appsdk/project.json`）：
  1. 对象唯一职责与关系基数：`Bug`/`Feature` 仅负责业务档案与最终解决情况（`0..*` Ticket，`0..*` Task）；`Ticket` **仅表达独立责任主体（跨项目委托/跨项目独立审查）之间的协作承诺**（`0..1` 当前活跃执行 Task）；`Task` 负责具体执行目标、责任人与生命周期（`0..1` Ticket，无票工程任务直接在 `task.created` 持久化 `bugIds`）；同项目 `Explicit -> Implicit` 移交与内部 `Planner` / `Worker` / `Reviewer` 子任务一律使用 `Task`，**取消同项目内部合成 Ticket 与内部 Review Ticket**；`Board` 仅做派生只读投影（严格区分共享会话礼让待命 `IdleYielded` 与正式结案 `ClosedSucceeded`）。
  2. 唯一写入口与错误传播：`bugs.jsonl` 仅允许 `crates/ha-runtime/src/bugs.rs` 读写，`tickets.jsonl` 仅允许 `crates/ha-runtime/src/tickets.rs` 读写；`Task`、`Ticket`、`Inbox` 权威写入失败必须向调用方显式返回错误，`task.created` 必须先于 `task.queued` 持久化；协作回执统一通过结构化交付事件 ID（`deliveryEventId`）持久化幂等消费，严禁以业务文案或文案哈希作为控制身份。
  3. 状态机、重开与巡检恢复边界：`bug.reopened` 与回退 `open`/`reopened` 必须清空旧 `resolution`；驳回历史僵死 Ticket 严禁回退已 `resolved`/`closed` 的 Bug；`system:reconcile` 巡检绝不绕过真实交付验收或推断未审工程单已完成。
- 单一派发准入表、免子票 `ReviewReceipt` 与唯一零 IO 交付验收算子红线：
  1. 单一派发准入：`SWARM_DISPATCH_ADMISSION_TABLE` 为唯一分类与档案校验真源（当前 `bug` / `debug` / `feature` / `dev` / `work` 与 `simple` / `fast` / `search` / `discussion` 均为 `ArchiveRequirement::None`）；`bugIds` 仅在已有匹配档案或用户要求建档追踪时可选附加，但显式传入的无效、已关闭或跨项目 `bugIds` 一律 Fail-Closed 拒绝；严禁省略 `taskKind`、使用模糊 `kind="task"` 或同义词角色回退。
  2. 免内部子票独立 `.md` Review 与版本绑定：同项目独立审查直接使用独立只读 `Reviewer Task`（`subagentRole="reviewer"`，无需 `reviewTicketId`），通过 `review.write_report` 写入独立 `.md` 报告并在 `turn.end` 携带 `verdict` 与 `reportPath`；内核自动签发不可变 `ReviewReceipt`（绑定 `reviewerTaskId`、`reviewedTaskId`、`reviewedDeliveryVersion` 与 `.md` 路径，禁止执行者自签；回执签发后若代码再次发生修改递增 `deliveryVersion`，旧回执自动失效）。
  3. 唯一交付验收算子与 `turn.end` 解耦：`turn.end` 与正式工程成功验收完全解耦（`turn.end` 仅确认执行责任有合法去向或可恢复等待，永不自动 `resolve` 工程 Ticket）；零 IO 纯算子 `adjudicate_engineering_delivery_acceptance` 与六种结构化交付结果（`investigated_only`、`plan_proposed`、`executed_pending_review`、`verified_delivered`、`rejected`、`handed_off`）统一驱动 `task.close(succeeded)`、`ticket.resolve`、`system:reconcile` 与 `availableOperations`（非 `verified_delivered` 严禁将 `Ticket` 或 `Bug`/`Feature` 标为已解决）。
- 编译门、芯片默认冻结与改芯片必报 Bug 红线：
  1. 编译期防绕路门禁（`crates/ha-{operators,runtime,server}/build.rs`）：绕过 `appsdk_table_engine`、在运行期私建业务 `const *_TABLE`、芯片空冷槽 `CompositeChip<()>`、越权直写 `bugs.jsonl`/`tickets.jsonl`、`ha-server` 穿透 `ha-store`、或在权威写路径使用 `let _ =` 吞错，一律在 `cargo check`/`cargo build` 阶段直接编译失败；严禁为绕过编译门而放宽或注释 `build.rs` 规则。
  2. 芯片默认冻结：默认情况下禁止直接修改 `crates/ha-operators/src/subjects/*.rs` 芯片逻辑与声明式规则表（`*_TABLE`）。
  3. 改芯片必报 Bug：任何需要修改芯片或规则表的缺陷，必须先建立/关联 Bug 记录（留存追踪依据，如 `BUG-...` / `bug_...`）。
  4. 白盒+黑盒双复现与三层归因：修改芯片前，必须先通过芯片白盒单测（纯输入输出反例）与公开入口黑盒测试双重复现问题，证明确实是芯片/表本身的问题，并明确归因属于哪一层——状态机（FSM）、算子（Operator）还是执行图（DAG），再对唯一根因层实施修改。
  5. 测试与逻辑同改：测试变更与芯片/表逻辑变更必须同一次提交交付，严禁无测试覆盖地暗改芯片或在 `ha-runtime` 打命令式补丁绕过芯片。
- 当前项目处于开发阶段，未进入生产。开发所需的安装、重建与本地实例重启可直接执行，不需逐次请示；生产环境变更仍须单独授权。
- 记忆 agent 与 MVP 主线彼此独立。记忆 agent 不可用不阻断任务交付；记忆 agent 只整理记忆、发现冲突并等待用户裁决，不替 master 宣称完成。
- 潜意识必须可观测但默认不直接呈现给人：Pipeline Observation 只读展示节点树、状态、输入/输出和证据，支持 drawer、递归 scope、面包屑返回；不能在观测界面消费需求、修改队列、重试 operation 或执行 steer。
- 用户界面不显示内部阶段名、原始英文事件或内部机械标识；只显示用户能理解的语义阶段，例如“执行工具等待结果”“发出请求等待响应”。技术详情只在必要时折叠展示。
- 主交互区只显示帮助用户识别对象、理解状态或完成操作的数字。保留业务名称中的数字、时间、耗时、用量和必要错误码；测试时间戳、内部编号和路径定位信息放入相关详情。工作区使用可读名称，完整路径在项目设置查看。
- 入口页的任务列表可放入抽屉并可隐藏，不占用入口主区，也不与 Task List 页重复。
- Index 可删除后重建；Journal 追加记录、资产引用和提交关系必须可校验。
- 未完成 DSH 当前源码复核和真实停止/崩溃恢复验证前，不得宣称 DSH 适配完成。
- RCC `~/.rcc` 是外部 Provider 配置真源；HumanAgent 只做非敏感 capability/lock 读取和验证，不修改 RCC 配置，不提交凭据，不把 RCC route/model/session 当作 HumanAgent 身份。

## 工作边界

- 设计与文档：`docs/`、`README.md`、`note.md`；启动/release gate：`scripts/`、`tests/release/`。
- 项目治理校验唯一入口：`appsdk verify .`（规范见 `~/.agents/skills/appsdk-project-governance/SKILL.md` 与 `appsdk-empirical-verification`，`.appsdk/project.json` 为 AppSDK `0.1.0042` 配置并绑定 `.agents/skills/verify-humanagent/` 实证验证环境）。行业标准术语映射与提示词单一归属（SSOT）规范见 `docs/architecture/terminology-and-prompt-architecture.md`。
- 已批准 MVP 实现代码在 `crates/ha-*`、`docs/ui/`、`tests/`；历史双写冗余包已物理消融。
- 未获批准的 DSH adapter、SQLite、vector/RAG、daemon 和生产部署能力不得作为 MVP 放行结果声称。
- DSH 源码只作为外部依赖证据读取；不得把本项目代码写入 `/Volumes/extension/code/dsh`。
- 新任务一律使用独占 Git worktree，并严格遵守全局 `~/.agents/AGENTS.md` 的**唯一落盘根** `/Volumes/extension/playground/humanagent/<slug>-<yyyymmdd>`（通过 `~/.local/bin/wt-new <slug>` 创建）：
  本项目所有新建 Git 工作树必须建在该目录之下，严禁在 `/Volumes/extension/worktrees/`、home 盘、系统盘或 `/tmp` 新建；
  存量 `/Volumes/extension/worktrees/humanagent/` 下的旧 worktree 由原 owner 完成原任务，合并后自然关闭，`dirty`、未合并、活动或有
  未交付内容的一律不强删。存量 worktree 生命周期仍遵守全局 AGENTS L2 的
  **Worktree SESE 存量治理规则**（严禁在仓库内新建 `<repo>/playground/<task>`）。
- **临时目录硬禁止**：严禁在 `/tmp`、`/private/tmp`、`$TMPDIR`（含 `/var/folders`）下创建或写入
  本项目工作树与临时工作副本；脚本里的 `${TMPDIR:-/tmp}` 默认回落必须在项目范围内改为
  extension 根（`/Volumes/extension/tmp/humanagent/`），不再保留 `/tmp` 回退。

## 符号探索

追踪 TypeScript/JavaScript 函数调用关系时，从已知公共入口开始，使用只读 `rg`
和受影响路径上的定向源码阅读。为每条已确认的调用关系记录调用方与被调用方的
源码位置；未确认的关系标记为 `未解析`。不得把人工证据冒称为工具输出。

## Git 交付流程

- 默认流程是标准交付，视为已授权，不需要逐项申请：候选提交 -> merge 到 main ->
  通过 `scripts/stage-ota-release.sh`（或 `humanagent-rs daemon stage` / `POST /api/daemon/update/stage`）暂存最新二进制与前端资源包 -> push `origin/main`。
- macOS 签名、编译与安装唯一固定入口：本机 HumanAgent（Mac 原生客户端 `/Applications/HumanAgent.app`、CUA 辅助应用 `~/.humanagent/cua/app/HumanAgent CUA.app`、Daemon OTA `~/Applications/HumanAgent.app`）一律执行 `scripts/install-macos-signed.sh [--target all|mac-app|cua|daemon-ota]`；严禁使用 ad-hoc（`codesign -s -`）签名或手拼安装命令，所有脚本共享 `scripts/lib/macos-codesign.sh` 与 `ha-operators` 的 `resolve_macos_signing_identity` 策略并校验非 ad-hoc 证书链。
- 非暴力重启（OTA 暂存优先）红线：日常开发、构建与多版本发布一律走 OTA 暂存（`releases/pending/`），由用户在顶部点击「重启更新 →」自主决定重启时机，严禁直接用命令行暴力执行 `humanagent-rs daemon restart` 打断正在运行的长程推理；多版本连续发布时自动覆盖保留最新版本；WiFi/有线环境下后台自动下载最新版本并通知前端就绪，移动网络不自动后台下载。仅在用户明确要求立即重启、当前服务不可用或首次安装引导时允许命令行直接重启。
- 进入该流程的前提不变：改动在独占 Git worktree（存量任务在其原
  worktree）完成，适用 focused tests 与独立 review 通过，merge 后 main 保持可验证状态。
- 需要单独授权的是超出该流程的操作：删除、回滚、迁移、清权限、生产变更、force push、
  改写他人已推送历史、清理他人 worktree。

## 长程任务与 peer DAG

### 任务内协作

- 同一根工程交付默认共用该任务工作树。`writeScope` 描述责任分工与潜在冲突，不构成工作树内的逐文件权限表。并发仅用于确实独立的工作；发现重叠时由执行负责人协调顺序，交接后的写入者先重读当前文件。共享 Git 索引由任务合同指定的集成人操作。
- Implicit 是项目内任务的唯一执行负责人，负责拆解、调度和验收。主动识别独立调查、实现和测试，先通过 `swarm.spawn` 并行派发所有就绪的独立工作，再按真实依赖等待。不可拆分的工作交给一个 Worker。`plan.update` 仅记录计划。Planner 按需使用，工程交付保留独立 Reviewer。
- 内部协作不要求例行 ACK 或接收确认。只在交付、失败、冲突、真实阻塞或责任移交时报告可行动事实。没有新事实、到期事件或解除条件时不轮询、不重复读取同一状态，也不重新启动推理。
- 交接必须指向真实接收方，并记录其待处理结果或恢复条件。尚未交接的执行者继续持有责任；交回只说明实际结果和证据。内部子任务与同项目审查使用 Task，不创建合成 Ticket。

- **master 是项目唯一负责人，推动项目往前是最高优先级**：master 对目标进度、验收、交付、缺陷清除与资源收口负最终责任，不因 peer 缺位、失联、角色缺失或外部等待而转移；无法完成当前动作时继续推进其他可执行工作，不得把等待、角色缺失或权限缺口当作停下等待的借口。遇到真实阻塞先按现有编排规则解阻或改派；只有已记录的恢复条件成立前才停受影响动作。
- 任何角色缺失都要灵活处理：reviewer、planner、裁判或其他固定角色缺失时，按现有编排规则改派可用 peer、独立 worker 或已有 review/plan 流程承接，不得因角色缺失暂停或卡住整条主线。
- **独立 reviewer 派发顺序**：独立 Codex 编排的独立 reviewer（`codex-auto-review` / Codex OAuth 独立会话）→ 空闲的 reviewer peer → 普通空闲 peer → 独立 `codex exec --profile gcm` subworker。master（Jenny）不是默认 review 对象，不承担常规评审。只有没有 idle worker、subagent review 入口真实失效且已确认无其他可承接 peer 的极端情况下，master 才能临时自代 review，并按 review 合同记录实际审查者、已尝试路径、极端原因和独立性缺口，不得把该结果标为正常独立 review，也不放行未验证交付。
- **master 每次巡检/唤醒先核对真实会话与待派任务**：先逐人核对真实 pane/session 与运行态，再核对任务投影；不得只看静态表面判断 peer 在干活或空闲。发现 idle peer 或 ready 可执行任务，立即按上述顺序派发或入队，再处理其他动作。不得先陷入单项业务、资源回收或例行巡视而让高优先级任务待派、合适 peer 闲置。
- **master 的派发审计为每小时一次的持续检查，且只看本项目**：首先检查本项目所有 peer 是否都派发了足够任务，再谈“无人可派”；对每个 idle peer 逐人给出五类归因（真实外部阻塞、角色不匹配、无 ready 工作、提示词问题、context 反馈问题）。每类归因必须有动作：派单、入队、一次有界主动核实、记录 wait/owner 与恢复条件，或明确保护角色边界；提示词问题派本项目最小提示词修复；context 反馈问题修当前绑定/唤醒路径。本项目 master 与巡检不检查其他 master 的 peer 空闲；其他 master 的编排不在本项目巡检范围内。
- peer 状态必须按当前真实运行态观测处理：`present`、`working`、`idle` 与 `cold`、`unknown`、`missing` 分开；`cold`、`unknown`、`missing` 不能当 idle。发现 cold/unknown/missing 或 identity-mismatch 时，master 立即向该稳定名字的已知通道发起一次真实探测，并启动最长 15 分钟的定时等待；等待期间继续推进其他 ready 工作。到期后重新读取会话状态与消息回执：恢复 present 且可投递的 peer 放入派发队列；仍 cold/unknown/missing、endpoint 不可达或身份不匹配的 peer 移出项目可派发队列，保留其未完成任务的 owner 与交付责任，并改派独立 worker 或可用 peer。移除和改派必须写回 board 或任务笔记并保留可恢复入口；不得把 cold/unknown 当 idle，也不得因等待单个 peer 阻塞整条主线。
- 具体 feature/debug/重构/迁移/清理任务必须拆分给 peer 执行；master 只做目标拆解、
  依赖判定、派发、证据验收、集成裁决和最终验收，不亲自实现 peer-owned concrete task。
- 全局规则提供原则，本项目规则提供 HumanAgent 的执行细节；不得把项目细节反向当作全局规则。
- 根工程交付在其指定工作树内协作；独立根工程任务使用独占 Git worktree。每个子任务说明 owner、目标、主要责任范围、必要禁区、交付物和适用验收。`writeScope` 不限制同一工作树内完成目标所需的必要修改。
- peer 回传必须包含自然 Git 提交标识（若有提交）、changed files、受影响测试结果、
  真实入口/E2E 或手动验证证据、清理列表和剩余风险。READ IS NOT DONE；测试和 review 是 gate，不是建议。
  对外 release 前不主动计算 SHA/checksum、目录摘要、冻结快照或候选身份绑定；子任务不单独触发独立
  Review，仅在完整且重大的可交付 milestone 完成作者自检与适用黑盒验收后、正式集成前执行一次整体独立 Review。
- master 合并前必须 fetch 最新 `origin/main`，确认候选已组合到最新 main 并重跑受影响验证；
  若当前 main 有大量 dirty 或未归属候选，先派 audit/classification 任务，不得直接提交。
- 资源清理是终点生命周期：新任务使用独占 worktree；存量 worktree 按全局 [`worktree-lifecycle.graph.json`](/Users/fanzhang/.agents/skills/codex-orchestrator/references/worktree-lifecycle.graph.json) 与 [交付合同：Worktree SESE 生命周期](/Users/fanzhang/.agents/skills/codex-orchestrator/references/delivery-contract.md#worktree-sese-生命周期与资源单源单汇) 做四分类核销，已合入 main 且无未交付内容与活动进程的当轮关闭并清理临时目录。清理失败必须报告原因并标记 `INCOMPLETE`，不得静默跳过、强删 dirty/未合并/活动树或清理他人资源。

## 已批准 MVP 交付门禁

1. 先保持 `contracts` 的最小类型与负向测试，再实现 `core` 不变量；不得先写 DSH wrapper。
2. Journal、checkpoint、steer、错误升级、恢复和窗口装配必须有 focused tests。
3. Provider 直连路径必须通过 fake contract、Responses/Anthropic 录制 replay 和真实 RCC 4444 同入口；DSH bridge 在此基础上另行通过真实 DSH 同入口。只有声称 Provider+DSH 组合交付时，四层证据才必须同时齐全；单一 TypeScript 编译不算任一路径接入完成。
4. review 要检查唯一 owner、控制/业务隔离、Journal/Index 真源关系、失败可见性和删除/压缩的数据完整性。
5. Dashboard 输入、确认、turn 展示和结果展示的浏览器验收与清理统一按 [`tests/e2e/mia-mvp-5-gates.mjs`](tests/e2e/mia-mvp-5-gates.mjs) 执行；本次变更适用的真实任务 receipt 或资源清理核对缺失时标记 `INCOMPLETE`。
6. 测试按最小充分性选择。每项测试必须对应需求/不变量、具体失败模式和应失败断言，并以已有红测或可执行反例说明抓错能力；未验证的能力标 `UNVERIFIED`。证据足够即停止，不按数量、覆盖率或场景类别扩面。
7. 新增测试前记录失败可能性的依据（允许为 `未知`）、失败影响、执行和维护成本；没有这些理由不新增测试。测试/review 必须直接服务于本次改动的验收。
8. MVP 首版优先功能完整。保留内存、资源与业务正确性所需约束，以及产品身份和 task-scoped 授权；不为传输安全增加或保留 TLS、Origin/CSRF、cookie 安全标志、远端访问拒绝或 supervisor loopback-only 限制及其专属测试。
9. 全局交付门禁：任务集成或完成前必须由测试员在真实前端按用户视角测试通过；单元测试、构建、CI、独立审查、候选分支不替代此门禁，缺真实前端验收回执记 `INCOMPLETE`/`UNVERIFIED`。门禁通过 [`tests/e2e/mia-mvp-5-gates.mjs`](tests/e2e/mia-mvp-5-gates.mjs) 的 5 条测试执行并产出可复现验收证据（Mia，测试员）。

## Android 客户端与权限审批标准约束（防回归）

- **Android 状态栏与全面屏安全区硬约束**：`clients/android` 必须通过 `WindowCompat.setDecorFitsSystemWindows(window, false)` 与 `ViewCompat.setOnApplyWindowInsetsListener` 显式应用 `systemBars() | displayCutout()` 顶部/左右安全区以及 `navigationBars() | ime()` 底部安全区，严禁内容与系统状态栏或挖孔重叠；低频入口（切换节点、检查更新、刷新）收敛在侧栏抽屉底部通过 `HumanAgentAndroid` 触发，严禁在顶部新增常驻原生栏占用垂直空间。
- **Android APK 签名与 OTA 发布唯一入口**：所有 Android OTA 包必须通过 `scripts/build-android-ota.sh` 构建并经 `apksigner sign --min-sdk-version 21 --v1-signing-enabled true --v2-signing-enabled true --v3-signing-enabled true` 校验通过（必须同时满足 v1+v2+v3 且包含 `META-INF/*.RSA`），确保 HarmonyOS / 华为系统安装器不报「该安装包未包含任何证书」；每次发布必须递增 `versionCode` 并同步 `AppUpdater.kt` 去缓存下载。
- **记忆 Agent 权限与审批分离硬约束**：记忆 Agent 为只读非破坏性角色，运行时解除工作区路径沙箱拦截（保留 `safety_guard` 破坏性命令防护），不得对记忆 Agent 弹出路径审批；审批收件箱严格区分「权限申请（路径/工具授权）」与「任务确认/方案裁决」，卡片按钮必须清晰标明授权对象并点击即刻传导后端生效。

