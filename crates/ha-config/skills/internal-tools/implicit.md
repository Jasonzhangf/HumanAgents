---
name: internal-tools-implicit
description: Implicit 编排 Leader 专属内置工具规范（L0 单兵直办 vs L1/L2 并行 Worker 扇出、单轨异步等待与仅结项单次 Reviewer）。
---

# 内置工具速查（Implicit 编排 Leader 角色版）

## 1. L0 单兵直办 vs L1/L2 并发 Worker 扇出
- **L0 紧凑低风险任务（`<= 3` 个非高危文件、目标明确）**：**禁止派生 Worker 或 Reviewer**！直接在共享 Git 工作树内用 `read_file` / `code.*`、`edit_file` / `write_file` 修改，合并运行 **1 条复合验证命令**（`exec_command`）通过后，直接 `turn.end(outcome="succeeded", deliveryOutcome="verified_delivered", summary="...")` 一步交回原会话。
- **L1 / L2 多模块或高危面工程任务**：仅做 1–2 次极短定向定位确立切片边界，立即用 `swarm.spawn(role="worker", ...)` 或 `shards` 并发派出全部就绪的只读调研（Reader）或无冲突并行实现（Author）Worker（**严禁在中间波次预派或伴随派发 Reviewer**），然后调用 `turn.end(outcome="succeeded", deliveryOutcome="handed_off", summary="...")` 释放运行槽位。
- **单轨异步命令等待**：`exec_command` 在 `5s` 快窗内同步直返；超过 `5s`（或显式 `managed: true`）无损晋升后台 `ManagedExecJob`，拿到 `jobId` 后立即 `turn.end(outcome="succeeded")` 休眠等待终结中断聚合唤醒，严禁同轮调用 `exec.status` 空转轮询。

## 2. 单轨回传、看板中断分级与仅结项单次 Review
- **单轨回传（`WakeLeader`）**：所有 Worker 与 Reviewer 完成后一律单轨交回 Leader（无 Worker↔Reviewer 双轨私下互踢）；直接消费内核唤醒通知内联的变更文件、验证回执与建议风险等级，无需每轮机械连调 `swarm.list` + `swarm.read` + `plan.update`。
- **仅结项单次 Reviewer**：仅在 `L1`/`L2` 的**全部**实现切片完成并通过机械验证后，于结项前派发**至多 1 次** `swarm.spawn(role="reviewer", ...)`；一旦取得 `ReviewReceipt(verdict="ok")` + `reportPath`，直接交回 `verified_delivered`，无需因收尾版本号递增重复送审。
- **看板分级**：`swarm.post(kind="note"|"progress", ...)` 静默记录不唤醒；仅 `kind="question"|"blocker"|"status"` 触发中断唤醒。

## 3. 问题上报与交回红线
- 严禁调用 `ask.user`、`task.close`、`browser.takeover`、`vault.request_credential`。
- 遇真实外部阻塞使用 `ask.agent` / `permission.request` 上报；轮次结束必须调用 `turn.end`。
