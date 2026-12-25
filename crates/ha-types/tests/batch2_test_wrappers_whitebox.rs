//! Batch 2 test-only wrapper removal audit.
//!
//! Locks physical removal of production `pub fn` wrappers that had zero production
//! references (only test callers) and whose behavior is covered through the real
//! production entry points already present in each module.

const CONTEXT_BUDGET: &str = include_str!("../../ha-operators/src/subjects/s5_turn_context_plan/context_op/budget.rs");
const CONTEXT_TELEMETRY: &str = include_str!("../../ha-operators/src/subjects/s5_turn_context_plan/context_op/telemetry.rs");
const CIRCUIT_FSM: &str = include_str!("../../ha-operators/src/fsm/circuit_fsm_op.rs");
const STALL_WATCHDOG: &str = include_str!("../../ha-operators/src/fsm/stall_watchdog_op.rs");
const TURN_FSM: &str = include_str!("../../ha-operators/src/fsm/turn_fsm_op.rs");
const MCP_OP: &str = include_str!("../../ha-operators/src/mcp_op.rs");
const STATS_OP: &str = include_str!("../../ha-operators/src/subjects/s7_telemetry/stats_op.rs");
const S4_POLICY: &str = include_str!("../../ha-operators/src/subjects/s4_execution/s4_swarm_spawn/policy.rs");
const TOOL_OPS: &str = include_str!("../../ha-operators/src/tool_ops/mod.rs");
const USER_REPLY_OP: &str = include_str!("../../ha-operators/src/subjects/s6_escalation_intake/user_reply_op.rs");
const WASM_BUDGET: &str = include_str!("../../ha-operators/src/wasm_chips/budget.rs");
const INTAKE: &str = include_str!("../../ha-runtime/src/intake.rs");
const RUNTIME_JOBS: &str = include_str!("../../ha-runtime/src/managed_exec/runtime_jobs.rs");
const REVIEW_GATE: &str = include_str!("../../ha-runtime/src/review_gate.rs");
const CONFIG_TOOLS: &str = include_str!("../../ha-config/src/tools.rs");

#[test]
fn batch2_test_only_wrappers_are_removed_and_production_entries_remain() {
    assert!(!CONTEXT_BUDGET.contains("pub fn for_window("));
    assert!(CONTEXT_BUDGET.contains("pub fn for_window_with_threshold("));

    assert!(!CONTEXT_TELEMETRY.contains("pub const fn as_label("));

    assert!(!CIRCUIT_FSM.contains("pub fn circuit_cooldown_remaining_ms("));
    assert!(CIRCUIT_FSM.contains("pub fn evaluate_circuit_cooldown_window("));

    assert!(!STALL_WATCHDOG.contains("pub const fn internal_blocked("));
    assert!(STALL_WATCHDOG.contains("pub fn evaluate_stall_watchdog_step("));

    assert!(!TURN_FSM.contains("pub fn error_decision("));
    assert!(TURN_FSM.contains("pub fn error_plan("));

    assert!(!MCP_OP.contains("pub fn render_static_mcp_catalog_lines("));
    assert!(MCP_OP.contains("pub fn format_turn_enabled_mcp_servers_header("));

    assert!(!STATS_OP.contains("pub fn aggregate_usage_stats_with_known_patterns("));
    assert!(STATS_OP.contains("pub fn aggregate_usage_stats_with_task_meta("));

    assert!(!S4_POLICY.contains("pub fn expand_swarm_spawn_shards("));
    assert!(S4_POLICY.contains("pub fn expand_swarm_spawn_shards_with_policy("));

    assert!(!TOOL_OPS.contains("pub async fn run_tool_operator("));
    assert!(TOOL_OPS.contains("pub async fn run_tool_operator_with_cancel("));

    assert!(!USER_REPLY_OP.contains("pub fn format_user_reply_markdown("));
    assert!(USER_REPLY_OP.contains("pub fn build_present_batch_from_user_reply("));

    assert!(!WASM_BUDGET.contains("pub fn decide_checkpoint_rotation_wasm("));

    assert!(!INTAKE.contains("pub fn route_to_project_explicit("));
    assert!(INTAKE.contains("execute_cross_project_dispatch_plan("));

    assert!(!RUNTIME_JOBS.contains("pub fn set_exec_sync_grace_ms("));
    assert!(!RUNTIME_JOBS.contains("pub fn set_managed_exec_coalesce_window_ms("));

    assert!(!REVIEW_GATE.contains("pub fn return_ownership_to_creator("));
    assert!(REVIEW_GATE.contains("pub fn try_return_ownership_to_creator_with_report("));

    assert!(!CONFIG_TOOLS.contains("pub fn model_exposed_tools_for_mask("));
    assert!(!CONFIG_TOOLS.contains("pub fn default_allowed_tools("));
    assert!(CONFIG_TOOLS.contains("pub fn authorized_tools_for_mask("));
}
