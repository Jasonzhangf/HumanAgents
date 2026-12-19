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
    // Non-subjects operator chips (3)
    compiled_chip("adjudicate_checkpoint_load_plan", "checkpoint_tree_op"),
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
    // s6: escalation & intake (6)
    compiled_chip("s6_escalation_triage", "s6_escalation_intake"),
    compiled_chip("s6_inbox_intake", "s6_escalation_intake"),
    compiled_chip("s6_chat_intake_route", "s6_escalation_intake"),
    compiled_chip("s6_approval_resolution_plan", "s6_escalation_intake"),
    compiled_chip("s6_session_slash_plan", "s6_intake_settlement"),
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
    // s11: projections, graphs & live session (14)
    compiled_chip("s11_upstream_dep_readiness_plan", "s11_graph_semantic_plan"),
    compiled_chip("s11_graph_semantic_abstraction_plan", "s11_graph_semantic_plan"),
    compiled_chip("s11_graph_critical_path_plan", "s11_graph_semantic_plan"),
    compiled_chip("s11_project_overview", "s11_project_center"),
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

#[cfg(test)]
mod tests {
    use core::mem::size_of;
    use ha_types::{
        BoardProjectionRequest, BugViewProjectionRequest, ChatIntakeRouteRequest,
        CloseTurnRequest, ProviderFailoverRequest, ProviderSelectRequest,
    };

