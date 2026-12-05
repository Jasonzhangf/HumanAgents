# 跨项目封装红线：外部颗粒度止步于项目显式 Agent

外部可访问与管理的颗粒度严格止步于项目的 <project>:explicit（及全局 gp-mvp:ceo）。<project>:implicit 属于项目内部执行颗粒，外部项目与 CEO 严禁直接访问、派发、发消息或挂单到其他项目的 :implicit Agent；scope.status 对外部项目隐藏 implicitAgentKey；跨项目 Ticket、task.create 与 route_project 一律挂单目标项目 :explicit 由其自行内部派发。

- Gate: `gate_cross_project_explicit_encapsulation_and_ticket_lifecycle`
- Evidence: AGENTS.md, crates/ha-runtime/src/kernel_tool_dispatch.rs, crates/ha-runtime/src/lib.rs, crates/ha-runtime/tests/ontology_gates.rs
