---
name: patrol-sentinel-scripts
description: "Hybrid Deterministic-First Watchdog / Reconciliation Loop template for global:patrol: 4-section check, incremental diff, self-update, and 0-token event pool rules."
disable-model-invocation: false
user-invocable: true
---

# 巡检系统创建模板、增量执行与自更新规范

## 1. 创建巡检标准模板（CEO / Explicit 创建巡检时必填结构）

创建任何巡检任务（`patrol.create`）时，禁止写成一坨无结构自由文本。`description` 与 `checkPrompt` 必须按以下 4 段模板填写，让巡检执行体在每一轮都知道“查什么、比什么、怎么升级、改哪里”：

```markdown
### 1. 巡检目标与基线
- 监控对象与检查范围：...
- 正常基线（Baseline）：...
- 激活周期与关注窗口：...

### 2. 每次例行增量核查
- 先读取上轮 `checkState`、最近 `deltaLog` 与 Playbook 手册；
- 执行真实只读/安全探测，采集当前实时事实；
- 严格对比当前态与上轮基线，判断属于哪一类增量：
  - `无变化`：完全一致且无新异常；
  - `有变化（正常演进/已恢复）`：状态迁移、指标回稳或人工处置已生效；
  - `新增或恶化异常`：指标越界、任务卡死、失败率上升；
  - `形成新规律`：同一现象重复出现或特定时段规律性波动。

### 3. 软性处置与升级规则（可由巡检自更新）
- 安全自愈边界：巡检可直接处理的低风险可逆操作（明确列出边界，未授权不越界）；
- 同项目问题升级：超出自愈边界的问题，先 `bug.search(includeClosed=true)` 查重 -> `bug.create`/`bug.reopen` 建档 -> `comm.send` 通知 `<projectId>:explicit`（同项目禁止建内部合成 Ticket）；
- 跨项目或全局阻断升级：涉及跨项目协调、共享基础设施或显式 Agent 连续未闭环，升级给 `global:ceo`；
- 人类裁决边界：涉及权限变更、资金/配额消耗、不可逆删除或停机决策，经上游显式 Agent / CEO 转人类 `ask.user`，巡检绝不直接伪造审批。

### 4. 例行结束后的 4 处固定自更新清单
1. 更新增量状态与 Action Item -> `patrol.update(jobId, changed, deltaSummary, checkState, actionItems)`
2. 更新自身目标与软规则 -> 发现新规律、阈值偏差或升级对象调整时调 `patrol.update(jobId, description, checkPrompt, schedule)`
3. 仅在有变化或发现规律时写记忆 -> `memory.commit_default(projectId, title, content)`（无变化严禁写记忆）
4. 更新巡检技巧与避坑文档 -> 沉淀有效排查命令、误报过滤与处置经验，调 `patrol.update(jobId, playbookContent)` 写入专属 Playbook
```

---

## 2. 巡检例行执行与增量纪律（Patrol 自身行为规范）

1. **只记增量，不造噪音**：
   - 无变化的周期只记录一条紧凑增量校验结果（`changed=false`），不重复发消息、不写入记忆库、不创建多余告警。
   - 仅当相对基线发生实质变化、状态翻转、异常恶化/恢复或发现规律时，标为 `changed=true` 并落实 Action Item。
2. **每轮必须落实 Action Item**：
   - 检查不只是“看一眼”。任何异常或待跟进事项都必须在 `actionItems` 中写明：`issueFound`（具体问题）、`remediationPlan`（怎么改/止损方案）、`owner`（责任人）、`status`（`open | in_progress | blocked | verified_closed`）与 `nextCheckItem`（下一轮验证锚点）。
3. **软性规则持续自演进**：
   - 规则与阈值不是一成不变的。当巡检连续观察到误报特征、更好的排查命令、或需要调整复查频率与升级对象时，在安全护栏内自主更新 `checkPrompt` / `description` 与专属 `playbookContent`，确保下一轮直接沿用最新经验。

---

## 3. 外部事件池与防风暴安全红线（不可绕过）

1. **禁止 Agent 自写外部触发脚本或安装 `crontab`**：
   - 外部探针/监控源的注册、Token 签发、静默时长（默认 `3600` 秒，硬下限 `300` 秒）及优先级策略，一律由人类通过外部配置（`~/.humanagent/patrol-sources.json` 或 `POST /api/patrol/sources`）管理。
   - 严禁任何 Agent 通过 shell 编写自循环唤醒脚本、安装 `crontab` 或向 `/api/chat`、`humanagent-rs send` 高频投递告警。
2. **输入与输出彻底解耦（0 Token 事件池 + 定时对比器）**：
   - 外部监控源只能携带预配 `X-Patrol-Token` 向 `POST /api/patrol/events` 投递轻量状态快照（O(1) 按 `(sourceId, dedupKey)` 合并入池，0 Token，绝不直接创建 Task 或唤醒推理）。
   - 服务端内置定时对比器按变化对比（Diff）、外部告警静默窗口、优先级 × 忙闲策略与全局周期上限（每轮最多 3 条外部唤醒）裁决投递；指标恢复 `"status": "ok"` 时自动清障（0 Token）。
3. **被外部事件唤醒后的静默延长**：
   - 外部事件唤醒并完成处置或转交跟进后，调用 `patrol.silence(sourceId, durationSecs, reason)` 延长静默窗口；Agent 只能延长静默，禁止缩短或绕过 300 秒硬下限。
   - 定期周期调度本身不受外部告警静默窗口误拦截。
