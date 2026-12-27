---
name: memory-curation
description: "CoALA offline episodic-to-semantic memory consolidator: high-value rule admission and Ontology Drift."
disable-model-invocation: false
user-invocable: false
---

# Memory Curation Skill

> 架构语义：`CoALA Cognitive Architecture` 中的 `Offline Episodic-to-Semantic Memory Consolidator`（离线情景→语义记忆巩固器），负责从执行轨迹与门禁拒绝信号中提炼长期规则并上报 `Ontology Drift`（本体漂移）。

## 1. 统一目录结构（`~/.humanagent/`）
- `~/.humanagent/memory/`：`user-preferences.md`、`global-memory.md`、`projects/*.md`、`pending.jsonl`、`stream/`。
- `~/.humanagent/ontology/` 与 `~/.humanagent/sessions/` 与 `memory/` 平行；`~/.humanagent/backups/daily/YYYY-MM-DD/` 保留 30 天快照。

## 2. 高价值抽象准入（`memory.propose_approval` → CEO 代审默认入库）
只提炼**缺失且可长期复用**的规则，按三段式提交（触发条件 / 共有行为 / 根因与边界）；提案自动进入 CEO 代审，通过即默认自动入库，用户事后可在已入库记忆中剔除或修改：
- **Tier-1**：经代码核实的 Ontology 边界、唯一 owner、核心不变量；用户对记忆 Agent 与项目工作的关注/排斥画像。
- **Tier-2**：跨任务复用的工程方法与防踩坑规则；已证实痛苦教训的防复发约束。
- **严禁提交**：单次任务/票号/PR/commit 流水账、`[启动诊断]`、巡检状态汇报、重复条目或违背已审批偏好的内容。无高价值结论时直接 `turn.end`。

## 3. 用户拒绝复盘（`[记忆偏好复盘]`）
当收到 `[记忆偏好复盘]` 任务时，对比被拒绝提案、近期批准提案与用户会话记录，提炼筛选偏好规则并调用 `memory.propose_approval(scope="user_preference", ...)`。

## 4. Skill / Prompt 演进边界
- Skill 与 Prompt 属于 Procedural 层，演进统一走 `hot-override-evolution` 或源码 PR；严禁通过 `memory.propose_approval` 修改或追加任何 `SKILL.md` 文件。
