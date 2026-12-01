# HumanAgent MVP 大块结构性消融审计与 Checklist（2026-11-30）

- 基线：`origin/main` @ `2f87c1bc4`（`packages/` 共 **182,074 行 / 374 个 `.ts` 文件**）
- 原则：**从大往小按整块模块裁撤**，严格保留 MVP 不可触碰红线（唯一 owner 分层、控制/业务隔离、`~/.humanagent` 单一 Organ Journal 真源、steer 标准停止、最多 10 次同任务退避重试、显式/隐式 Brain 与 RCC 4444 直连、`context-events`/`filesystem`/`config`/`jsonl` 基础能力），同步精简或重写绑定旧中间态/旧内部协议的测试。

---

## 一、全仓 7 大消融模块与进度 Checklist

- [x] **第 1 刀：五阶段 Checkpoint + Segment 续跑 + Semantic History 折叠**（基线 `2f87c1bc4` `packages/` **182,074 行** → 已彻底裁撤五阶段 `NativeSavePorts`/`native-save-progress.ts`/`boundary-save.ts` 与 V1/V2 物理分片 `active-turn-segments.ts`/`ActiveTurnSegmentContext`/`ResumedTurnSegmentOpened`/`JsonlActiveTurnSegmentJournal`，收敛为单次 `saveTurnCheckpoint` 与单一 Turn 续跑模型；Semantic History 两阶段发布可按需继续折叠）
  - Phase 1 已完成（`001534fc5`）：裁撤 `semantic-history.ts` 内部反射校验器、`conditional-reentry.ts` 内部校验器、统一 `createJsonlNativeTurnSave`（删除重复 `createJsonlNativeSegmentSave`）、消除 `native-save-contract.ts` / `checkpoint-journal.ts` 同进程整树 `canonicalJsonStringify` 自比对（`-1,095 行`）。
  - Phase 2 已完成（`0c03b4447`）：裁撤 `contracts/active-turn-segments.ts` 与 `contracts/active-turn-context.ts` 内部反射校验器、`adapters/jsonl/active-turn.ts` 内部校验器、合并 `native-recovery-assets.ts` V1/V2 编解码、折叠 `semantic-history.ts` V1/V2 构造器、清理 `reentry-current-facts.ts` 与 `native-save-progress.ts` `JSON.stringify`/自校验冗余（`-1,180 行`）。
  - Phase 2b 已完成（`60e54fb91`）：移除 `checkpoint-journal.ts` `assertClosureRecord` 与未使用导入、移除 `native-save-contract.ts` `nativeSegmentSavePhaseSlotV2`（`-77 行`）。
  - Phase 3 已完成（`45fe5a1f7`）：抽出 `BaseActiveTurnContext` 折叠 `ActiveTurnContext`/`ActiveTurnSegmentContext`；将 `boundary-save.ts` 五阶段逐跳事务写折叠为单次 `recordProgress` 提交并精简 `native-save-progress.ts` 回放校验；折叠 `checkpoint-journal.ts` `semanticHistoryJournal`、`reentry-current-facts.ts`、`checkpoint-history.ts` 与 `semantic-turn-context-reader.ts`；修复 `conditional-reentry.ts` ID 冲突（`-576 行`）。
  - Phase 3b 已完成：移除 `context/semantic-history.ts` 15 个手工 `*Tuple` 序列化与 `same*` 冗余（`-164 行`）；折叠 `adapters/jsonl/active-turn.ts` V1/V2 记录校验与 `native-recovery-assets.ts` V1/V2 资产读写；折叠 `checkpoint-journal.ts` `closureMatches`/`parsePageQuery`/`failApp` 与 `closure.ts` 重复比较器；折叠 `reentry-current-facts.ts` 端口工厂与 `native-default-composition.ts` 语义查询分支（`-427 行`）。
  - Phase 4（V1/V2 分片彻底移除）已完成：删除 `contracts/active-turn-segments.ts`、`runtime/context/active-turn-segments.ts` 及 3 个纯 V2 分片测试，全仓清理 `ActiveTurnSegmentContext` / `ResumedTurnSegmentOpened` / `JsonlActiveTurnSegmentJournal` 与 `checkpoints/semantic-history.ts`，统一为单一 Turn 级 Journal 记录与单次恢复读取。
