# Ontology 总表（2026-12-04）：执行权闭环、单显式路由、隐式并发、记忆审计与唯一状态真源

- 日期：2026-12-04
- 权威 DAG 文档：
  - [docs/architecture/execution-authority-dag.md](../../docs/architecture/execution-authority-dag.md)
  - [docs/architecture/concurrent-subagent-standby-dag.md](../../docs/architecture/concurrent-subagent-standby-dag.md)
  - [docs/architecture/multi-machine-daemon-and-single-ceo-dag.md](../../docs/architecture/multi-machine-daemon-and-single-ceo-dag.md)

## 10 条已锁入可执行 Gate 的核心 Ontology

| # | Ontology 规则 | 唯一代码 Owner | 锁定 Gate |
| --- | --- | --- | --- |
| 1 | 禁止在途子任务/Ticket 未结案时提前 `task.close(succeeded)`；Phase 3 覆盖父已关闭的孤儿 `ReadyForReview`；`creator_id="user"` 禁静默 `turn.end`；跨项目 Ticket 结案必有回调唤醒 | `ha-runtime/src/{lib,kernel_tool_dispatch,turn_loop,tickets}.rs` | `gate_task_close_blocks_while_children_live_and_phase3_wakes_orphan_review` (#25) |
| 2 | CEO 语义上下文路由：带 `projectId` 与近期对话上下文，拒绝硬编码字符串劫持 | `ha-runtime/src/intake.rs` | `gate_ceo_intake_routes_project_work_to_project_explicit_never_global_implicit` (#26) |
| 3 | CEO 与显式 Agent 无写文件工具、Schema 剥离 `subagentRole`/`dependsOn`/`writeScope`、禁扇出多 worker（工具+提示词+Skill 三层对齐） | `ha-operators/src/tool_ops.rs` + `ha-config/prompts/{ceo,explicit}.md` + `.agents/skills/` | `gate_explicit_forbids_write_tools_and_subagent_spawn` (#24) |
| 4 | 任务结案（`task.close` / `ticket.resolve`）自动激活独立记忆 Agent（`<proj>:memory`）扫描语义/架构/Skill/记忆并在 `turn.end` 自闭不递归 | `ha-runtime/src/{memory,kernel_tool_dispatch,tickets}.rs` | `gate_memory_agent_activates_on_task_close_and_self_closes_without_recursion` (#27) |
| 5 | 唯一状态投影入口/出口守恒：`global == sum(projects) == sum(agents)`；徽章同时显示忙碌与待审；父完成/子运行胶囊显示执行中；待审批项左侧栏闪动提示 | `ha-operators/src/status_projection_op.rs` + `docs/ui/operators/status-selector.js` | `gate_single_status_projection_conservation` (#28) + `status-selector-single-source.test.mjs` |
| 6 | 隐式 Agent 鼓励 `Plan -> 并发 Execute（同 worktree 互斥 writeScope）-> 独立 Review -> 编排者统一 PR`；Worker 默认可本地 `git commit` 禁 `git push`；原生内部 subagent 优先忽略外界编排 Skill | `ha-config/prompts/implicit.md` + `ha-operators/src/context_op.rs` + `.agents/skills/concurrent-dag-scheduling/` | `gate_implicit_encourages_plan_execute_review_parallel_and_ignores_external_orchestrators` (#29) |
| 7 | 并发 Subagent 事件订阅（`started`/`completed`, `all`/`any`）与零槽位待机，四类死锁数学封口（环路、丢失唤醒、僵尸生产者、槽位饥饿） | `ha-operators/src/dag_sched_op.rs` | `gate_concurrent_subagent_wait_subscription_deadlock_free` (#30) |
| 8 | CEO / 显式 / 记忆 Agent 严格单 Runtime 并发 `= 1`，`comm.send` 合并到已有单 Runtime；仅隐式 Agent 可多并发 | `ha-runtime/src/{lib,kernel_tool_dispatch}.rs` | `gate_explicit_and_ceo_strictly_single_runtime_concurrency_one` (#31) + `gate_comm_send_coalesces_into_single_explicit_runtime` (#33) |
| 9 | 人类消息必先落到 CEO / 显式 Agent，绝不绕过直塞 `:implicit`；非显式 Agent 无 UI 输入框与 API 入口；谁发 Ticket 谁收口；单次派发往前完成严禁同一任务派发两次 | `ha-runtime/src/{intake,kernel_tool_dispatch,tickets}.rs` + `docs/ui/{app.js,index.html}` | `gate_ceo_dispatch_defaults_to_implicit_and_keeps_analysis_tools` + `gate_non_explicit_forbids_direct_user_chat_and_blocks_duplicate_dispatch` (#32) |
| 10 | 待用户审批任务左侧栏闪动提醒 + 显式 Agent 聊天流汇报；`queued` 显示「排队中」不与 `running`「忙碌」混淆 | `docs/ui/views/sidebar-view.js` + `docs/ui/styles.css` + `ha-runtime/src/escalation.rs` | `status-selector-single-source.test.mjs` |
