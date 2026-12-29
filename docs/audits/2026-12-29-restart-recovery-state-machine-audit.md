# 重启无损恢复状态机全面审计报告

- 日期：2026-12-29（America/Los_Angeles）
- 范围：HumanAgent 启动 / 重启恢复状态机（`boot_recovery` + 相邻的 panic 面、poison-pill 隔离、重启风暴闸门、planned-restart 标记）
- 审计对象：`/Volumes/extension/code/humanagent`（HEAD `a1785e38c`，工作区仅含未提交文档）、运行中 daemon（pid 49187，`~/.humanagent`）
- 状态：**只读审计，未修改任何代码、配置、任务或 WAL 数据；以下修复方案等待批准**

---

## 0. 结论摘要

「重启以后很多项目卡死」不是单点恢复漏项，而是**三层缺陷叠加**：

1. **业务运行期存在两个仍在 main 上的确定性 panic 源**（P0）
   - `crates/ha-types/src/task.rs:854` `normalize_goal_short_tag` 用字节下标 `trimmed[..5]` 切 UTF-8 字符串。只要 agent 调用 `task.update_goal` / `turn.end` / checkpoint 检索时传入以中文开头的 `goalId`（如「真机四项…」「沿原树…」），**整个进程 `panic = "abort"` 直接崩溃**。今天该源已触发 21 次 panic、至少 4 次重启。
   - `crates/ha-operators/src/fsm/patrol_fsm_op.rs:736` `PATROL_TASK_OUTCOME_CLASS_TABLE` 缺少 `TaskStatus::ReadyForReview` 两行（closed / 非 closed），巡逻任务在 `on_patrol_task_turn_finalized`（`patrol_jobs.rs:1337`）分类时 `.expect("... total")` **panic → 进程崩溃**。今天 01:41–01:51 UTC 已触发 10 次 panic，制造了当天最大一批隔离。
2. **整进程崩溃被错误归因给所有 Running 任务**（P1）
   每次非 planned 重启，`boot_recovery` 会给**所有重启前处于 Running 的非终态任务**写一条 `task.startup_self_check`（strike +1），累计 3 次即在当次 boot 直接 `task.quarantined` + `task.failed`（terminal、closed、`error.code = poison_pill_quarantined`）。这是 daemon 级故障，不是单任务毒丸，却由无辜的并发任务集体买单。
3. **隔离后静默死信，项目级停摆**（P1）
   被隔离任务在后续 boot 被直接跳过，且**不通知 creator / holder**，只有一条 UI 广播。一个项目同时把所有 `:implicit` 执行任务隔离后，该项目 live 任务数归零、再无任何东西唤醒负责人——这就是看到的「项目卡死」。

叠加的两个放大因素：
- **重启风暴闸门形同虚设**：`startup_storm_threshold = 10`（5 分钟窗口）才暂停自动推理，而 poison-pill 隔离阈值是 3 次；还没等闸门触发，任务已经被打成死信。
- **planned restart 标记只在 OTA 路径写入**：手动重启 / 重装 / 其它脚本重启均被记为「任务崩溃中断」，同样累计 strike 并触发隔离（04:51–04:52 无 panic 的连续重启就制造了 7 个隔离）。

---

## 1. 现场证据

### 1.1 当前受损面（API 实测 `/api/tasks`，2026-12-29 14:4x UTC）

当前仍处于 `poison_pill_quarantined` 终态的任务共 **28 个**，分布在 7 个项目/空间：

| 项目 | 名称 | 隔离数 | 当前 live 任务数 |
| --- | --- | ---: | ---: |
| proj-cb4a27fd | 恢复原收口主线（NNAnything） | 10 | **0** |
| proj-8c8b3584 | novelmobile 项目 | 7 | **0** |
| proj-787818a8 | humanagent 项目 | 4 | **0** |
| proj-48522357 | 纠正验收对象为 Native（FIClash） | 3 | 6 |
| proj-93fbbb9c | 活号验证脚本（xingchi-auto） | 2 | 1 |
| proj--Users-fanzhang-Document | routecodex 项目 | 1 | **0** |
| global | 全局总控处理中心 | 1 | **0** |

