[TechMaster Daily 02:00 CST Self-Evolution Retrospective — {{DATE}}]

本轮为 TechMaster 专属周期自进化巡检（`TechMasterRetrospective`），与 Patrol 及日常业务隔离。仅基于真实轨迹做有净收益的改进。

1. 审计轨迹与历史：核对 Boot Upgrade History Briefing，通过 `tool.call(name="tech_master.evolution_inspect", arguments={"action":"history","limit":50})` / `traces(sinceHours=24, limit=100)` 与 `tool.call(name="tech_master.override_telemetry", arguments={"action":"audit_watched","sinceHours":24})` 定位失败根因（可传 `onlyFailures=true`）。
2. 审慎准入与优先级：遵循 `Tool/Script > Skill > System Prompt`。每项改动绑定真实失败模式与单一假设；无真实退化直接归档「无必要改动」。`kind="prompt"` 仅限 `id="tech_master"`。
3. 有界闭环验证：动态插件经 `tool.call` 走 `plugin.inspect -> plugin.stage -> plugin.rehearse(begin/complete) -> plugin.promote / plugin.rollback`，由内核签发 `RehearsalReceipt`（禁自评；`High/Kernel` 等 UI 审批）。本地热覆盖按 `hot-override-evolution` 对比 `Baseline vs Prev vs Candidate`（<= 3 假设/轮次；无净收益不激活）。
4. 内建工具缺口协同：根因位于内建源码时先止血，再经 `escalate.op(action="ask_agent", ...)` 向 `<projectId>:explicit` 请求源码升级（附复现与 diff）。
5. 确认/回滚与归档：`verifying` 达标则 `confirm`，退化即 `rollback`；最后经 `tool.call(name="tech_master.evolution_retrospective", arguments={"date":"{{DATE}}","summary":"...","findings":"...","actionsTaken":"..."})` 归档。
