//! First-class Subject operators composed as typed `CompositeChip`s.
//!
//! All 59 Subject chips are validated at compile time by
//! `#[appsdk_chip_compiler::compile_chips(typed)]` and `pipeline_runtime::ontology::StaticChain`.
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

        for (name, sz, ceiling) in sizes {
            eprintln!("chip_spec_hot_port_size_bounds: {name} = {sz} bytes (ceiling <= {ceiling})");
            assert!(
                ceiling <= 128,
                "{name} configured ceiling ({ceiling} bytes) must never exceed 128-byte Chip Spec hot-port bound"
            );
            assert!(
                sz <= ceiling,
                "{name} ({sz} bytes) exceeded compact hot-port ceiling ({ceiling} bytes); move heavy snapshots/collections into &C"
            );
        }
    }
}