> proj-cb4a27fd、proj-8c8b3584、proj-787818a8 在 01:41–01:51 UTC 的巡逻 panic 批中被隔离掉全部执行任务（live 归零）；proj-48522357、global 等在 13:32–13:33 UTC 的 goalId panic 批中受损。历史累计 51 次 `task.quarantined` 事件（47 个不同任务），其中 19 个后来被 reopen，28 个仍是死信。

### 1.2 12-29 当天重启/panics 统计（`~/.humanagent/daemon.err.log`）

- 当天启动 **44 次**；`[boot]` 行记录 63 条（含 12-27/28）。
- 当天 panic 共 **31 次**：
  - `crates/ha-types/src/task.rs:854:48` × **21**（UTF-8 非字符边界）
  - `crates/ha-operators/src/fsm/patrol_fsm_op.rs:736:6` × **10**（`PATROL_TASK_OUTCOME_CLASS_TABLE total`）
- 历史同类 panic 还包括：`s5_turn_context_plan/policy.rs`（`range start index 3 out of range for slice of length 2`）30 次、`tool_ops/fs_sandbox.rs:356`（`end byte index 14 is not a char boundary`）2 次——裸切片/表 `expect` 是系统性风险面，不是孤例。

### 1.3 关键时间线（UTC）

| 时间 | 事件 | 后果 |
| --- | --- | --- |
| 01:33–01:51 | 巡逻任务收尾触发 `patrol_fsm_op.rs:736` panic → 约每 2 分钟崩一次 | 01:41–01:51 连续 6 个 boot 隔离约 **25 个任务**（覆盖 proj-cb4a27fd / proj-8c8b3584 / proj-787818a8 / proj-93fbbb9c 等） |
| 04:49–04:52 | 无 panic 的连续重启（应是手动/脚本重启，未写 planned marker） | 04:51–04:52 隔离 7 个任务（含 aad34f50） |
| 10:13:40 | `task-feabba7b` 发出 `tool.call`（turn.end），`goalId = "当前真机功能与全界面验收目标"` | 10:13:49 进程重启（panic `task.rs:854`，字符 `前`） |
| 10:36:39 | `task-feabba7b` 再次 `turn.end`，`goalId = "真机四项基本功能修复与全界面设计验收"` | 10:36:48 重启（`机`） |
| 10:44:28 | `task-a3469d1e` `turn.end`，`goalId = "本机可用性路由续办"` | 10:44:35 重启，隔离 `task-aad34f50` |
| 13:32:10 / 13:32:53 | 重启后的 `task-feabba7b` 自动续跑，再次发出带中文 `goalId` 的 `turn.end` | 13:32:18、13:33:00 两次重启；**13:32:56–13:33:00 一批隔离 9 个任务**（035c07da / 1367d37b / 36f6089e / 4b633d08 / 7210781c / aad34f50 / b0b50694 / d3fccc24 / feabba7b） |
| 14:31:30 | 当前 daemon（pid 49187）启动，无新 panic | 28 个隔离任务仍在死信态，5 个项目 live=0 |

> 崩溃闭环：`turn.end` 中文 `goalId` → panic abort → WAL 里该任务仍是 Running 且 inbound 未闭合 → 下次 boot 自动 resume 同一任务 → 模型再次发同样参数 → 再次 panic。连续 3 次即被隔离。今天 6 次 `task-feabba7b` 的 turn.end 调用全部是中文 `goalId`，与日志中 `机`/`前` panic 完全吻合（共找到 21 处历史非法 `goalId` 参数，全部为中文短语）。

---

## 2. 缺陷逐项分析

### P0-1 `normalize_goal_short_tag` UTF-8 字节边界 panic（仍在 main）

位置：`crates/ha-types/src/task.rs:849-866`（panic 行 854）

```rust
let body = if trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("goal:") {
```

