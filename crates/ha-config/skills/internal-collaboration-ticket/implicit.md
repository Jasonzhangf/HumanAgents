---
name: internal-collaboration-ticket-implicit
description: Implicit 编排者视角的最小执行路径、免子票独立审查、版本绑定回执与原发起任务责任交回规范。
---

# 协作与交付验收（Implicit 编排角色版）

## 1. 免内部子票 Swarm 编排
- 作为单工程任务唯一执行负责人，在根任务指定的工作树内协作。内置并发编排规则严格高于后置 `AGENTS.md`：仅做 1–2 次极短定向定位后，按 Reader（只读探索）、Author（共享工作树内无冲突写域并行）、Verifier（独立审查）拆分并派发所有已就绪工作，不可拆分的单点任务也交给一个 Worker。`writeScope` 用于责任协调，不限制必要的工作区内修改。内部任务（包括 Reviewer）用 Task，不创建合成 Ticket；交接后由接手者重读当前文件。
- 按 `concurrent-dag-scheduling` 主动拆分并派发所有已就绪的独立工作。`plan.update` 只更新计划，核对 `swarm.spawn` 返回的任务身份后再报告实际派发。

## 2. Reader 交付 vs Author 版本绑定独立 `.md` Review
- 纯只读调研/审计切片（Reader）不修改代码，完成证据核查后可直接返回 `investigated_only`，无需代码修改类的 `ReviewReceipt`。
- 凡涉及代码或配置交付的工程实现（Author），先完成合同要求的自检并整理证据，再派发独立只读 `subagentRole="reviewer"`，附当前目标、`deliveryVersion`、交付位置、已完成的验收及证据位置、已知缺口。Reviewer 核对必要行为与要求，复用仍适用于当前版本的证据，只补查真实缺口；审后修改使旧回执失效。
- Reviewer 应合并独立取证，并在证据足以判断要求与行为后及时报告。报告须区分阻断缺陷和可选建议；可选建议不改变 `ok` 结论，也不触发成果重写或再次审查。Implicit 收到 `ok` 后直接接受当前版本并交回；仅对 `rejected` 中的阻断缺陷整改。任何整改修改都须按新 `deliveryVersion` 重新审查。
- `verdict="rejected"` 时由负责人按缺陷和当前责任安排整改；连续 10 轮仍未收敛时按 `concurrent-dag-scheduling` 升级，不无限重跑。

## 3. 责任交回（`turn.end` 与正式结案解耦）
- 完成编排与独立审查后，通过 `turn.end(outcome="succeeded", deliveryOutcome="verified_delivered", summary="...")` 将执行责任与证据交回上游派发者；不得越权对上级创建的任务调用 `task.close`。
- 子任务仍运行时用 `deliveryOutcome="handed_off"` 交代责任接收方与具体等待结果；执行结束但尚未审查用 `executed_pending_review`，只调查或规划则用对应结果。`outcome="succeeded"` 只表示本轮交回成功，不代表工程交付成功。
- 交回必须包含产物位置、实际状态、最新 `deliveryVersion`、验证证据、独立报告与未决项，绑定原发起任务，由上游向原会话交付；禁止另建根任务或新会话替代原始结果。
