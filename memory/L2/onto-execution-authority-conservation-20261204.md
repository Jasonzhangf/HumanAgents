# 执行权守恒：任务关闭前无接收方不得停机（含级联关闭）

任务在正式关闭（task.close）前，执行权（current_owner）必须始终有明确接收方。CEO 或项目显式 Agent 只有在已移交执行权给隐式 Agent/子任务、已通过 ask.user(question, options)/permission.request 移交给人类用户、或已调用 task.close 正式关闭时才可停止本轮；无接收方时调用 turn.end 或纯文本退出将被框架拦截并要求合法移交或兜底转交用户。父任务关闭时自动级联关闭其下 ready_for_review 子任务。

- Gate: `gate_ontology_execution_authority_conservation_and_cascade_close`
- Evidence: AGENTS.md, crates/ha-config/prompts/base.md, crates/ha-runtime/src/kernel_tool_dispatch.rs, crates/ha-runtime/src/turn_loop.rs, crates/ha-runtime/src/lib.rs, crates/ha-runtime/tests/ontology_gates.rs
