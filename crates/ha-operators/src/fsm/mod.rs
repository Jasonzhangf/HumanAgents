//! Converged Pure Finite-State-Machine (FSM) Operators for Upper-Layer Domain Objects.
//!
//! Strict Architectural Separation:
//! 1. `enabled_*_operations(state, ctx)` — pure query returning the exact set of operations
//!    enabled/disabled in the current state (plus explicit disabled reason). Consumed identically
//!    by runtime dispatch guards, API projections (`availableOperations`), and UI buttons.
//! 2. `evaluate_*_transition(state, op/target, ctx)` — pure transition validator returning either
//!    the next canonical state / transition plan or a structured refusal reason.
//! 3. `apply_*_event` / `fold_*_journal` — pure deterministic state fold (zero IO).

pub mod approval_policy_op;
pub mod board_fsm_op;
pub mod boot_fsm_op;
pub mod bug_fsm_op;
pub mod circuit_fsm_op;
pub mod cluster_lease_fsm_op;
pub mod design_fsm_op;
pub mod dispatch_policy_op;
pub mod edge_state_fsm_op;
pub mod error_catalog;
pub mod error_fsm_op;
pub use error_catalog::{
    format_agent_error, lookup_agent_error, AgentErrorCategory, AgentErrorCode, AgentErrorSpec,
    AGENT_ERROR_CATALOG,
};
pub mod inbox_fsm_op;
pub mod memory_approval_fsm_op;
pub mod memory_reconcile_fsm_op;
pub mod object_coupling_table;
pub mod patrol_fsm_op;
pub mod queue_admission_op;
pub mod pause_fsm_op;
pub mod plan_step_fsm_op;
pub mod runtime_policy_dag;
pub mod stall_watchdog_op;
pub mod table_engine;
#[cfg(test)]
mod table_matrix_tests;
pub mod task_fsm_op;
pub mod ticket_fsm_op;
pub mod ticket_holder_watchdog_op;
pub mod turn_fsm_op;
pub mod turn_tool_policy_op;

