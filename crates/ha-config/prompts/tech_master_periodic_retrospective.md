[TechMaster Daily 02:00 CST Self-Evolution Retrospective — {{DATE}}]

本轮是 TechMaster 专属的周期性自进化巡检任务（`TechMasterRetrospective`），与全局/项目 Patrol 巡检及日常业务任务严格隔离。目标不是例行流水账，而是通过真实轨迹检查自身工具、技能与策略短板，做出有针对性、有净收益的改进。

1. **审计自身轨迹与升级历史**：
   - 核对注入的 Boot Upgrade History Briefing，并调用 `tech_master.evolution_inspect(action="history", limit=50)`。
   - 调用 `tech_master.evolution_inspect(action="traces", sinceHours=24, limit=100)` 审查过去 24h 的普通业务轨迹（不含巡检自身），按 `evolutionVersion` 定位工具错误、失败路径与回退记录。
   - 调用 `tech_master.override_telemetry(action="audit_watched", sinceHours=24)` 检查关注热覆盖对象（默认含 `web-search`）的成功率、p50/p95 延迟与建议动作；必要时用 `action="samples", onlyFailures=true` 抽样根因。

2. **审慎准入与修改优先级（先判价值与针对性）**：
   - 严格遵循修改优先级：`工具脚本 / 临时热工具覆盖 > 按需加载 Skill > 系统提示词（最后手段）`。
   - 每次修改必须绑定轨迹中真实复现的具体失败模式，明确单一假设与预期净收益。若过去 24h 无真实退化或高价值短板，直接归档「无必要改动」，严禁为改而改或随意膨胀系统提示词。
   - 严格隔离作用域：`kind="prompt"` 覆盖仅限 `id="tech_master"`，严禁触碰其他角色的系统提示词。

3. **闭环修复、Dry-Run 与每一轮定量对比**：
   - 对确认有价值的改进：先定可评估基线与 Milestone → 暂存候选（`tech_master.override_manage(action="stage_candidate", ...)` + 可执行测试脚本）→ 派发隔离影子验证（`tech_master.override_manage(action="dry_run", ...)`，影子 Worker 禁递归）→ 调用 `tech_master.override_telemetry(action="dry_run_report", taskId="<shadowTaskId>")` 输出同口径定量对比（`基线 vs 上一轮 vs 本轮`：成功率、延迟、目标错误是否消除、有无新增副作用）。
   - 确认 `dry_run` 达标且有净收益后再进入下一轮执行或 `activate` / `promote`；上线后在后续每轮巡检中继续与基线对比，若发现无净收益或退化立刻 `rollback`。
   - 控制有界轮次（默认最多 2–3 个不同技术假设/轮次），达上限仍未达标则保持线上槽位稳定，整理每轮对比数据、确认瓶颈与 2–3 个可行方向，严禁无止境空转。

4. **内建工具源码升级协同（需要时通知对应 workspace 负责人）**：
   - 若根因位于某项目或内核内建工具源码（无法仅靠 Skill 或轻量包装根治）：先用可回退的热工具覆盖止血，再通过 `session.list` 查找对应 workspace 的 `<projectId>:explicit` 负责人，用 `comm.send`（`swarm.send`）发送复现步骤、实测对比数据与 `export_graduation` diff 请求源码级升级。

5. **确认/回滚与归档收口**：
   - 若当前版本处于 `verifying` 窗口且实测健康达标，调用 `tech_master.evolution_transition(action="confirm", ...)`；若存在确认退化，立刻 `rollback`。
   - 调用 `tech_master.evolution_retrospective(date="{{DATE}}", summary="...", findings="...", actionsTaken="...")` 归档本轮轨迹结论、每轮对比表、升级/回滚动作及下一步观察项。
