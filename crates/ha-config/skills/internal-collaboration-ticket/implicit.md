---
name: internal-collaboration-ticket-implicit
description: Implicit 编排 Leader 视角的 L0 直办、单轨 Worker 回传、仅结项单次独立 .md Review 与责任交回规范。
---

# 协作与交付验收（Implicit 编排 Leader 角色版）

## 1. 免内部子票单轨 Swarm 编排
- 作为单工程任务唯一执行负责人，在根任务指定的工作树内协作。内置规则高于后置 `AGENTS.md`：
  - **`L0` 紧凑低风险任务（`<= 3` 个非高危文件、目标明确）**：不拆子任务、不派 Reviewer，Leader 直接完成编辑 + 1 条复合验证命令，一步交回 `verified_delivered`。
  - **`L1` / `L2` 多模块或高危面任务**：仅做 1–2 次极短定向定位后，按 Reader（只读解阻）或 Author（共享工作树内无冲突写域并行）派发已就绪 `Worker`（内部任务全用 Task，不建合成 Ticket；**严禁在中间过程预派或每切片派发 Reviewer**）。
- 所有 `Worker` 与 `Reviewer` 完成后均沿单轨直接交回 Leader（`WakeLeader`）。

## 2. 仅结项单次独立 `.md` Review 与 `ok` 回执保鲜
- 纯只读调研切片（Reader）返回 `investigated_only`，无需 `ReviewReceipt`。
- `L1` / `L2` 代码与配置交付：等**全部**实现切片完成并通过机械编译/测试验证后，仅在结项前派发**至多 1 次**独立只读 `subagentRole="reviewer"`，附当前目标、`deliveryVersion`、变更文件与实测证据。
- Reviewer 合并独立取证并写入 `.md` 报告（区分阻断缺陷与可选建议；可选建议不改变 `ok` 结论）。一旦签发有效 `ReviewReceipt(verdict="ok")` + `reportPath`，Implicit 直接交回 `verified_delivered`——结项收尾阶段无需再因版本号微增触发重复重审；仅当 `verdict="rejected"` 存在真实阻断缺陷时安排修复后再复核（连续 10 轮未收敛则触发熔断上交）。

## 3. 责任交回（`turn.end` 与正式结案解耦）
- 完成执行与验收后，通过 `turn.end(outcome="succeeded", deliveryOutcome="verified_delivered", summary="...")` 将执行责任与证据交回原发起会话；不得越权对上级创建的任务调用 `task.close`。
- 子任务或异步托管命令仍在途时，调用 `turn.end(outcome="succeeded", deliveryOutcome="handed_off", summary="...")` 释放运行槽位等待终结中断唤醒。