- [x] **第 2 刀：`ui-runtime` 巨石门面 + 平行回放 + 预备停止链**（Phase 1-4 已完成，当前 `packages/` **172,024 行**，自 `99394363e` 累计净减 **-8,319 行**；剩余 `-35,000 ~ -40,000 行` 总体削减目标需由第 3-7 刀大块模块裁撤继续兑现）
  - Phase 1 已完成：瘦身 `service.ts` 688 行 `buildObservationAgentDebugInput` 与 `apiError` 映射（`-649 行`）；折叠 `server.ts` 4 路 SSE 流为统一 `openSseStream`（`-174 行`）；折叠 `coordinator.ts` 300 行重复 `replayJournal` 复用 `replayTaskJournalRecords`（`-272 行`）；精简 `prepared-execution-stop.ts` 重复比较器与身份键拼装（`-31 行`）。
  - Phase 2 已完成：精简 `server.ts` `handleRequest` 查询与成员校验（`-260+ 行`）；裁剪 `journal.ts` 内部重复字段校验与死代码（`-260+ 行`）；移除 `checkpoint-journal.ts` 与 `reentry-current-facts.ts` `assertRecoveryBinding`（`-64 行`）；移除 `prepared-execution-stop.ts` `assertBundle`/`assertRef` 并抽出 `assertStop`（`-100+ 行`）；合并 `agent-activity-read.ts` active/segment 双轨循环、`native-save-progress.ts` 精确读取、`execution-composition.ts` closure 上下文与 `coordinator.ts` `installAttemptComposition`（`-200+ 行`）。
  - Phase 3 已完成（`a7a2ed120`）：重构 `planner-call-journal.ts` 至 `OrganJournalTable<T>`，精简 `prepared-execution-stop.ts`、`server.ts` 路由处理、`service.ts` `failApi`、`coordinator.ts` `handleExecutionFailure` 抽出与 `child-producer.ts` 代理工厂合并（连同第 1 刀 Phase 4 净减 **-5,035 行**，自 `99394363e` 累计 **-7,264 行**）。
  - Phase 4 已完成：折叠 `prepared-execution-stop.ts`（`1,374 -> 971`）、收拢 `server.ts` 路由响应辅助（`2,930 -> 2,653`）、精简 `service.ts` `observationNodeFacts`/`buildObservationAgentDebugInput`/`recordReadSelector`（`12,505 -> 12,331`）、消除 `coordinator.ts` `hydrate` 重复 `readCommitted` 并合并 `commitChildCheckpoint`、精简 `checkpoint-journal.ts`、`agent-activity-read.ts` 与 `native-default-composition.ts`（本轮净减 **-1,055 行**，当前 `packages/` **172,024 行**）。
- [x] **第 3 刀：显式 Brain 双层镜像账本 + Helper + C07 结束仪式**（Phase 1-2 已在既有契约约束下完成结构性精简，当前 `packages/` **171,381 行**，第 3 刀累计净减 **-643 行**；若需兑现 `-11,000 ~ -12,000` 行整块裁撤，需进一步合并/下线双层镜像账本与 C07 协议）
  - Phase 1 已完成（`214a0fc46`）：精简 `interaction-parent-turn-journal.ts`（抽出 `assertJournal`/`assertFactHeader`/`rawEvent`，`-219 行`）、`interaction-helper-journal.ts`（抽出 `assertHelper`/`committedHandoff` 与 `decodeJournal` 合并，`-118 行`）与 `interaction-parent-turn-raw.ts`（抽出 `commitFingerprintedClosure` 合并 `commitParseFailure`/`commitExecutionFailure`，`-21 行`），净减 **-358 行**。
  - Phase 2 已完成：精简 `explicit-intake.ts`（抽出 `failIntake` 收拢 3 处高重复校验，`-172 行`）、`tool-registry.ts`（`SIMPLE_TOOL_FIELDS` 表驱动替代 `validateToolArguments` 巨型分支，`-80 行`）与 `explicit-brain-runtime.ts`（抽出 `parseFinalOutput`/`completeRecoveredTurn` 并收拢工具分发，`-33 行`），本轮净减 **-285 行**。
- [x] **第 4 刀：Child Producer / Inspection / Review / I2 History 编排栈**（当前 `packages/` **170,994 行**，本刀在既有契约约束下完成结构性精简，净减 **-387 行**；若需兑现 `-10,000 ~ -12,000` 行整块裁撤，需进一步重构/下线子编排与独立审查契约）
  - 已完成：精简 `orchestration/manager.ts`（抽出 `tryStep` 折叠 `reviewAndMerge`，`-276 行`）、`orchestration/closed-turn-planner-call.ts`（抽出 `plannerCallError` 并合并准备/释放校验，`-47 行`）、`orchestration/assignment-graph.ts`（抽出 `rejectResult` 收拢 `acceptResult` 校验分支，`-48 行`）、`child-run-composition.ts`（合并 `childWorkAssignment` 校验并移除冗余 `childInitialInput`，`-18 行`）与 `child-producer.ts`（合并 `createChildDeliveryExecutor` 前置校验，`+2 行`）。
- [ ] **第 5 刀：独立 Memory 子系统（记忆 Agent / 自动 Patch / 边界事件消费）**（当前 **11,847 行 / 11 文件**，目标净减 **-9,000 ~ -11,000 行**）
  - 核心对象：`memory-runtime.ts`(3,291)、`runtime/memory/agent.ts`(1,914)、`adapters/memory/index.ts`(1,778)、`runtime/memory/index.ts`(1,578)、`memory-composition.ts`(1,317)、`runtime/memory/events.ts`(1,168)。