- `trimmed.len()` 是**字节数**；`trimmed[..5]` 要求 5 是字符边界。任何以 2 个 3 字节中文字符开头、总字节 ≥5 的字符串都会在 index 5 落入字符内部 panic（如「真机…」「沿原…」「本机…」「安卓…」）。
- 触发面不是一处：`task_lifecycle/transitions.rs:1494`（update_goal）、`dispatch/task/mutate.rs:655`、`dispatch/context_memory.rs:345/560`、`checkpoint_op.rs:201/242`、`goal_patch_op.rs:58/294`、`snapshot.rs:753`。其中 snapshot 折叠在**每次 boot 回放 WAL** 时也会执行，只要事件里带了原始中文 `goalId` 就可能在启动加载路径复现。
- `Cargo.toml:47` release profile 为 `panic = "abort"`，panic 不是仅结束一个 task，而是整个 daemon 退出。
- 该函数于 2026-12-28 17:25（02eb5c288）引入，12-29 当天立刻成为第一崩溃源。
- 该缺陷同时属于「状态机完整性」问题：update_goal/turn.end 校验先于 WAL 持久化崩溃，导致正在收尾的 turn 永远无法写入 `turn.end`，任务被永久判定为「未完成输入」，重启后反复重放。

### P0-2 `PATROL_TASK_OUTCOME_CLASS_TABLE` 缺 `ReadyForReview`（仍在 main）

位置：`crates/ha-operators/src/fsm/patrol_fsm_op.rs:659-736`；`TaskStatus` 枚举见 `crates/ha-types/src/task.rs:191-201`（9 个变体）。

- 表只覆盖 Failed/Stopped/Succeeded +（Created/Queued/Running/Waiting/Blocked）×（closed true/false），唯一缺口是 **`ReadyForReview`（closed=true/false 两行都缺）**。
- `classify_patrol_task_outcome` 以 `.expect("PATROL_TASK_OUTCOME_CLASS_TABLE total")` 收尾，一遇 ReadyForReview 必 panic → abort。
- 调用链：`turn_loop/finalize.rs:971` → `patrol_jobs.rs:1337`（`on_patrol_task_turn_finalized`），即**每个巡逻任务轮次收尾都会走**，这是 01:41–01:51 惨案直接原因。
- 这类「表声明 total 但无编译期穷举校验」属于状态机表驱动的治理缺口。

### P1-1 Poison-pill 归因错误 + 破坏性终态 + 不通知

位置：`crates/ha-runtime/src/boot_recovery.rs:543-655`；strike 统计：`crates/ha-store/src/journal.rs:600-621`。

现状逻辑：
1. boot 发现任务 `status == Running` 且非 closed/archived → append `task.startup_self_check`（`boot_recovery.rs:547-580`），随后把内存快照 normalize 为 Stopped（仅内存，WAL 侧无 reducer 事件，`transitions.rs:181-190`）。
2. 紧接着对**所有非终态**任务 `count_consecutive_task_crash_strikes`，`>= 3` 即写 `task.quarantined` + `task.failed` 并把任务标 failed/closed。
3. strike 的语义是「该任务连续 3 次 crash-interrupted boot」，但计数是**进程级**的：只要 daemon 挂一次，当时所有 Running 任务都被加 1；没有「崩溃是否由该任务引起」的归因。今天 13:32 批里只有 `task-feabba7b` 是真正触发了 panic 的任务，其余 8 个是恰好同时 Running 的无关任务（跨 proj-48522357 / global 等）。
4. 隔离终态是 `failed + closed + error.code=poison_pill_quarantined`，且 `load_and_recover` 顶部 `has_task_quarantine` 直接 `continue` 跳过；`execute_boot_wake_holders` 还会把引用该任务的 inbox 条目静默跳过（`boot_recovery.rs:1050-1070`）。**全仓库只有 UI 广播 `task.state_anomaly`，没有任何 agent_comm / inbox 通知 creator 或 holder**（grep `poison_pill_quarantined` 仅出现在 boot_recovery 与 system_metrics）。
5. 结果：父级 implicit/explicit 永远等不到子任务的交付或失败回执，项目协调链整体静止 → 用户侧看到的「项目卡死」。

补充设计问题：
- `evaluate_poison_pill_quarantine_with_thresholds` 的 `_retry_count` / `_retry_threshold` 参数被忽略，`QuarantineRetryExhausted` 是死分支（`boot_recovery.rs:90-110`）。阈值语义与文档不一致。
- 当前 boot 是**先 append 当次 strike 再判断阈值**，所以任务在第 3 次崩溃 boot 就被隔离——实际只有 2 次自动恢复机会；这更放大了「重启 3 次就团灭」的观感。
- `has_task_quarantine` 只在 `task.reopened` / `task.resumed` 事件后清除；隔离后的任务不会自动重试，也没有「按原因批量解封」的运维入口。

