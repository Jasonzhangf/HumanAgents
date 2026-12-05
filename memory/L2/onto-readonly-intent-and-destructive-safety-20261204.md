# 只读意图边界与破坏性操作安全红线

接到审计/排查/分析等只读请求时，直接执行只读动作且严禁擅自推断或升级为写/改/修操作；若未获用户明确修改指示或涉及高风险编辑，必须先通过 ask.user(question, options) 或 permission.request 询问确认。执行中途临时发现的删除（尤其是批量删除）或格式化操作必须获得用户明确授权；危及整个宿主机系统的操作（如 diskutil erase*/mkfs、rm -rf /、rm -rf ~、dd of=/dev/*、chmod -R 777 /、tmux kill-server 等）必须明确拒绝。

- Gate: `gate_ontology_readonly_intent_and_destructive_safety_guard`
- Evidence: AGENTS.md, crates/ha-config/prompts/base.md, crates/ha-config/prompts/explicit.md, crates/ha-config/prompts/implicit.md, crates/ha-operators/src/tool_ops.rs, crates/ha-runtime/tests/ontology_gates.rs
