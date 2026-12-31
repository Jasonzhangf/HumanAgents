<!-- project-memory:v1 {"category":"plan","created_at":"","entry_kind":null,"id":"plan-zero-handwritten-reasoning-dispatch-20261231","importance":0,"memory_level":3,"review_evidence":[],"review_status":"unreviewed","rule_control":null,"source_refs":[],"tags":["chip-config","g15-burn","swarm","tunables","zero-handwritten"],"updated_at":""} -->

# Zero-handwritten-logic Phase 1+2 for reasoning, context & task dispatch

Completed via swarm on origin/main b7c8c121a:
1. ContextTunables expanded by 14 fields (total 23/23 wired with real runtime/operator reads, zero dead tunables); checkpoint_op.rs footer updated from checkpoint.op to checkpoint.read / checkpoint.search; tool_exec.rs duplicate spill check removed via ReducedToolRecord.needs_trace_blob_spill.
2. Three new //@chip:circuit-pure chips added: goal_update_plan_op.rs (owns mutate.rs mode/reopen/demote/title/atomic-save plan), shared_main_projection_op.rs (single source replacing duplicated WAL scans in context.rs and checkpoint_op.rs), turn_step_decision_op.rs (owns http_sse.rs calibration, human-input reset via shared TURN_STEP_TWO_FLAG_AND_POLICY_TABLE, and budget/pause/rotation disposition).
3. s6_intake_settlement.rs gained TAG_MENTION_FASTPATH_TABLE; intake.rs unified collect_live_steerable_session_roots.
4. Burned 11 G15 allowlist entries from ha-operators/build.rs (closeout_checklist_op.rs x9, goal_patch_op.rs::is_terminal_portfolio_goal_status, task_ops.rs::can_actor_close_task).
<!-- project-memory:end -->