### P1-2 重启风暴闸门阈值与顺序错位

位置：`crates/ha-types/src/bedrock_tunables.rs:196-216`（`startup_storm_window_secs=300`、`startup_storm_threshold=10`、`poison_pill_crash_threshold=3`），`boot_recovery.rs:901-935`。

- 逻辑成立条件：5 分钟内非 planned 重启 ≥10 次且存在待恢复任务才暂停自动推理并等人工确认（`STARTUP_STORM_GATE_TABLE`，`boot_fsm_op.rs:346-406`）。
- 但 poison-pill 在**第 3 次**崩溃 boot 就把全部 Running 任务隔离为终态；今天最密集的重启序列（13:31/13:32/13:33 三次，间隔 77s/42s/42s）远未到 10 次，闸门全程未触发。
- 闸门状态只在内存（`startup_inference_gate` 在 scheduler 状态里，无持久化）；`record_and_count_recent_startups` 只写 `startup-history.json`（当前仅 4 条时间戳），崩溃后靠重启再算，行为尚可但不可观测。

### P1-3 Planned-restart 标记覆盖不全

位置：`crates/ha-runtime/src/pause_control.rs:26-60`、`crates/ha-server/src/daemon/ota_upgrade.rs:1347`（唯一写入点）、`boot_recovery.rs:466-470`。

- 只有 OTA 路径调用 `write_planned_restart_marker`；`consume_planned_restart_marker` 取 600 秒窗口内的标记，命中才把当次 `task.startup_self_check` 标 `plannedRestart=true`（不计 strike）。
- 今天 04:49–04:52 的连续重启日志里无 panic，却出现 7 个隔离，说明**手动重建/重启/重装没有经过 marker 写入或没有优雅关闭信号**，同样被计为任务崩溃；这是「只要重启几次任务就被判死」的另一条通道。
- 另外目前没有「daemon 正常收到 SIGTERM 优雅关闭」的区分：即使有停服流程，只要没写 marker 就仍计 strike。

### P2 级发现（非本次直接根因，但属于状态机完整性隐患）

1. **`task.startup_self_check` 没有 snapshot reducer**：`crates/ha-store/src/snapshot.rs` 的 reducer 表没有该事件；WAL 里 Running 状态保持不变，只靠 `normalize_boot_interrupted_task_snapshot` 修改内存态（`transitions.rs:181`）。这解释了为何同一任务每次 boot 都重新「Running→记 strike」，也让 WAL 与 UI 内存快照在 crash 窗口内不一致。
2. **`load_one` 静默丢弃**：`boot_recovery.rs:406-408` 对 `rebuild_task_snapshot_with_wakeups(&tid)?` 返回 None 直接过滤，无日志无告警；若某任务日志解析失败会在调度器中无声消失（暂未发现现存实例，但无告警是事实）。
3. **strike 重置语义偏宽**：`turn.end` / `checkpoint` / `handoff` 等都会把 strikes 清零（`journal.rs:614-618`），因此「同一个任务反复杀进程」只在两次 checkpoint 之间累计，而「daemon 反复崩溃」在任务无 checkpoint 时才累计；两种语义共用一条计数线，导致归因失真。
4. **poison-pill 只作用于 Running 中断任务**：strike 只在 `was_interrupted`（`boot_recovery.rs:543`）时 +1，但隔离判断对所有非终态任务执行（`boot_recovery.rs:581`），虽然当前不会误伤 Waiting/Blocked，但两套边界不一致，后续改动容易踩坑。
5. 历史 panic 点（`s5_turn_context_plan/policy.rs`、`fs_sandbox.rs`）说明裸 `[..N]` 切片与无 exhaustive 测试的表 `expect` 是系统性风险；建议作为门禁类治理（compile-gate/单测）一并处理。

---

## 3. 恢复能力评估（对照「重启无损恢复」要求）