    #[test]
    fn chip_spec_hot_port_size_bounds() {
        let sizes = [
            ("BugTransitionRequest", size_of::<super::s2_archive::BugTransitionRequest<'static>>(), 64),
            ("BugDispatchRequest", size_of::<super::s2_archive::BugDispatchRequest<'static>>(), 32),
            ("BugAutoDispatchPlanRequest", size_of::<super::s2_bug_automation::BugAutoDispatchPlanRequest>(), 64),
            ("AuditTaskPlanRequest", size_of::<super::s2_bug_automation::AuditTaskPlanRequest>(), 64),
            ("DesignDeliverablePlanRequest", size_of::<super::s8_design_lifecycle::DesignDeliverablePlanRequest>(), 64),
            ("DesignRoundSettlementRequest", size_of::<super::s8_design_lifecycle::DesignRoundSettlementRequest>(), 64),
            ("MemoryCurationActivationRequest", size_of::<super::s8_memory_approval_plan::MemoryCurationActivationRequest>(), 64),
            ("PendingMemoryProjectionRequest", size_of::<super::s8_memory_approval_plan::PendingMemoryProjectionRequest>(), 64),
            ("TicketSettlementRequest", size_of::<super::s3_commitment::TicketSettlementRequest<'static>>(), 64),
            ("RemoteTicketRecoveryRequest", size_of::<super::s3_cluster_ticket_sync::RemoteTicketRecoveryRequest>(), 64),
            ("IncomingTicketReportRequest", size_of::<super::s3_cluster_ticket_sync::IncomingTicketReportRequest>(), 64),
            ("ProviderErrorIntakeRequest", size_of::<super::s3_cluster_ticket_sync::ProviderErrorIntakeRequest>(), 64),
            ("TaskWakeupRequest", size_of::<super::s4_execution::TaskWakeupRequest<'static>>(), 64),
            ("TaskMutationRequest", size_of::<super::s4_execution::TaskMutationRequest<'static>>(), 64),
            ("CloseTurnRequest", size_of::<CloseTurnRequest<'static>>(), 64),
            ("ToolSandboxRequest", size_of::<super::s5_tool_sandbox::ToolSandboxRequest>(), 64),
            ("OwnershipReturnSettlementRequest", size_of::<super::s5_turn_settlement::OwnershipReturnSettlementRequest>(), 64),
            ("HybridPeerHandoffRequest", size_of::<super::s5_turn_settlement::HybridPeerHandoffRequest>(), 64),
            ("ExplicitConclusionPlanRequest", size_of::<super::s5_terminal_review_plan::ExplicitConclusionPlanRequest>(), 64),
            ("TicketAcceptancePlanRequest", size_of::<super::s5_terminal_review_plan::TicketAcceptancePlanRequest>(), 64),
            ("CascadeCloseRequest", size_of::<super::s5_terminal_review_plan::CascadeCloseRequest>(), 64),
            ("StreamStepOutputRequest", size_of::<super::s5_stream_step_adjudicator::StreamStepOutputRequest>(), 64),
            ("StreamStepErrorRequest", size_of::<super::s5_stream_step_adjudicator::StreamStepErrorRequest>(), 64),
            ("TurnContextPrefixRequest", size_of::<super::s5_turn_context_plan::TurnContextPrefixRequest>(), 64),
            ("TurnContextTailRequest", size_of::<super::s5_turn_context_plan::TurnContextTailRequest>(), 64),
            ("StepContextBudgetRequest", size_of::<super::s5_turn_context_plan::StepContextBudgetRequest>(), 64),
            ("AgyContextPrepRequest", size_of::<super::s5_turn_context_plan::AgyContextPrepRequest>(), 64),
            ("CheckpointRotationCommitRequest", size_of::<super::s5_turn_context_plan::CheckpointRotationCommitRequest>(), 64),
            ("DelegatedTurnFinishRequest", size_of::<super::s5_close_turn_execution_plan::DelegatedTurnFinishRequest>(), 64),
            ("TurnEndJournalMutationRequest", size_of::<super::s5_close_turn_execution_plan::TurnEndJournalMutationRequest>(), 64),
            ("TurnEndPostCommitRequest", size_of::<super::s5_close_turn_execution_plan::TurnEndPostCommitRequest>(), 64),
            ("DelegatedOutcomeNoticeRequest", size_of::<super::s5_close_turn_execution_plan::DelegatedOutcomeNoticeRequest>(), 64),
            ("WatchdogRepairPlanRequest", size_of::<super::s7_watchdog_repair_plan::WatchdogRepairPlanRequest>(), 64),
            ("ActiveStallSweepRequest", size_of::<super::s7_stall_deadlock_plan::ActiveStallSweepRequest>(), 64),
            ("ZombieDeadlockPlanRequest", size_of::<super::s7_stall_deadlock_plan::ZombieDeadlockPlanRequest>(), 64),
            ("UsageTelemetryPlanRequest", size_of::<super::s7_usage_telemetry_plan::UsageTelemetryPlanRequest>(), 64),
            ("TaskCloseSettlementRequest", size_of::<super::s4_archive_dag_settlement::TaskCloseSettlementRequest>(), 64),
            ("StorageRetentionSweepRequest", size_of::<super::s4_archive_dag_settlement::StorageRetentionSweepRequest>(), 64),
            ("EscalationTriageRequest", size_of::<super::s6_escalation_intake::EscalationTriageRequest<'static>>(), 64),
            ("ChatIntakeRouteRequest", size_of::<ChatIntakeRouteRequest<'static>>(), 64),
            ("SessionSlashPlanRequest", size_of::<super::s6_intake_settlement::SessionSlashPlanRequest>(), 128),
            ("IntakeSettlementRequest", size_of::<super::s6_intake_settlement::IntakeSettlementRequest>(), 64),
            ("SwarmTaskSpawnRequest", size_of::<super::s4_swarm_spawn::SwarmTaskSpawnRequest>(), 64),
            ("QqbotInboundRequest", size_of::<super::s9_edge_channels::QqbotInboundRequest<'static>>(), 64),
            ("BrowserOpPlanRequest", size_of::<super::s9_edge_channels::BrowserOpPlanRequest>(), 64),
            ("BrowserTakeoverPlanRequest", size_of::<super::s9_edge_channels::BrowserTakeoverPlanRequest>(), 64),
            ("BootRecoveryPlanRequest", size_of::<super::s7_boot_recovery_plan::BootRecoveryPlanRequest>(), 64),
            ("ProviderSelectRequest", size_of::<ProviderSelectRequest<'static>>(), 64),
            ("ProviderFailoverRequest", size_of::<ProviderFailoverRequest<'static>>(), 64),
            ("BoardProjectionRequest", size_of::<BoardProjectionRequest>(), 64),
            ("BugViewProjectionRequest", size_of::<BugViewProjectionRequest<'static>>(), 64),
            ("ProjectOverviewRequest", size_of::<super::s11_project_center::ProjectOverviewRequest>(), 64),
            ("ProjectMemberStatusRequest", size_of::<super::s11_project_center::ProjectMemberStatusRequest>(), 64),
            ("ProjectExecutionGraphRequest", size_of::<super::s11_project_center::ProjectExecutionGraphRequest>(), 64),
            ("UpstreamDepReadinessRequest", size_of::<super::s11_graph_semantic_plan::UpstreamDepReadinessRequest>(), 64),
            ("GraphSemanticAbstractionRequest", size_of::<super::s11_graph_semantic_plan::GraphSemanticAbstractionRequest>(), 64),
            ("GraphCriticalPathRequest", size_of::<super::s11_graph_semantic_plan::GraphCriticalPathRequest>(), 64),
            ("CallChainStallPlanRequest", size_of::<super::s11_runtime_projection_plan::CallChainStallPlanRequest>(), 64),
            ("ChatJournalFoldPlanRequest", size_of::<super::s11_runtime_projection_plan::ChatJournalFoldPlanRequest>(), 64),
            ("SessionRollbackPlanRequest", size_of::<super::s11_runtime_projection_plan::SessionRollbackPlanRequest>(), 64),
            ("LiveToolStepPlanRequest", size_of::<super::s11_session_live_projection::LiveToolStepPlanRequest>(), 64),
            ("SubagentMilestonePlanRequest", size_of::<super::s11_session_live_projection::SubagentMilestonePlanRequest>(), 64),
            ("LocalBrowserCapabilities", size_of::<crate::context_op::LocalBrowserCapabilities>(), 96),
            ("StaticPromptAssembleRequest", size_of::<crate::context_op::StaticPromptAssembleRequest<'static>>(), 64),
            ("PolicyMutationRequest", size_of::<ha_types::PolicyMutationRequest>(), 128),
            ("DeadUpstreamAuditDispatchRequest", size_of::<ha_types::DeadUpstreamAuditDispatchRequest>(), 128),
            ("StreamStepRouteRequest", size_of::<super::s5_turn_verification::StreamStepRouteRequest>(), 128),
            ("CheckpointRotationResponseRequest", size_of::<super::s5_turn_verification::CheckpointRotationResponseRequest>(), 128),
            ("ClusterRouteRequest", size_of::<super::s9_edge_channels::ClusterRouteRequest>(), 128),
            ("BugCreateRequest", size_of::<super::s2_archive::BugCreateRequest>(), 128),
            ("WorkspaceCreateRequest", size_of::<ha_types::WorkspaceCreateRequest>(), 128),
            ("TicketDispatchRequest", size_of::<super::s3_commitment::TicketDispatchRequest>(), 128),
            ("TaskCreateAdmissionRequest", size_of::<super::s4_execution::TaskCreateAdmissionRequest>(), 128),
            ("ToolExecGateRequest", size_of::<super::s5_turn_verification::ToolExecGateRequest>(), 128),
            ("ReviewAcceptanceRequest", size_of::<super::s5_turn_verification::ReviewAcceptanceRequest>(), 128),
            ("InboxIntakeRequest", size_of::<super::s6_escalation_intake::InboxIntakeRequest>(), 128),
            ("PatrolEventIngestRequest", size_of::<super::s7_patrol_telemetry::PatrolEventIngestRequest>(), 128),
            ("MemorySettlementRequest", size_of::<super::s8_knowledge_design::MemorySettlementRequest>(), 128),
            ("CheckpointLoadAdmissionRequest", size_of::<crate::checkpoint_tree_op::CheckpointLoadAdmissionRequest>(), 64),
            ("ProviderCongestionFeedbackRequest", size_of::<super::s10_provider_routing::ProviderCongestionFeedbackRequest>(), 64),
            ("DeadUpstreamAuditProjectionRequest", size_of::<ha_types::DeadUpstreamAuditProjectionRequest>(), 64),
            ("DeadUpstreamCleanupHandoffRequest", size_of::<ha_types::DeadUpstreamCleanupHandoffRequest>(), 64),
            ("ApprovalResolutionRequest", size_of::<super::s6_escalation_intake::ApprovalResolutionRequest>(), 64),
            ("WatchdogSweepRequest", size_of::<super::s7_patrol_telemetry::WatchdogSweepRequest>(), 64),
            ("DesignAdmissionRequest", size_of::<super::s8_knowledge_design::DesignAdmissionRequest>(), 64),
        ];

        let mut failures = Vec::new();
        for (name, sz, ceiling) in sizes {
            eprintln!("chip_spec_hot_port_size_bounds: {name} = {sz} bytes (ceiling <= {ceiling})");
            if ceiling > 128 {
                failures.push(format!("{name} configured ceiling ({ceiling} bytes) > 128"));
            }
            if sz > ceiling {
                failures.push(format!("{name} ({sz} bytes) exceeded ceiling ({ceiling} bytes)"));
            }
        }
        assert!(
            failures.is_empty(),
            "hot-port bound violations:\n{}",
            failures.join("\n")
        );
        assert!(
            !super::REGISTERED_CHIPS_TABLE.is_empty(),
            "REGISTERED_CHIPS_TABLE must not be empty"
        );
        let mut seen = std::collections::HashSet::new();
        for entry in super::REGISTERED_CHIPS_TABLE {
            assert!(
                seen.insert(entry.id),
                "duplicate chip id `{}` in REGISTERED_CHIPS_TABLE",
                entry.id
            );
        }
    }
}