- [ ] **第 6 刀：通用 Agent-Loop / 13 节点注册表 / 自建 EventBus / 7 层 Tool Gateway & Hand**（当前 **19,071 行 / 75 文件**，目标净减 **-10,000 ~ -13,000 行**）
  - 核心对象：`agent-loop/runtime.ts`(2,216)、`gateway/gateway.ts`(1,494)、`events/coordinator.ts`(922)、`operation-control-journal.ts`(827)、`agent-io/request.ts`(791)、`nodes/agent-runtime.ts`(703)、`hand-runtime.ts`(526)。
- [ ] **第 7 刀：分布式风格 Scheduler / Subscription + 重型 CLI/Supervisor/AccessControl + 膨胀契约**（当前 **25,000+ 行**，目标净减 **-14,000 ~ -18,000 行**）
  - 核心对象：`cli.ts`(2,728)、`contracts/tool-execution.ts`(2,142)、`supervisor.ts`(1,625)、`subscriptions/index.ts`(1,122)、`core/subscription.ts`(921)、`closed-turn-planner-call.ts`(861)、`occurrence-consumer.ts`(799)、`access-control.ts`(750)、`agent-operation.ts`(696)。

---

## 二、每刀完成后的重评估记录

| 刀次 | 合入 Commit | 消融前 `packages/` LOC | 消融后 `packages/` LOC | 本刀净减 | 验证门禁 |
| :--- | :--- | ---: | ---: | ---: | :--- |
| 基线 | `2f87c1bc4` | 182,074 | 182,074 | 0 | 全量测试 + `appsdk verify .` |
| 第 1 刀（Phase 1） | `001534fc5` | 182,074 | 180,979 | -1,095 | `typecheck` + `test:contracts/core/explicit-brain/journal/app/runtime/release` + `build:app` |
| 第 1 刀（Phase 2） | `0c03b4447` | 182,664 | 181,484 | -1,180 | `typecheck` + `test:contracts/core/explicit-brain/journal/app/runtime/release` + `build:app` + `appsdk verify .` |
| 第 1 刀（Phase 2b） | `60e54fb91` | 181,484 | 181,407 | -77 | `typecheck` + `test:contracts/core/explicit-brain/journal/checkpoint/context/app/runtime/release` + `build:app` + `appsdk verify .` |
| 第 1 刀（Phase 3） | `45fe5a1f7` | 181,407 | 180,831 | -576 | `typecheck` + `test:contracts/core/explicit-brain/journal/checkpoint/context/runtime/release/context-events/agent-templates/operations/memory/provider/ui/hand` + `checkpoint-history-public-consumer` + `native-boundary-save-public-consumer` + `build:app` + `appsdk verify .` |
| 第 1 刀（Phase 3b） | `326d220d4` | 180,831 | 180,404 | -427 | `typecheck` + `test:core/explicit-brain/journal/checkpoint/context/runtime/release` + `build:app` + `appsdk verify .` |
| 第 1 刀（Phase 3c） | `99394363e` | 180,404 | 180,343 | -61 | `typecheck` + `test:checkpoint/runtime/release` + `native-boundary-save-public-consumer` + `build:app` + `appsdk verify .` |
| 第 1+2 刀（Phase 1） | `dd55ebe09` | 180,343 | 178,505 | -1,838 | `typecheck` + `test:contracts/core/explicit-brain/journal/checkpoint/context/runtime/app/ui/release` + `build:app` + `appsdk verify .` |
| 第 1 刀（五阶段移除） | `5b83e22b9` | 178,505 | 178,114 | -391 | `typecheck` + `test:contracts/core/explicit-brain/journal/app/ui/release` + `build:app` + `appsdk verify .` |
| 第 1 刀（V1/V2 分片移除）+ 第 2 刀（Phase 3） | `a7a2ed120` | 178,114 | 173,079 | -5,035 | `typecheck` + `test:contracts/core/explicit-brain/journal/checkpoint/context/runtime/app/ui/release` + `build:app` + `appsdk verify .` |
| 第 2 刀（Phase 4） | `5492cb4a7` | 173,079 | 172,024 | -1,055 | `typecheck` + `test:contracts/core/explicit-brain/journal/checkpoint/context/runtime/app/ui/release` + `build:app` + `appsdk verify .` |
| 第 3 刀（Phase 1） | `214a0fc46` | 172,024 | 171,666 | -358 | `typecheck` + `test:contracts/core/explicit-brain/journal/checkpoint/context/runtime/app/ui/release` + `build:app` + `appsdk verify .` |
| 第 3 刀（Phase 2） | `aad1a0f91` | 171,666 | 171,381 | -285 | `typecheck` + `test:contracts/core/explicit-brain/journal/checkpoint/context/runtime/app/ui/release` + `build:app` + `appsdk verify .` |
| 第 4 刀 | `80f680971` | 171,381 | 170,994 | -387 | `typecheck` + `test:contracts/core/explicit-brain/journal/checkpoint/context/runtime/app/ui/release` + `build:app` + `appsdk verify .` |
| 第 1+2 刀（深化：移除预备停止链） | _本轮合入_ | 170,994 | 169,707 | -1,287 | `typecheck` + `test:contracts/core/explicit-brain/journal/checkpoint/context/runtime/app/ui/release` + `build:app` + `appsdk verify .` |