pub use approval_policy_op::{
    authorize_approval_resolution, export_approval_authority_matrix_json,
    export_approval_authority_matrix_markdown, is_external_inbound_role_allowed,
    is_role_workspace_sandbox_unrestricted, lookup_approval_kind_event, lookup_approval_policy,
    lookup_role_policy, lookup_role_policy_for_key, lookup_role_scope_and_tool,
    lookup_sandbox_mode_policy, lookup_scope_visibility, lookup_swarm_role_policy,
    lookup_task_dispatch_policy, projected_approval_authority_rules, resolve_escalation_route,
    resolve_next_approval_escalation, resolve_role_profile_id,
    should_extend_sandbox_with_write_scope, ApprovalKindEventRow, ApprovalPolicyRule,
    ApprovalResolutionDirective, ApprovalResolutionRule, ApprovalRouteEntry, ApprovalRouteTarget,
    ApprovalTrigger, CrossProjectCoordPolicy, ExecutionScopeKind, ResolvedApprovalEscalation,
    RoleApprovalRoutes, RoleProfileId, RoleScopeAndToolRule, SandboxModePolicyRule,
    ScopeVisibilityRule, SwarmRolePolicyRow, TaskCloseAuthorityScope, TaskDispatchPolicyRule,
    ToolConfigAuthority, APPROVAL_KIND_EVENT_TABLE, APPROVAL_RESOLUTION_TABLE,
    SANDBOX_MODE_POLICY_TABLE, SWARM_ROLE_POLICY_TABLE,
};
pub use board_fsm_op::{
    classify_board_lane, classify_board_lane_for_state, BoardLane, BOARD_LANE_TABLE,
};
pub use boot_fsm_op::{
    evaluate_boot_holder_recovery, resolve_boot_recovery_plan, BootHolderRecoveryAction,
    BootHolderRecoveryFacts, BootHolderRecoveryRule, BootRecoveryPlan, BootResumeTask,
    BootWakeHolder, HolderWakeupItem, BOOT_HOLDER_RECOVERY_TABLE,
};
pub use bug_fsm_op::{
    enabled_bug_operations, evaluate_bug_dispatch_gate, evaluate_bug_transition, is_bug_op_enabled,
    project_bug_with_ops, validate_bug_close_no_active_tickets, BugDispatchGateFacts,
    BugDispatchGatePhase, BugDispatchGateRule, BugOp, BugTransitionPlan, BUG_DISPATCH_GATE_TABLE,
};
pub use circuit_fsm_op::{enabled_circuit_operations, evaluate_circuit_transition, CircuitOp};
pub use cluster_lease_fsm_op::{
    enabled_cross_machine_ticket_operations, evaluate_cluster_lease_transition,
    evaluate_cross_machine_ticket_transition, ClusterLeaseDecision, ClusterLeaseEvent,
    ClusterRoleState, CrossMachineTicketOp,
};
pub use design_fsm_op::{
    enabled_design_operations, enabled_design_round_operations, evaluate_design_round_transition,
    evaluate_design_transition, DesignOp, DesignRoundOp,
};
pub use dispatch_policy_op::{
    build_collab_delivery_event_id, dispatch_next_action_hint, evaluate_dispatch_kind_admission,
    evaluate_swarm_role_and_target_admission, evaluate_swarm_send_task_admission,
    lookup_admission_by_task_kind, lookup_admission_by_wire_kind, lookup_dispatch_purpose_policy,
    lookup_subagent_role_dispatch, lookup_task_kind_dispatch, parse_swarm_spawn_role_strict,
    resolve_collab_delivery_event_id, resolve_gate_tier_task_kind, validate_dispatch_archive_facts,
    ArchiveRequirement, CanonicalDispatchKind, DispatchBugFact, DispatchPurposePolicyRow,
    DispatchResponseRow, DispatchReviewPolicy, RequestedSwarmRole, SubagentRoleDispatchRow,
    SwarmDispatchAdmissionRow, SwarmSendTaskAction, SwarmTopologyRoute, TaskKindDispatchRow,
    DISPATCH_PURPOSE_POLICY_TABLE, DISPATCH_RESPONSE_TABLE, SUBAGENT_ROLE_DISPATCH_TABLE,
    SWARM_DISPATCH_ADMISSION_TABLE,
};
pub use edge_state_fsm_op::{
    enabled_browser_arbitrator_ops, enabled_gateway_lifecycle_ops, enabled_patrol_event_ops,
    evaluate_browser_arbitrator_transition, evaluate_gateway_lifecycle_transition,
    evaluate_patrol_event_transition, BrowserArbitratorOp, BrowserArbitratorState,
    GatewayLifecycleOp, GatewayLifecycleState, PatrolEventOp, PatrolEventState,
};
pub use error_fsm_op::{
    classify_error_kind, classify_http_send_error, enabled_error_operations,
    evaluate_retry_policy, evaluate_terminal_escalation, is_provider_error, ErrorHandlingState,
    ErrorKind, ErrorOp, ErrorRetryDecision, HttpSendErrorClassRule, TerminalEscalationInput,
    TerminalEscalationMode, TerminalEscalationPlan, DESIGN_MAX_4XX_RETRY_ATTEMPTS,
    DESIGN_MAX_RETRY_ATTEMPTS, HTTP_SEND_ERROR_CLASS_TABLE, MAX_CONSECUTIVE_TOOL_FAILURES,
};
pub use inbox_fsm_op::{
    enabled_inbox_operations, evaluate_inbox_transition, is_inbox_active, is_inbox_terminal,
    should_reclaim_stale_claimed, InboxOp,
};
pub use memory_approval_fsm_op::{
    enabled_memory_approval_operations, evaluate_memory_approval_transition,
    is_memory_approval_op_enabled, MemoryApprovalOp,
};
pub use memory_reconcile_fsm_op::{
    enabled_memory_conflict_ops, enabled_memory_reconcile_run_ops,
    evaluate_memory_conflict_transition, evaluate_memory_reconcile_run_transition,
    parse_memory_conflict_op, MemoryConflictOp, MemoryConflictState, MemoryReconcileRunOp,
    MemoryReconcileRunState,
};
pub use object_coupling_table::{
    classify_task_conclusion_chat_source, classify_task_input_source,
    evaluate_backend_auto_close_table, evaluate_bug_ticket_conservation,
    evaluate_comm_send_parent_policy, evaluate_comm_send_route,
    evaluate_control_plane_preemption, evaluate_memory_curation_trigger,
    evaluate_notification_wakeup_coalesce, evaluate_review_wakeup_commit_policy,
    evaluate_review_wakeup_route, evaluate_session_chat_visibility,
    evaluate_task_close_ticket_conservation_table, evaluate_task_conclusion_chat_dedupe,
    evaluate_task_outcome_notification_table, evaluate_task_ticket_reuse,
    evaluate_ticket_parent_inheritance, evaluate_turn_end_conservation_table,
    evaluate_user_facing_task_close_delivery,
    export_cross_object_coupling_table_json, resolve_explicit_queue_priority_bonus,
    BackendAutoCloseFacts, BugTicketConservationFacts, BugTicketConservationRule,
    CommSendCreatorMode, CommSendParentPolicy, CommSendRouteRule, CommSendTargetDisposition,
    ControlPlanePreemptionAction, ControlPlanePreemptionFacts, ControlPlanePreemptionRule,
    CrossObjectExitAction, CrossObjectVerdict, ExplicitPriorityRule, MemoryCurationTriggerFacts,
    MemoryCurationTriggerRule, MemoryCurationVerdict, NotificationCoalesceRule,
    NotificationCoalesceVerdict, NotificationWakeDecision, ObjectRelationRule,
    ReviewWakeupCommitDecision, ReviewWakeupCommitFacts, ReviewWakeupCommitPolicyRule,
    ReviewWakeupRouteAction, ReviewWakeupRouteRule,
    SessionChatSource, SessionChatVisibilityRule, TaskCloseTicketConservationFacts,
    TaskCloseTicketConservationRule, TaskConclusionChatDedupeAction, TaskConclusionChatDedupeFacts,
    TaskConclusionChatDedupeRule, TaskInputSourceSpec, TaskOutcomeNotifyAction,
    TaskOutcomeNotifyFacts, TaskOutcomeNotifyRule, TaskOutcomeStatusBucket,
    TaskTicketReuseAction, TaskTicketReuseFacts, TaskTicketReuseRule, TicketParentInheritAction,
    TicketParentInheritFacts, TicketParentInheritRule, TurnEndConservationFacts,
    TurnEndConservationRule, UserFacingTaskCloseDeliveryFacts, UserFacingTaskCloseDeliveryRule,
    UserFacingTaskCloseDeliveryVerdict, BUG_TICKET_CONSERVATION_TABLE,
    COMM_SEND_PARENT_POLICY_TABLE, COMM_SEND_ROUTE_TABLE, CONTROL_PLANE_PREEMPTION_TABLE,
    EXPLICIT_PRIORITY_TABLE, MEMORY_CURATION_TRIGGER_TABLE, NOTIFICATION_COALESCE_TABLE,
    OBJECT_RELATION_TABLE, REVIEW_WAKEUP_COMMIT_POLICY_TABLE,
    REVIEW_WAKEUP_ROUTING_TABLE, SESSION_CHAT_VISIBILITY_TABLE,
    TASK_CLOSE_TICKET_CONSERVATION_TABLE, TASK_CONCLUSION_CHAT_DEDUPE_TABLE,
    TASK_INPUT_SOURCE_TABLE,
    TASK_OUTCOME_NOTIFICATION_TABLE, TASK_TICKET_REUSE_TABLE, TICKET_PARENT_INHERITANCE_TABLE,
    TURN_END_CONSERVATION_TABLE, USER_FACING_TASK_CLOSE_DELIVERY_TABLE,
};
pub use patrol_fsm_op::{
    classify_patrol_overview_card, enabled_patrol_operations, evaluate_patrol_run_finalization,
    evaluate_patrol_schedule_gate, evaluate_patrol_trigger, PatrolOp, PatrolOverviewCardFacts,
    PatrolOverviewCardProjection, PatrolRunFinalizationFacts, PatrolRunFinalizationPlan,
    PatrolRunOutcomeClass, PatrolScheduleGateDecision, PatrolScheduleGateFacts, PatrolStateView,
    PatrolTriggerDecision,
};
pub use queue_admission_op::{
    evaluate_queue_admission, QueueAdmissionDecision, QueueAdmissionFacts,
    QUEUE_ADMISSION_TABLE,
};
pub use pause_fsm_op::{
    enabled_pause_operations, evaluate_pause_transition, PauseOp, PauseStatus,
};
pub use plan_step_fsm_op::{
    enabled_plan_step_operations, evaluate_plan_step_transition,
    reconcile_plan_step_on_task_terminal, PlanStepOp,
};
pub use stall_watchdog_op::{
    classify_stall_watchdog_state, classify_zombie_coord_state, enabled_stall_watchdog_ops,
    enabled_zombie_coord_ops, evaluate_abnormal_child_alert, evaluate_child_wave_continuation_item,
    evaluate_child_wave_settlement, evaluate_orphan_live_pool_anomaly,
    evaluate_review_wakeup_candidate, evaluate_review_wakeup_retry_policy,
    evaluate_stall_candidate_eligibility, evaluate_stall_watchdog_step,
    evaluate_watchdog_orphan_child_prune, evaluate_zombie_coord_step,
    evaluate_zombie_non_blocked_recovery, format_review_wakeup_marker,
    is_child_status_settled_for_wave, is_execution_activity_event,
    is_parent_eligible_for_child_wave_wakeup,
    is_stall_progress_event, parse_review_wakeup_marker, AbnormalChildAlertAction,
    AbnormalChildAlertFacts, AbnormalChildAlertRule, ChildWaveContinuationItemAction,
    ChildWaveContinuationItemFacts, ChildWaveContinuationItemRule, ChildWaveSettlementAction,
    ChildWaveSettlementFacts, ChildWaveSettlementRule, OrphanLivePoolAction, OrphanLivePoolFacts,
    OrphanLivePoolRule, ReviewWakeupCandidateAction, ReviewWakeupCandidateFacts,
    ReviewWakeupCandidateRule, ReviewWakeupRetryAction, ReviewWakeupRetryFacts,
    ReviewWakeupRetryRule, StallCandidateDisposition, StallCandidateFacts, StallCandidateRule,
    StallProgressEventRule, StallWatchdogOp, StallWatchdogState, TaskExecutionActivityEventRule,
    WatchdogOrphanChildPruneAction,
    WatchdogOrphanChildPruneFacts, WatchdogOrphanChildPruneRule, ZombieCoordFacts, ZombieCoordOp,
    ZombieCoordState, ZombieNonBlockedAction, ZombieNonBlockedFacts, ZombieNonBlockedRule,
    ABNORMAL_CHILD_ALERT_TABLE, ANOMALY_WAVE_FRESHNESS_SECS, CHILD_WAVE_CONTINUATION_ITEM_TABLE,
    CHILD_WAVE_SETTLEMENT_TABLE, MAX_REVIEW_WAKEUP_ATTEMPTS, ORPHAN_LIVE_POOL_ANOMALY_TABLE,
    REVIEW_WAKEUP_CANDIDATE_TABLE, REVIEW_WAKEUP_RETRY_COOLDOWN_SECS,
    REVIEW_WAKEUP_RETRY_POLICY_TABLE, STALL_CANDIDATE_ELIGIBILITY_TABLE,
    STALL_PROGRESS_EVENT_TABLE, TASK_EXECUTION_ACTIVITY_EVENT_TABLE,
    WATCHDOG_ORPHAN_CHILD_PRUNE_TABLE, ZOMBIE_COORD_MAX_WAKES,
    ZOMBIE_NON_BLOCKED_RECOVERY_TABLE,
};
pub use runtime_policy_dag::{
    authorize_policy_table_mutation, export_effective_policy_table_json,
    export_runtime_dag_tables_json, resolve_effective_approval_route,
    resolve_effective_approval_route_for_project, resolve_effective_role_sandbox_unrestricted,
    resolve_effective_role_sandbox_unrestricted_for_project,
    resolve_effective_write_scope_extends_sandbox,
    resolve_effective_write_scope_extends_sandbox_for_project, validate_project_policy_override,
    validate_runtime_policy_override, ApprovalRouteOverrideRule, PolicyMutationScope,
    ProjectPolicyOverride, RuntimePolicyTableOverride,
};
pub use table_engine::{
    ontology_enabled_operations, ontology_evaluate_transition, ontology_is_op_enabled,
    table_enabled_operations, table_evaluate_transition, table_is_op_enabled,
    validate_transition_table, TransitionRule,
};
pub use task_fsm_op::{
    classify_task_lifecycle_state, effective_execution_holder, effective_runtime_slot,
    enabled_task_operations, evaluate_task_stage_update, evaluate_task_transition,
    evaluate_timer_fire_admission, is_task_op_enabled, resolve_execution_holder_authority,
    validate_write_scope_authority, ExecutionHolderAuthority, TaskLifecycleState, TaskOp,
    TaskOpContext, TaskTransitionPlan, TimerFireAdmissionAction, TimerFireAdmissionFacts,
    TimerFireAdmissionRule, TIMER_FIRE_ADMISSION_TABLE, TIMER_IDLE_DEBOUNCE_SECS,
};
pub use ticket_fsm_op::{
    apply_ticket_journal_entry, classify_ticket_dispatch_kind, default_task_kind_for_ticket,
    enabled_ticket_operations, enabled_ticket_operations_with_reason, evaluate_ticket_reconcile,
    evaluate_ticket_resolve_guard, evaluate_ticket_transition, fold_ticket_journal,
    is_ticket_terminal, lookup_swarm_dispatch_spec_for_task_kind, lookup_ticket_kind_spec,
    resolve_engineering_ticket_kind_for_dispatch, resolve_ticket_binding_policy,
    should_upgrade_ticket_kind_on_reuse, ticket_binding_reject_reason, ticket_kind_requires_review,
    validate_task_ticket_kind_coupling, TicketBindingAction, TicketBindingDecisionRow,
    TicketBindingSource, TicketJournalFoldOutcome, TicketKindPolicy, TicketKindSpecView,
    classify_ticket_linked_task_fact, TicketLinkedTaskFact, TicketOp, TicketProjection, TicketReconcileAction, TicketReconcileFacts,
    TicketReconcileRule, TicketResolveGuardContext, TICKET_BINDING_POLICY_TABLE,
    TICKET_RECONCILE_TABLE,
};
pub use ticket_holder_watchdog_op::{
    classify_ticket_holder_watchdog_state, enabled_ticket_holder_watchdog_ops,
    evaluate_ticket_holder_watchdog, format_holder_wake_marker, parse_holder_wake_marker,
    TicketHolderWatchdogFacts, TicketHolderWatchdogOp, TicketHolderWatchdogState,
    HOLDER_WATCHDOG_GRACE_SECS, HOLDER_WATCHDOG_MAX_AGE_SECS, HOLDER_WATCHDOG_MAX_WAKES,
    HOLDER_WATCHDOG_WAKE_COOLDOWN_SECS,
};
pub use turn_fsm_op::{
    check_anti_spin_breaker, classify_turn_error_kind,
    detect_runaway_tool_spin, enabled_turn_operations, evaluate_empty_response_retry,
    is_turn_op_enabled,
    evaluate_turn_error_transition, evaluate_turn_model_output, TurnErrorDecision, TurnErrorKind,
    TurnLoopState, TurnModelOutputContext, TurnOp, TurnStepCounters, TurnStepDecision,
    ANTI_SPIN_MAX_STARTS, ANTI_SPIN_WINDOW_MS, MAX_AUTHORITY_NUDGES, MAX_EMPTY_RESPONSE_RETRIES,
};
pub use turn_tool_policy_op::{
    authorize_turn_tool_calls, enabled_turn_tools, resolve_role_tool_definitions,
    resolve_turn_tool_policy, ToolPolicyProfile, TurnToolAuthDecision, TurnToolPolicy,
    TurnToolPolicyInput,
};

pub use appsdk_table_engine::TableFsmEnabledOp as EnabledOp;
