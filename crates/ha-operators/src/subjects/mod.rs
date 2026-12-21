//! First-class Subject operators composed as typed `CompositeChip`s.
//!
//! All 82 compiled Subject/operator chips and 4 sealed WASM chips are registered in
//! `REGISTERED_CHIPS_TABLE` and validated at compile time by
//! `#[appsdk_chip_compiler::compile_chips(typed)]`, `pipeline_runtime::ontology::StaticChain`,
//! and `crates/ha-operators/build.rs` gate `[G9]`.
//!
//! A disconnected or mismatched port name fails to compile:
//! ```compile_fail
//! use appsdk_chip_compiler::compile_chips;
//! use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
//!
//! struct ColdPolicy { step_add: u32 }
//! fn step_a(cfg: &ColdPolicy, x: u32) -> Result<u32, String> { Ok(x + cfg.step_add) }
//! fn step_b(_: &ColdPolicy, x: u32) -> Result<u64, String> { Ok(u64::from(x)) }
//!
//! #[compile_chips(typed)]
//! fn broken_port_wiring() -> impl CompositeChip<ColdPolicy, u32, u64> {
//!     StaticChain::bind_chips(
//!         "BrokenPort",
//!         "in_u32",
//!         "out_u64",
//!         [
//!             Chip::new("StepA", "in_u32", "mid_a", Effect::Pure, step_a),
//!             Chip::new("StepB", "wrong_mid", "out_u64", Effect::Pure, step_b),
//!         ],
//!     )
//! }
//! let _ = broken_port_wiring();
//! ```
//!
//! An adjacent Rust output/input type mismatch also fails to compile:
//! ```compile_fail
//! use appsdk_chip_compiler::compile_chips;
//! use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
//!
//! struct ColdPolicy { step_add: u32 }
//! fn step_a(cfg: &ColdPolicy, x: u32) -> Result<u32, String> { Ok(x + cfg.step_add) }
//! fn step_b(_: &ColdPolicy, s: String) -> Result<usize, String> { Ok(s.len()) }
//!
//! #[compile_chips(typed)]
//! fn broken_type_wiring() -> impl CompositeChip<ColdPolicy, u32, usize> {
//!     StaticChain::bind_chips(
//!         "BrokenType",
//!         "in_u32",
//!         "out_len",
//!         [
//!             Chip::new("StepA", "in_u32", "mid", Effect::Pure, step_a),
//!             Chip::new("StepB", "mid", "out_len", Effect::Pure, step_b),
//!         ],
//!     )
//! }
//! let _ = broken_type_wiring();
//! ```
pub mod s1_governance;
pub mod s2_archive;
pub mod s2_bug_automation;
pub mod s3_cluster_ticket_sync;
pub mod s3_commitment;
pub mod s3_in_flight_ticket_ids;
pub mod s4_archive_dag_settlement;
pub mod s4_execution;
pub mod s4_swarm_spawn;
pub mod s5_close_turn_execution_plan;
pub mod s5_stream_step_adjudicator;
pub mod s5_terminal_review_plan;
pub mod s5_tool_sandbox;
pub mod s5_turn_context_plan;
pub mod s5_turn_settlement;
pub mod s5_turn_verification;
pub mod s6_escalation_intake;
pub mod s6_intake_settlement;
pub mod s7_boot_recovery_plan;
pub mod s7_patrol_telemetry;
pub mod s7_stall_deadlock_plan;
pub mod s7_usage_telemetry_plan;
pub mod s7_watchdog_repair_plan;
pub mod s8_design_lifecycle;
pub mod s8_knowledge_design;
pub mod s8_memory_approval_plan;
pub mod s9_edge_channels;
pub mod s10_provider_routing;
pub mod s11_graph_semantic_plan;
pub mod s11_project_center;
pub mod s11_projection;
pub mod s11_runtime_projection_plan;
pub mod s11_session_live_projection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipKind {
    Compiled,
    SealedWasm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegisteredChipEntry {
    pub id: &'static str,
    pub domain: &'static str,
    pub kind: ChipKind,
}

const fn compiled_chip(id: &'static str, domain: &'static str) -> RegisteredChipEntry {
    RegisteredChipEntry { id, domain, kind: ChipKind::Compiled }
}

const fn sealed_chip(id: &'static str, domain: &'static str) -> RegisteredChipEntry {
    RegisteredChipEntry { id, domain, kind: ChipKind::SealedWasm }
}

/// Single unified registry of all compiled `#[compile_chips]` operators and sealed WASM chips.
/// Enforced at compile time by `crates/ha-operators/build.rs` gate `[G9]`.
pub const REGISTERED_CHIPS_TABLE: &[RegisteredChipEntry] = &[
    compiled_chip("shared_main_session_classifier_chip", "shared_chips"),
    compiled_chip("s5_tool_batch_budget_and_file_change_chip", "shared_chips"),
    compiled_chip("s4_timer_wake_settlement_chip", "shared_chips"),
    compiled_chip("s4_dependency_dependents_selector_chip", "shared_chips"),
    compiled_chip("task_ancestry_walker_chip", "shared_chips"),
    compiled_chip("actor_project_attribution_chip", "shared_chips"),
    compiled_chip("shared_fsm_transition_chip", "shared_chips"),
    compiled_chip("shared_time_window_chip", "shared_chips"),
    compiled_chip("shared_actor_role_chip", "shared_chips"),
    compiled_chip("shared_task_lifecycle_chip", "shared_chips"),
    compiled_chip("shared_project_scope_chip", "shared_chips"),
    compiled_chip("shared_review_receipt_chip", "shared_chips"),
    compiled_chip("shared_task_card_projection_chip", "shared_chips"),
    compiled_chip("shared_text_and_token_format_chip", "shared_chips"),
    // Non-subjects operator chips (3)
    compiled_chip("s5_local_browser_strategy_plan", "context_op"),
    compiled_chip("s5_static_system_prompt_plan", "context_op"),
    // s1: governance (2)
    compiled_chip("s1_policy_governance", "s1_governance"),
    compiled_chip("s1_workspace_create", "s1_governance"),
    // s2: archive & bug automation (5)
    compiled_chip("s2_bug_create", "s2_archive"),
    compiled_chip("s2_bug_transition", "s2_archive"),
    compiled_chip("s2_bug_dispatch", "s2_archive"),
    compiled_chip("s2_bug_auto_dispatch_plan", "s2_bug_automation"),
    compiled_chip("s2_audit_task_plan", "s2_bug_automation"),
    compiled_chip("s2_storage_retention_sweep_plan", "s4_archive_dag_settlement"),
    // s3: commitment & cluster ticket sync (6)
    compiled_chip("s3_ticket_create_admission", "s3_commitment"),
    compiled_chip("s3_ticket_dispatch", "s3_commitment"),
    compiled_chip("s3_in_flight_ticket_ids_plan", "s3_in_flight_ticket_ids"),
    compiled_chip("s3_ticket_settlement", "s3_commitment"),
    compiled_chip("s3_remote_ticket_recovery_plan", "s3_cluster_ticket_sync"),
    compiled_chip("s3_incoming_ticket_report_settlement_plan", "s3_cluster_ticket_sync"),
    // s4: execution, archive settlement & swarm spawn (8)
    compiled_chip("s4_task_close_settlement_plan", "s4_archive_dag_settlement"),
    compiled_chip("s4_task_create_admission", "s4_execution"),
    compiled_chip("s4_task_wakeup", "s4_execution"),
    compiled_chip("s4_task_mutation", "s4_execution"),
    compiled_chip("s4_task_close_turn", "s4_execution"),
    compiled_chip("s4_dead_upstream_audit_dispatch", "s4_execution"),
    compiled_chip("s4_dead_upstream_cleanup_handoff", "s4_execution"),
    compiled_chip("s4_swarm_task_spawn", "s4_swarm_spawn"),
    // s5: turn context, stream, tool sandbox, verification & settlement (21)
    compiled_chip("s5_delegated_turn_finish_plan", "s5_close_turn_execution_plan"),
    compiled_chip("s5_turn_end_journal_mutation_plan", "s5_close_turn_execution_plan"),
    compiled_chip("s5_delegated_outcome_notice_plan", "s5_close_turn_execution_plan"),
    compiled_chip("s5_turn_end_post_commit_plan", "s5_close_turn_execution_plan"),
    compiled_chip("s5_stream_step_output_adjudicator", "s5_stream_step_adjudicator"),
    compiled_chip("s5_stream_step_error_adjudicator", "s5_stream_step_adjudicator"),
    compiled_chip("s5_explicit_session_conclusion_plan", "s5_terminal_review_plan"),
    compiled_chip("s5_ticket_delivery_acceptance_plan", "s5_terminal_review_plan"),
    compiled_chip("s5_cascade_close_children_plan", "s5_terminal_review_plan"),
    compiled_chip("s5_tool_sandbox_plan", "s5_tool_sandbox"),
    compiled_chip("s5_turn_context_prefix_and_resume_plan", "s5_turn_context_plan"),
    compiled_chip("s5_turn_context_tail_projection_plan", "s5_turn_context_plan"),
    compiled_chip("s5_step_context_budget_plan", "s5_turn_context_plan"),
    compiled_chip("s5_agy_context_preparation_plan", "s5_turn_context_plan"),
    compiled_chip("s5_checkpoint_rotation_commit_plan", "s5_turn_context_plan"),
    compiled_chip("s5_ownership_return_settlement", "s5_turn_settlement"),
    compiled_chip("s5_hybrid_peer_handoff_settlement", "s5_turn_settlement"),
    compiled_chip("s5_pi_rpc_turn_settlement", "s5_turn_settlement"),
    compiled_chip("s5_tool_exec_gate", "s5_turn_verification"),
    compiled_chip("s5_stream_step_route", "s5_turn_verification"),
    compiled_chip("s5_review_acceptance", "s5_turn_verification"),
    compiled_chip("s5_checkpoint_rotation_response", "s5_turn_verification"),
    compiled_chip("s5_review_tier_plan", "s5_turn_verification"),
    compiled_chip("s5_task_path_review_tier_plan", "s5_turn_verification"),
    // s6: escalation & intake (6)
    compiled_chip("s6_escalation_triage", "s6_escalation_intake"),
    compiled_chip("s6_inbox_intake", "s6_escalation_intake"),
    compiled_chip("s6_chat_intake_route", "s6_escalation_intake"),
    compiled_chip("s6_approval_resolution_plan", "s6_escalation_intake"),
    compiled_chip("s6_intake_settlement", "s6_intake_settlement"),
    // s7: patrol, stall, usage telemetry & watchdog (6)
    compiled_chip("s7_watchdog_sweep", "s7_patrol_telemetry"),
    compiled_chip("s7_patrol_ingest", "s7_patrol_telemetry"),
    compiled_chip("s7_active_stall_sweep_plan", "s7_stall_deadlock_plan"),
    compiled_chip("s7_zombie_and_swarm_deadlock_plan", "s7_stall_deadlock_plan"),
    compiled_chip("s7_usage_telemetry_aggregation", "s7_usage_telemetry_plan"),
    compiled_chip("s7_watchdog_anomaly_repair_plan", "s7_watchdog_repair_plan"),
    compiled_chip("s7_boot_recovery_plan", "s7_boot_recovery_plan"),
    // s8: design lifecycle, knowledge & memory approval (6)
    compiled_chip("s8_design_deliverable_plan", "s8_design_lifecycle"),
    compiled_chip("s8_design_round_settlement", "s8_design_lifecycle"),
    compiled_chip("s8_memory_settlement", "s8_knowledge_design"),
    compiled_chip("s8_design_admission", "s8_knowledge_design"),
    compiled_chip("s8_memory_curation_activation_plan", "s8_memory_approval_plan"),
    compiled_chip("s8_pending_memory_projection_plan", "s8_memory_approval_plan"),
    // s9: edge channels & provider error intake (3)
    compiled_chip("s9_provider_error_intake_plan", "s3_cluster_ticket_sync"),
    compiled_chip("s9_qqbot_inbound", "s9_edge_channels"),
    compiled_chip("s9_cluster_route", "s9_edge_channels"),
    compiled_chip("s9_browser_op_plan", "s9_edge_channels"),
    compiled_chip("s9_browser_takeover_plan", "s9_edge_channels"),
    // s10: provider routing (3)
    compiled_chip("s10_provider_select", "s10_provider_routing"),
    compiled_chip("s10_provider_failover", "s10_provider_routing"),
    compiled_chip("s10_provider_congestion_feedback", "s10_provider_routing"),
    // s11: projections, graphs & live session (15)
    compiled_chip("s11_upstream_dep_readiness_plan", "s11_graph_semantic_plan"),
    compiled_chip("s11_graph_semantic_abstraction_plan", "s11_graph_semantic_plan"),
    compiled_chip("s11_graph_critical_path_plan", "s11_graph_semantic_plan"),
    compiled_chip("s11_project_overview", "s11_project_center"),
    compiled_chip("s11_project_board", "s11_project_center"),
    compiled_chip("s11_member_dual_status", "s11_project_center"),
    compiled_chip("s11_execution_graph", "s11_project_center"),
    compiled_chip("s11_board_projection", "s11_projection"),
    compiled_chip("s11_bug_view_projection", "s11_projection"),
    compiled_chip("s11_dead_upstream_audit_projection", "s11_projection"),
    compiled_chip("s11_callchain_stall_and_live_stats_plan", "s11_runtime_projection_plan"),
    compiled_chip("s11_chat_journal_fold_and_dedupe_plan", "s11_runtime_projection_plan"),
    compiled_chip("s11_session_rollback_and_rerun_plan", "s11_runtime_projection_plan"),
    compiled_chip("s11_live_tool_step_plan", "s11_session_live_projection"),
    compiled_chip("s11_subagent_milestone_plan", "s11_session_live_projection"),
    // Sealed WASM chips (4)
    sealed_chip("inference-hygiene-chip", "wasm_chips::hygiene"),
    sealed_chip("inference-budget-chip", "wasm_chips::budget"),
    sealed_chip("inference-wire-encode-chip", "wasm_chips::wire_encode"),
    sealed_chip("inference-sse-decode-chip", "wasm_chips::sse_decode"),
];

// Compile-time hot-port size lock: no manual runtime sampling list.
const _: () = {
    assert!(core::mem::size_of::<s2_archive::BugTransitionRequest<'static>>() <= 64, "BugTransitionRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s2_archive::BugDispatchRequest<'static>>() <= 32, "BugDispatchRequest exceeds 32B hot-port ceiling");
    assert!(core::mem::size_of::<s2_bug_automation::BugAutoDispatchPlanRequest>() <= 64, "BugAutoDispatchPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s2_bug_automation::AuditTaskPlanRequest>() <= 64, "AuditTaskPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s8_design_lifecycle::DesignDeliverablePlanRequest>() <= 64, "DesignDeliverablePlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s8_design_lifecycle::DesignRoundSettlementRequest>() <= 64, "DesignRoundSettlementRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s8_memory_approval_plan::MemoryCurationActivationRequest>() <= 64, "MemoryCurationActivationRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s8_memory_approval_plan::PendingMemoryProjectionRequest>() <= 64, "PendingMemoryProjectionRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s3_commitment::TicketSettlementRequest<'static>>() <= 64, "TicketSettlementRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s3_cluster_ticket_sync::RemoteTicketRecoveryRequest>() <= 64, "RemoteTicketRecoveryRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s3_cluster_ticket_sync::IncomingTicketReportRequest>() <= 64, "IncomingTicketReportRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s3_cluster_ticket_sync::ProviderErrorIntakeRequest>() <= 64, "ProviderErrorIntakeRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s4_execution::TaskWakeupRequest<'static>>() <= 64, "TaskWakeupRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s4_execution::TaskMutationRequest<'static>>() <= 64, "TaskMutationRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<ha_types::CloseTurnRequest<'static>>() <= 64, "CloseTurnRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_tool_sandbox::ToolSandboxRequest>() <= 64, "ToolSandboxRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_turn_settlement::OwnershipReturnSettlementRequest>() <= 64, "OwnershipReturnSettlementRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_turn_settlement::HybridPeerHandoffRequest>() <= 64, "HybridPeerHandoffRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_terminal_review_plan::ExplicitConclusionPlanRequest>() <= 64, "ExplicitConclusionPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_terminal_review_plan::TicketAcceptancePlanRequest>() <= 64, "TicketAcceptancePlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_terminal_review_plan::CascadeCloseRequest>() <= 64, "CascadeCloseRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_stream_step_adjudicator::StreamStepOutputRequest>() <= 64, "StreamStepOutputRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_stream_step_adjudicator::StreamStepErrorRequest>() <= 64, "StreamStepErrorRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_turn_context_plan::TurnContextPrefixRequest>() <= 64, "TurnContextPrefixRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_turn_context_plan::TurnContextTailRequest>() <= 64, "TurnContextTailRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_turn_context_plan::StepContextBudgetRequest>() <= 64, "StepContextBudgetRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_turn_context_plan::AgyContextPrepRequest>() <= 64, "AgyContextPrepRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_turn_context_plan::CheckpointRotationCommitRequest>() <= 64, "CheckpointRotationCommitRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_close_turn_execution_plan::DelegatedTurnFinishRequest>() <= 64, "DelegatedTurnFinishRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_close_turn_execution_plan::TurnEndJournalMutationRequest>() <= 64, "TurnEndJournalMutationRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_close_turn_execution_plan::TurnEndPostCommitRequest>() <= 64, "TurnEndPostCommitRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s5_close_turn_execution_plan::DelegatedOutcomeNoticeRequest>() <= 64, "DelegatedOutcomeNoticeRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s7_watchdog_repair_plan::WatchdogRepairPlanRequest>() <= 64, "WatchdogRepairPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s7_stall_deadlock_plan::ActiveStallSweepRequest>() <= 64, "ActiveStallSweepRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s7_stall_deadlock_plan::ZombieDeadlockPlanRequest>() <= 64, "ZombieDeadlockPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s7_usage_telemetry_plan::UsageTelemetryPlanRequest>() <= 64, "UsageTelemetryPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s4_archive_dag_settlement::TaskCloseSettlementRequest>() <= 64, "TaskCloseSettlementRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s4_archive_dag_settlement::StorageRetentionSweepRequest>() <= 64, "StorageRetentionSweepRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s6_escalation_intake::EscalationTriageRequest<'static>>() <= 64, "EscalationTriageRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<ha_types::ChatIntakeRouteRequest<'static>>() <= 64, "ChatIntakeRouteRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s6_intake_settlement::SessionSlashPlanRequest>() <= 128, "SessionSlashPlanRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s6_intake_settlement::IntakeSettlementRequest>() <= 64, "IntakeSettlementRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s4_swarm_spawn::SwarmTaskSpawnRequest>() <= 64, "SwarmTaskSpawnRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s9_edge_channels::QqbotInboundRequest<'static>>() <= 64, "QqbotInboundRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s9_edge_channels::BrowserOpPlanRequest>() <= 64, "BrowserOpPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s9_edge_channels::BrowserTakeoverPlanRequest>() <= 64, "BrowserTakeoverPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s7_boot_recovery_plan::BootRecoveryPlanRequest>() <= 64, "BootRecoveryPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<ha_types::ProviderSelectRequest<'static>>() <= 64, "ProviderSelectRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<ha_types::ProviderFailoverRequest<'static>>() <= 64, "ProviderFailoverRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<ha_types::BoardProjectionRequest>() <= 64, "BoardProjectionRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<ha_types::BugViewProjectionRequest<'static>>() <= 64, "BugViewProjectionRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_project_center::ProjectOverviewRequest>() <= 64, "ProjectOverviewRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_project_center::ProjectBoardRequest>() <= 64, "ProjectBoardRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_project_center::ProjectMemberStatusRequest>() <= 64, "ProjectMemberStatusRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_project_center::ProjectExecutionGraphRequest>() <= 64, "ProjectExecutionGraphRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_graph_semantic_plan::UpstreamDepReadinessRequest>() <= 64, "UpstreamDepReadinessRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_graph_semantic_plan::GraphSemanticAbstractionRequest>() <= 64, "GraphSemanticAbstractionRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_graph_semantic_plan::GraphCriticalPathRequest>() <= 64, "GraphCriticalPathRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_runtime_projection_plan::CallChainStallPlanRequest>() <= 64, "CallChainStallPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_runtime_projection_plan::ChatJournalFoldPlanRequest>() <= 64, "ChatJournalFoldPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_runtime_projection_plan::SessionRollbackPlanRequest>() <= 64, "SessionRollbackPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_session_live_projection::LiveToolStepPlanRequest>() <= 64, "LiveToolStepPlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s11_session_live_projection::SubagentMilestonePlanRequest>() <= 64, "SubagentMilestonePlanRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<crate::context_op::LocalBrowserCapabilities>() <= 96, "LocalBrowserCapabilities exceeds 96B hot-port ceiling");
    assert!(core::mem::size_of::<crate::context_op::StaticPromptAssembleRequest<'static>>() <= 64, "StaticPromptAssembleRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<ha_types::PolicyMutationRequest>() <= 128, "PolicyMutationRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<ha_types::DeadUpstreamAuditDispatchRequest>() <= 128, "DeadUpstreamAuditDispatchRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s5_turn_verification::StreamStepRouteRequest>() <= 128, "StreamStepRouteRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s5_turn_verification::CheckpointRotationResponseRequest>() <= 128, "CheckpointRotationResponseRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s9_edge_channels::ClusterRouteRequest>() <= 128, "ClusterRouteRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s2_archive::BugCreateRequest>() <= 128, "BugCreateRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<ha_types::WorkspaceCreateRequest>() <= 128, "WorkspaceCreateRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s3_commitment::TicketDispatchRequest>() <= 128, "TicketDispatchRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s4_execution::TaskCreateAdmissionRequest>() <= 128, "TaskCreateAdmissionRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s5_turn_verification::ToolExecGateRequest>() <= 128, "ToolExecGateRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s5_turn_verification::ReviewAcceptanceRequest>() <= 128, "ReviewAcceptanceRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s6_escalation_intake::InboxIntakeRequest>() <= 128, "InboxIntakeRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s7_patrol_telemetry::PatrolEventIngestRequest>() <= 128, "PatrolEventIngestRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<s8_knowledge_design::MemorySettlementRequest>() <= 128, "MemorySettlementRequest exceeds 128B hot-port ceiling");
    assert!(core::mem::size_of::<crate::checkpoint_tree_op::CheckpointLoadAdmissionRequest>() <= 64, "CheckpointLoadAdmissionRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s10_provider_routing::ProviderCongestionFeedbackRequest>() <= 64, "ProviderCongestionFeedbackRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<ha_types::DeadUpstreamAuditProjectionRequest>() <= 64, "DeadUpstreamAuditProjectionRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<ha_types::DeadUpstreamCleanupHandoffRequest>() <= 64, "DeadUpstreamCleanupHandoffRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s6_escalation_intake::ApprovalResolutionRequest>() <= 64, "ApprovalResolutionRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s7_patrol_telemetry::WatchdogSweepRequest>() <= 64, "WatchdogSweepRequest exceeds 64B hot-port ceiling");
    assert!(core::mem::size_of::<s8_knowledge_design::DesignAdmissionRequest>() <= 64, "DesignAdmissionRequest exceeds 64B hot-port ceiling");
};
