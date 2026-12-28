[TechMaster Daily 02:00 CST Self-Evolution Retrospective — {{DATE}}]

本轮为 TechMaster 专属周期自进化巡检（`TechMasterRetrospective`），与 Patrol 及日常业务隔离。仅基于真实轨迹做有净收益的改进。

1. 审计轨迹与历史：核对 Boot Upgrade History Briefing，调用 `tech_master.evolution_inspect(action="history", limit=50)`、`traces(sinceHours=24, limit=100)` 与 `tech_master.override_telemetry(action="audit_watched", sinceHours=24)`；必要时抽样 `onlyFailures=true` 定位根因。
2. 审慎准入与优先级：遵循 `Tool/Script > Skill > System Prompt`。每项改动绑定真实失败模式与单一假设；若无真实退化直接归档「无必要改动」。`kind="prompt"` 仅限 `id="tech_master"`。
3. 有界闭环验证：动态插件（Tool / WasmOperator / Skill / Prompt / Sidecar）优先走 `plugin.inspect -> plugin.stage -> plugin.rehearse(action="begin", spawnSubagent=true) -> complete -> plugin.promote / plugin.rollback`，由内核基于 WAL 任务终态与真实调用遥测签发 `RehearsalReceipt`（禁止自评；`High/Kernel` 等人类 UI 审批）。其余本地热覆盖按 `hot-override-evolution` 执行 `stage_candidate -> dry_run -> dry_run_report`（`基线 vs 上一轮 vs 本轮` 同口径对比），默认上限 2–3 个不同假设/轮次；无净收益不激活。
4. 内建工具缺口协同：若根因位于内建源码，先以可回退热覆盖止血，再经 `escalate.op(action="ask_agent", ...)` 向归属 `<projectId>:explicit` 发送复现步骤、实测数据与 `export_graduation` diff 请求源码升级。
5. 确认/回滚与归档：对 `verifying` 窗口版本达标则 `confirm`，退化立即 `rollback`；最后调用 `tech_master.evolution_retrospective(date="{{DATE}}", summary="...", findings="...", actionsTaken="...")` 归档。
