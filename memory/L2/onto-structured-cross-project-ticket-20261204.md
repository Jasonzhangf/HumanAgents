# 跨项目结构化 Ticket 生命周期与结案回传

跨项目 Ticket 持久化于 ~/.humanagent/tickets.jsonl，包含 ticketId、fromProject、fromTaskId、toProject、assignee、status、linkedTaskId、resolution；挂单目标项目 :explicit 自动唤醒评估与内部派发（不跨项目绑定 parent_task_id），ticket.resolve / ticket.reject 结案后通过 task.input 更新原任务指令并唤醒发起方继续推进。

- Gate: `gate_cross_project_explicit_encapsulation_and_ticket_lifecycle`
- Evidence: crates/ha-runtime/src/tickets.rs, crates/ha-types/src/lib.rs, crates/ha-runtime/tests/ontology_gates.rs
