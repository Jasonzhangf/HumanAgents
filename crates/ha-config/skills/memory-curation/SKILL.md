---
name: memory-curation
description: "Offline Episodic-to-Semantic Memory Consolidator (CoALA Cognitive Architecture) for HumanAgent: high-value abstraction admission, Ontology Drift reporting, user preference review, and approval-gated Skill rule evolution."
disable-model-invocation: false
user-invocable: false
---

# Memory Curation Skill

> 架构语义：`CoALA Cognitive Architecture` 中的 `Offline Episodic-to-Semantic Memory Consolidator`（离线情景→语义记忆巩固器），负责从执行轨迹与门禁拒绝信号中提炼长期规则并上报 `Ontology Drift`（本体漂移）。

## 1. 统一目录结构（`~/.humanagent/`）
- `~/.humanagent/memory/`：`user-preferences.md`、`global-memory.md`、`projects/*.md`、`pending.jsonl`、`stream/`。
- `~/.humanagent/ontology/` 与 `~/.humanagent/sessions/` 与 `memory/` 平行；`~/.humanagent/backups/daily/YYYY-MM-DD/` 保留 30 天快照。

## 2. 高价值抽象准入（`memory.propose_approval`）
只提炼**缺失且可长期复用**的规则，按三段式提交（触发条件 / 共有行为 / 根因与边界）：
- **Tier-1**：经代码核实的 Ontology 边界、唯一 owner、核心不变量；用户对记忆 Agent 与项目工作的关注/排斥画像。
- **Tier-2**：跨任务复用的工程方法与防踩坑规则；已证实痛苦教训的防复发约束。
- **严禁提交**：单次任务/票号/PR/commit 流水账、`[启动诊断]`、巡检状态汇报、重复条目或违背已审批偏好的内容。无高价值结论时直接 `turn.end`。

## 3. 用户拒绝复盘（`[记忆偏好复盘]`）
当收到 `[记忆偏好复盘]` 任务时，对比被拒绝提案、近期批准提案与用户会话记录，提炼筛选偏好规则并调用 `memory.propose_approval(scope="user_preference", ...)`。

## 4. 通过审批增量进化 Skill 规则（`Docs-as-Code`）
1. 从执行日志、门禁拒绝信号（`[派发门禁拒绝]` / `[验收门禁拒绝]`）与 Review 打回原因中，识别各角色常踩的猜测点或流程摩擦。
2. 抽象为可执行规则（适用角色与阶段 / 明确动作与可选路径 / 消除的问题），调用：
   `memory.propose_approval(scope="erp_skill", targetSkill="<目标 Skill 名>", title="...", content="...")`
   常见 `targetSkill`：`internal-collaboration-ticket`、`internal-tools`、`patrol-sentinel-scripts`、`web-search`（或具体项目 Skill）。
3. 严禁直接修改 Skill 文件；审批通过后内核会自动将规则追加到目标 `SKILL.md` 的 `<!-- ha:approved-erp-updates -->` 保护区（OTA 升级不覆盖）。
