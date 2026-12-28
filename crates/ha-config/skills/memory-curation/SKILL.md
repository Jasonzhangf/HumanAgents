---
name: memory-curation
description: "CoALA offline episodic-to-semantic memory consolidator: high-value rule admission and Ontology Drift."
disable-model-invocation: false
user-invocable: false
---

# Memory Curation Skill

> 架构语义：`CoALA Cognitive Architecture` 中的 `Offline Episodic-to-Semantic Memory Consolidator`（离线情景→语义记忆巩固器），负责从执行轨迹与门禁拒绝信号中提炼长期规则并上报 `Ontology Drift`（本体漂移）。

## 1. 统一目录结构（`~/.humanagent/`）
- `~/.humanagent/memory/` 分两层：
  - 常驻自动创建文件（仅存最高优先级精简规则，CEO/Explicit 可用 `tool.call(name="user.habits_save", arguments={"target":"memory"|"user", ...})` 更新）：`memory.md`（全局核心不变量）、`USER.md`（用户习惯与审批红线）。
  - 按需目录索引文件（与 Skills 一样仅注入目录索引与行号，正文通过 `read_file` 按需展开）：`global-memory.md`、`user-preferences.md`、`projects/*.md`；另含 `pending.jsonl`、`stream/`。
- `~/.humanagent/ontology/` 与 `~/.humanagent/sessions/` 与 `memory/` 平行；`~/.humanagent/backups/daily/YYYY-MM-DD/` 保留 30 天快照。

## 2. 高价值抽象准入（`ledger.op(action="memory_propose")` → CEO 代审默认入库）
只提炼**缺失且可长期复用**的规则，按三段式提交（触发条件 / 共有行为 / 根因与边界）；提案自动进入 CEO 代审，通过即默认自动入库，用户事后可在已入库记忆中剔除或修改：
- **Tier-1**：经代码核实的 Ontology 边界、唯一 owner、核心不变量；用户对记忆 Agent 与项目工作的关注/排斥画像。
- **Tier-2**：跨任务复用的工程方法与防踩坑规则；已证实痛苦教训的防复发约束。
- **严禁提交**：单次任务/票号/PR/commit 流水账、`[启动诊断]`、巡检状态汇报、重复条目或违背已审批偏好的内容。无高价值结论时直接 `turn.end`。

## 3. 用户拒绝复盘（`[记忆偏好复盘]`）
当收到 `[记忆偏好复盘]` 任务时，对比被拒绝提案、近期批准提案与用户会话记录，提炼筛选偏好规则并调用 `ledger.op(action="memory_propose", ...)`（`scope="user_preference"`）。

## 4. 按需即时触发：用户情绪与纠偏复盘（`needsUserCorrection=true`）
除日常定时审计外，面向用户的反馈工具在用户表达愤怒、不满、纠偏或赞赏时将 `needsUserCorrection` 置为 `true`（或 `1`），框架会立即唤醒 `global:memory` 逐条复盘：
1. 为什么用户现在这次表达了这个情绪（愤怒 / 不满 / 纠偏 / 赞赏）？
2. 这次交互里有什么值得学习或巩固的做法？
3. 当前规则、流程或执行方式有什么需要修改的？
4. 是否需要沉淀记下来（区分长期规律 vs 一次性事件；无长期价值直接 `turn.end`）？
5. 记在哪里：长尾规则经 `ledger.op(action="memory_propose")` 归入 `global_memory`、`user_preference` 或 `project_memory`（CEO 代审默认入库）；若属最高优先级精简常驻规则需更新 `memory.md`/`USER.md` 或 `<workspace>/AGENTS.md`，经 `escalate.op(action="ask_agent", ...)` 向对应显式 Agent 或 CEO 提出更新建议。

## 5. Skill / Prompt 演进边界
- Skill 与 Prompt 属于 Procedural 层，演进统一走 `hot-override-evolution` 或源码 PR；严禁通过 `ledger.op(action="memory_propose")` 修改或追加任何 `SKILL.md` 文件。
