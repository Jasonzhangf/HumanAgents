# 防踢皮球状态机熔断、ask.user 明确选项加自定义项与 Live Turn 结案 Recap

1. 防踢皮球熔断：同对 Agent 间无人类新输入连续交接 >= 2 次或累计 >= 4 次自动熔断，禁止反复 A<->B 拉扯，立即转交人类 ask.user 拍板；2. ask.user 必须提供 2-4 个具体可点击选项，后端自动在末尾追加「其他（自定义补充说明）」，点击自定义项直接聚焦输入框；3. 每个 Live Turn 结束（含 turn.end 与 task.close）必须产出 3 层结构化 Recap Checkpoint 并向主会话汇报交付结果。

- Gate: `gate_ontology_anti_pingpong_circuit_breaker_and_ask_custom_option`
- Evidence: docs/architecture/execution-authority-dag.md, crates/ha-runtime/src/lib.rs, crates/ha-runtime/src/kernel_tool_dispatch.rs, crates/ha-runtime/src/escalation.rs, docs/ui/components/task-card.js, docs/ui/dom-events.js, crates/ha-runtime/tests/ontology_gates.rs
