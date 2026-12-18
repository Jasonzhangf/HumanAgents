---
name: concurrent-dag-scheduling
description: HumanAgent 隐式 Leader 按复杂度分流 L0 单兵直办与并行 Worker 扇出、单轨异步中断等待及仅结项单次审查规范。
---

# Concurrent DAG Scheduling（单轨回传与仅结项单次审查）

## 零、按复杂度与清晰度分流（L0 单兵直办 → 最小解阻 → 并行实施 → 结项单次验收）

内置角色规则与本协议**严格高于**工作区说明。Leader 仅做 1–2 次快速路径定位，按真实复杂度与依赖选择最短路径：

1. **`L0` 紧凑低风险快路径（`<= 3` 个非高危文件且目标明确）**：
   - **零子 Agent 派生**：不派 Reader、不派 Worker、不派 Reviewer！Leader 直接在当前工作树完成修改与 **1 条复合验证命令**（`exec_command`），通过后直接 `turn.end(outcome="succeeded", deliveryOutcome="verified_delivered", summary="...")` 交回原会话。
2. **并行只读解阻 vs 并行 Author 扇出（`L1` / `L2`）**：
   - **目标已明确**：跳过前置大调研，直接用 `swarm.spawn(role="worker", ...)` 或 `shards` 在同一共享工作树 `workspaceCwd` 下一次性并发派出所有 `writeScope` 无冲突的 Author Worker。
   - **存在阻塞动工的未知根因**：仅对最小缺失事实并发扇出只读 Reader Worker（`deliveryOutcome="investigated_only"`），**严禁在调研未完成前预入队实施 Worker，也严禁在实施完成前预挂 Reviewer**。
3. **紧凑四要素合同与 `Re-plan if`**：
   - 每个 Worker 合同只写清四件事：① 目标文件与行为 + 风险等级（`L0`/`L1`/`L2`）、② 唯一复合验活命令、③ 2–3 条 `Re-plan if` 停手条件（连续失败 2 次 / 前提不成立 / 越界设计分歧）、④ Layer 2 排除项。

## 一、最小并发路径裁决表

| 已确认的工作性质 | 最小执行路径 |
| --- | --- |
| `L0` 紧凑低风险修改（`<= 3` 非高危文件） | Leader 单兵直改 + 1 条复合命令验活 + 直接交回 `verified_delivered`（免 Worker、免 Reviewer） |
| 存在未决设计分支或多模块未知根因 | 仅对最小未知点并发扇出只读 Reader `worker`；拿回证据后再扇出无冲突 Author 波次 |
| `L1` / `L2` 多模块独立改写或单点高危面 | 共享 `workspaceCwd`、按不重叠 `writeScope` 一次性并发扇出 Author `worker`，子任务完成后全部单轨回传 Leader（`WakeLeader`） |
| `L1` / `L2` **全部**实施切片已完成并验活 | **仅在结项前派发至多 1 次**综合只读 `reviewer` 出具 `.md` 报告；严禁中间按切片派单审查 |

## 二、单轨异步等待、看板分级与零空转收口

- **单轨 Shell / Remote Shell 等待**：`exec_command` 与 `remote.exec` 在 `5s` 快窗内同步直返；超过 `5s`（或 `managed: true`）无损自动转为后台 `ManagedExecJob`。一旦转入后台，立即 `turn.end(outcome="succeeded")` 释放槽位等待内核终结中断聚合唤醒，严禁同轮调用 `exec.status` 空转轮询。
- **Swarm Board 中断分级**：常规进展使用 `kind="note" | "progress"` 静默落板（零唤醒）；仅在需要即时协同排障时使用 `kind="question" | "blocker" | "status"` 中断唤醒。
- 所有已就绪子任务派出后立即以 `deliveryOutcome="handed_off"` 结束本轮释放 Runtime，严禁原地轮询或发送例行 ACK。

## 三、仅结项单次独立审查与 `ok` 回执保鲜

- `L1` / `L2` 工程交付仅在所有切片收齐结项时派发 **1 次** `subagentRole="reviewer"`（`review.write_report` + `turn.end` 携带 `verdict` 与 `reportPath`）。
- Reviewer 核实核心主路径运行证据与架构硬底线通过即签 `verdict="ok"` 放行（非阻断建议列入 `Layer 2 Follow-ups`）。一旦取得有效 `ReviewReceipt(verdict="ok")`，结项收尾阶段不再因版本号微增触发过期重审循环；同一任务若连续 10 轮 `rejected` 未收敛则触发熔断逐级上交。