| 环节 | 期望 | 现状 | 结论 |
| --- | --- | --- | --- |
| 任务输入不丢 | turn.end 前中断可恢复 | 正常路径可恢复；但引发 panic 的 turn.end 永远写不进 WAL，导致同一任务重启后重复触发同一崩溃 | **不满足**（被 P0-1 打断） |
| 崩溃不应误伤无关任务 | 只隔离真正毒丸 | 一次 abort 给所有 Running 任务 +1 strike，3 次即全部 failed/closed | **不满足** |
| 隔离应可感知可恢复 | 通知 + 可批量恢复 | 无任何 creator/holder 通知，仅 UI 事件；需逐任务 reopen | **不满足** |
| 重启风暴保护 | 早于破坏性隔离 | 闸门 10 次/5min；隔离 3 次 | **阈值倒挂** |
| planned restart 零惩罚 | 覆盖所有受控重启 | 仅 OTA 写 marker | **不满足** |
| 启动加载可见性 | 丢任务必有日志 | `load_one` None 静默跳过 | 风险 |

当前运行态本身（pid 49187，`startup_gate.paused=false`，12 个 active）没有再崩溃，但**只要任意一个 agent 再次用中文 `goalId` 调 `turn.end`/`update_goal`，就会立刻复现「崩溃→重启→3 次后隔离整批 Running 任务」**；且 `PATROL_TASK_OUTCOME_CLASS_TABLE` 缺口仍在 main。这是一个仍在滴答作响的定时装置。

---

## 4. 建议修复方案（待批准，当前未落地任何改动）

### P0（先止血，改动小、必须）

**F1. 修复 `normalize_goal_short_tag` 的 UTF-8 边界**
- 用 `trimmed.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("goal:"))` + `trimmed.get(5..)`，或直接 `strip_prefix` 兼容大小写前缀；
- 用 `chars()` 做语义兜底（`任务` 前缀只剥一次，保留其余文本；空 body 返回空）；
- 补单测：ASCII、单/双/多字节中文、emoji、`goal:` 大小写、`#任务A`、非法边界长度；加 proptest 随机 UTF-8 断言不 panic。

**F2. 补全 `PATROL_TASK_OUTCOME_CLASS_TABLE`**
- 增加 `ReadyForReview × {closed=true, closed=false}` 两行（建议 non-closed 归 `NonTerminal`，closed 归 `Succeeded` 或单独 `NonTerminal`，以现有语义为准）；
- 增加表穷举测试：遍历 `TaskStatus` 全变体 × `stage == Closed / 非 Closed`，断言 `find_rule` 永远有唯一命中；
- 同步排查其它 `.expect("... total")` 表驱动分类点，加统一 exhaustiveness 校验测试或编译期检查。

**F3. 降低单点 panic 进程级爆炸半径（可选但强烈建议随 F1/F2 一起）**
- 方案 A（首选）：给 `ToolDispatcher` / turn 处理关键入口加 `catch_unwind` 边界（panic=unwind 下捕获并转成任务级失败），避免一个 agent 的工具参数 bug 杀整机；
- 方案 B：release profile 改 `panic = "unwind"`（需评估二进制体积/行为差异与 tokio worker panic 恢复语义）；
- 无论 A/B，清理 `normalize_goal_short_tag` 同类裸切片和 `expect` 为 Result 返回。

### P1（状态机语义修正）

**F4. 重做 poison-pill 归因与隔离语义**
- 区分「daemon 级崩溃」与「任务级毒丸」：只有在崩溃栈/证据能归因到具体任务（例如该任务在 tool dispatch 内 panic，或同任务连续重试耗尽）时才给该任务记 strike；普通整机重启不进入任务隔离计数。
- 即使保留 strike 兜底，也不要把并发旁观任务一起隔离：改为按「重启前最后活跃的单一/少数任务」候选，或统一将崩溃隔离降级为「挂起待确认（needs_review）」而非 `failed+closed` 终态。
- 隔离时**必须通知 creator / holder**（inbox / agent_comm / 告警），并暴露批量恢复入口（按原因列出可 reopen 任务）。
- 修复阈值语义：让 `retry_count` / `retry_threshold` 生效或删掉死分支；明确第 N 次崩溃触发而非「先加 strike 再判」。

