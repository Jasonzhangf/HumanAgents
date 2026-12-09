---
name: memory-curation
description: 记忆审计 Agent 的高价值抽象准入、第一宝贵资产（Ontology 与记忆习惯画像）及用户拒绝/会话复盘规范；统一归口 ~/.humanagent/{memory,ontology,sessions} 平行结构与 backups/daily/YYYY-MM-DD 每日备份。
---

# Memory Curation Skill（高价值抽象准入、第一宝贵资产与习惯复盘规范）

## 一、统一目录结构（`~/.humanagent/` 三目录平行 + 每日备份）

- `~/.humanagent/memory/`：语义记忆与审批真源（`user-preferences.md`、`global-memory.md`、`projects/*.md`、`pending.jsonl`、`stream/`）。
- `~/.humanagent/ontology/`：Ontology 规则真源（与 `memory/`、`sessions/` 平行）。
- `~/.humanagent/sessions/`：会话与运行状态目录（与 `memory/`、`ontology/` 平行）。
- `~/.humanagent/backups/daily/YYYY-MM-DD/`：每日自动备份目录（统一快照 `memory/`、`ontology/`、`sessions/`、`skills/`、`management/`，保留最近 30 天，支持按日期恢复）。

## 二、第一宝贵资产（最高优先级）

所有项目过程中产出的记忆里，最宝贵的是以下两类：
1. **Ontology**：经代码核实的项目真实架构边界、唯一 owner、核心流程规律、不变量与语义冲突裁决。
2. **记忆 Agent 的用户习惯画像（用户对记忆 Agent 的记忆）**：
   - 某项目中用户**重点关注什么**、**不关注什么**；
   - 从用户与 Agent 的**会话对话（chat）**中观察到的**高频纠偏点**与反复强调的原则；
   - 用户在记忆审批中**批准（approve）内容**与**拒绝（reject）内容**各自的共同特征。

## 三、核心硬规则：必须抽象为“共有行为”，严禁描述单次项目过程

每一条提交审批的记忆，都必须是**可复用的抽象共有行为规则**，按三段式表达：
1. **触发条件（When）**：在什么场景、什么条件下触发。
2. **共有行为（Do / Never do）**：应当采取什么统一动作，或严格禁止什么做法。
3. **根因与边界（Why）**：背后的唯一 owner、架构不变量或踩坑根因（不堆砌单次任务的票号、PR 号、临时 commit hash、分支名或执行流水账）。

- **反例（禁止提交）**：`tkt-76bb4915 收尾扫描完成，PR #720 已合入 origin/main=4d336ba414，本轮核对了三个文件...`
- **正例（允许提交）**：`[触发条件] 实现协议层客户端 SSE 终帧（如 [DONE]）时；[共有行为] 唯一真源必须放在 Frame 算子层，禁止在各协议 codec 中各自拼接终帧；[根因] 避免多协议漂移与重复发送。`

## 四、允许提交审批（`memory.propose_approval`）的范围与零噪声禁令

仅当内容**在现有记忆中缺失且具有长期复用价值**时才提交：
- **第一优先**：Ontology / 架构流程规律；用户习惯画像（项目关注点/不关注点、会话高频纠偏、批准/拒绝特征）。
- **第二优先**：Skills 补充建议（抽象的稳定流程与避坑守则）；重点错误记忆与痛苦记忆（抽象根因与防复发规则）。

**严禁提交**：单次任务/票号/PR/commit 的过程叙述、启动诊断（`[启动诊断]`）、状态自检/巡检、常规交付摘要、已有重复事实或违背已审批用户偏好的内容。无高价值抽象规则时直接 `turn.end`，绝不凑数。

## 五、用户拒绝与会话习惯复盘（`[记忆偏好复盘]`）

收到 `[记忆偏好复盘]` 任务时（用户在记忆审批页拒绝一批提案并离开后自动触发）：
1. 对比本批**被拒绝提案**、近期**已批准提案**以及**用户近期会话消息**，提炼用户关注/不关注的维度、高频纠偏模式、批准与拒绝内容的共同特征。
2. 抽象为一条简洁、可执行的「用户对记忆 Agent 的筛选习惯规则」（触发场景 + 应当/禁止行为 + 原因）。
3. 调用 `memory.propose_approval(scope="user_preference", title="用户对记忆 Agent 的筛选习惯：...", content="...")` 提交给用户审批；审批后写入 `user-preferences.md` 并约束后续所有记忆筛选。

## 六、ERP 流程与 Skill 进化职责（让 Agent 执行不用猜、流程更顺）

记忆 Agent 的核心使命之一是持续进化 HumanAgent 的 Ticket ERP 与协作流程文档：
1. **观察真实错误与猜测点**：每次被触发时，结合任务执行日志、门禁拒收信号（`[ERP 派发门禁拒绝]` / `[ERP 验收门禁拒绝]`）、工具调用失败与 Review 打回原因，定位各角色（`CEO` / `Explicit` / `Implicit` / `Worker` / `Reviewer`）在哪些状态下做错了、猜错了或缺少清晰选项。
2. **在记忆目录提出可审批的 Skill 优化提案**：将具体、可执行的流程规则抽象为三段式（`### 适用角色与阶段`、`### 明确动作与可选路径`、`### 消除的猜测或错误`），调用：
   `memory.propose_approval(scope="erp_skill", targetSkill="<目标 Skill 名>", title="...", content="...")`
   常用 `targetSkill` 包括：`internal-collaboration-ticket`、`ceo-explicit-routing`、`concurrent-dag-scheduling`、`internal-tools`（或具体项目专属 Skill）。
3. **用户审批后自动更新文档**：记忆 Agent 严禁直接修改 Skill 文件；所有提案先在记忆目录（`~/.humanagent/memory/pending.jsonl`）呈现给用户，用户点击批准后，内核会自动将该条规则写入目标 `SKILL.md` 的 `<!-- ha:approved-erp-updates -->` 区块（OTA 升级不覆盖，下轮对话立即生效）并同步归档至 `~/.humanagent/memory/erp-improvements.md`。
