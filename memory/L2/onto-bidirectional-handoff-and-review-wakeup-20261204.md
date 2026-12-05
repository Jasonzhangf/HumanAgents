# 双向责任交替、波次回收与待验收主动汇报闭环

任务派发转移 current_owner；执行完成、失败或停止必须通过 turn.end 或统一收口将责任交回 creator_id（ReadyForReview / BlockedEscalated）。子波次全部结束（含 ReadyForReview）自动唤醒父任务；顶层任务回到 CEO 或项目显式 Agent 处于 ReadyForReview 时框架自动唤醒发起人向用户汇报，并调用 task.close 正式收口或调用 ask.user(question, options) 提供可点击验收选项，严禁静默僵死。

- Gate: `gate_ready_for_review_wakes_creator_and_ask_user_options`
- Evidence: crates/ha-runtime/src/lib.rs, crates/ha-runtime/src/turn_loop.rs, crates/ha-runtime/src/kernel_tool_dispatch.rs, crates/ha-runtime/tests/ontology_gates.rs