**F5. 对齐重启风暴闸门与隔离阈值**
- 建议：5 分钟内非 planned 重启 ≥3 次且存在待恢复任务即触发 gate pause（人工确认后才自动恢复）；poison-pill 阈值必须 ≥ 闸门阈值 + 余量，且两者统一从 `BedrockTunables` 读取。
- gate 状态与 pending 列表持久化/可观测（或在 UI/日志显式打印），避免重启后不可追踪。

**F6. 统一受控重启写 planned marker**
- 手动重启脚本 / 安装器 / 重启命令统一走写 `planned_restart_marker` 的路径；优雅关闭（SIGTERM 收拢）也标记为 planned。
- 未写 marker 的退出才计 crash-interrupted。

**F7. 恢复已误隔离的 28 个任务（需单独批准）**
- 这些任务的 quarantined 原因均为 `poison_pill_crash_loop` 且与 daemon 全局 panic 强相关，不是任务自身毒丸；
- 建议批准后按 `task.reopened`（或运维批量恢复脚本，只追加 reopen/resume + 重新入队）逐个/批量恢复，并核对 5 个 live=0 项目恢复推进；恢复前请确认这些任务当前没有仍需人工把关的外部副作用（部分涉及删除/发布/设备操作，需按任务原状态决定是否恢复）。
- 涉及清单（28 个，按项目）：
  - proj-cb4a27fd (10)：task-2dedc299, task-594829f2, task-5e05ea51, task-7e202e11, task-87bd92a3, task-6a67d586, task-de0f2f2c, task-5be92cfb, task-862af8c0, task-a11bd550
  - proj-8c8b3584 (7)：task-1e3adbc1, task-79cb488f, task-8a33b8fc, task-ce500183, task-54b481c7, task-5c2fef11, task-9fd59f3d
  - proj-787818a8 (4)：task-6f44411b, task-a3e56a4c, task-47ab64f1, task-6ac24a5f
  - proj-48522357 (3)：task-035c07da, task-36f6089e, task-d3fccc24
  - proj-93fbbb9c (2)：task-b918c374, task-6875c3ef
  - proj--Users-fanzhang-Document (1)：task-e89c0d77
  - global (1)：task-4b633d08（邮件预审任务）

### P2（治理项）
- 为 `task.startup_self_check` 增加 snapshot reducer（或在 WAL 落 `Stopped` 事件），消除内存/WAL 漂移；
- `load_one` 对 `None` 加错误日志并上报 metrics（避免任务静默消失）；
- 加守护测试：连续 3 次非任务归因重启不产生 quarantine；中文 goalId 全路径回归测试；patrol 分类全状态枚举测试。

---

## 5. 批准后可执行的验证计划

1. 单元/属性测试：F1/F2 的 UTF-8 与表穷举测试；对 `normalize_goal_short_tag` 做 fuzz（含所有 Unicode 类别）。
2. 集成测试：构造 3 次 boot 崩溃（含无 panic 的手动重启与陪跑 Running 任务），断言 F4 下不产生旁观任务隔离；断言隔离时 creator 收到通知。
3. 本地构建并运行测试数据根：模拟 `turn.end(goalId="真机四项…")` 不再崩溃；模拟 patrol `ReadyForReview` 收尾不再崩溃。
4. 运行态：先在测试数据根验证，再批准部署；部署后观察 24h 无 `panicked at`、无新增 `task.quarantined`，并核对 28 个恢复任务所属项目 live 数恢复。
5. 回归：OTA planned restart 路径零 strike；手动重启脚本若纳入 F6，也零 strike。

---

## 6. 需要你确认的决策点

1. 是否批准修复 F1（`normalize_goal_short_tag`）与 F2（patrol 表）——两者是当前仍在生效的崩溃源，建议立即修；
2. F3 选型：只加 `catch_unwind` 边界，还是同时把 release profile 改为 `panic = "unwind"`；
3. 是否批准 F4/F5/F6 的状态机语义调整（涉及 strike 归因、闸门阈值、planned marker 覆盖）；
4. 是否批准 F7：把 28 个 `poison_pill_quarantined` 任务批量 reopen/resume（其中部分任务原动作含删除/发布/设备操作，是否先人工复核再由你决定）。

> 本报告只读生成；未对代码、`~/.humanagent` WAL、任务状态或守护进程做任何修改。
