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
pub mod compaction_hygiene_op;
pub mod connection_route_fsm_op;
pub mod cordis_fiber_fsm_op;
pub mod design_fsm_op;
pub mod deadline_guard_op;
pub mod dispatch_policy_op;
pub mod edge_state_fsm_op;
pub mod error_catalog;
pub mod error_fsm_op;
pub mod error_storm_op;
pub mod execution_dag_op;
pub mod goal_update_plan_op;
pub mod hot_override_fsm_op;
pub mod shared_main_projection_op;
pub mod storage_presentation_policy_op;
pub mod turn_step_decision_op;
pub use error_catalog::{
    format_agent_error, lookup_agent_error, AgentErrorCategory, AgentErrorCode, AgentErrorSpec,
    AGENT_ERROR_CATALOG,
};
pub use error_storm_op::{
    evaluate_admit_epoch_mismatch, evaluate_error_storm_admission_gate,
    evaluate_error_storm_backoff_ms, evaluate_error_storm_log_throttle,
    evaluate_queue_epoch_mismatch, AdmitEpochMismatchDisposition,
    ErrorStormAdmissionDisposition, ErrorStormDomain, ErrorStormLogDisposition,
    ErrorStormOutcome, ErrorStormTracker, QueueEpochMismatchDisposition,
    ADMIT_EPOCH_MISMATCH_TABLE, ERROR_STORM_ADMISSION_BREAKER_STREAK,
    ERROR_STORM_ADMISSION_GATE_TABLE, ERROR_STORM_BACKOFF_TABLE, ERROR_STORM_LOG_HEARTBEAT_MS,
    ERROR_STORM_LOG_THROTTLE_TABLE, ERROR_STORM_TRACKER_MAX_KEYS, QUEUE_EPOCH_MISMATCH_TABLE,
};
pub use execution_dag_op::{
    build_goal_update_receipt, evaluate_goal_update_advisory,
    evaluate_project_inflight_task_class, evaluate_session_chat_intake_ingress,
    evaluate_session_ingress_revive, evaluate_swarm_send_routing,
    evaluate_task_update_goal_permission, evaluate_turn_context_inflight_projection,
    format_coordinator_inflight_tail_digest,
    format_coordinator_inflight_tail_digest_with_trajectory, format_self_send_error_hint,
    ActiveBrowserSessionSummary, ActiveManagedExecSummary, GoalUpdateAdvisoryKind,
    GoalUpdateExecutionStep, InflightProjectTaskSummary, ProjectInflightTaskClass,
    SessionChatIntakeIngressDecision, SessionChatIntakeIngressFacts,
    SessionIngressReviveDecision, SessionIngressReviveFacts,
    SwarmSendRouteDecision, SwarmSendRoutingFacts, TaskUpdateGoalPermission,
    TurnContextInflightProjectionMode, GOAL_UPDATE_ADVISORY_POLICY_TABLE,
    GOAL_UPDATE_EXECUTION_DAG_STEPS, MAX_RECEIPT_BROWSER_SESSIONS,
    MAX_RECEIPT_INFLIGHT_TASKS, MAX_RECEIPT_MANAGED_EXEC_JOBS, MAX_TAIL_INFLIGHT_TASKS,
    PROJECT_INFLIGHT_TASK_CLASS_TABLE, SESSION_CHAT_INTAKE_INGRESS_TABLE,
    SESSION_INGRESS_REVIVE_POLICY_TABLE, SWARM_SEND_ROUTING_TABLE,
    TASK_UPDATE_GOAL_PERMISSION_TABLE, TURN_CONTEXT_INFLIGHT_PROJECTION_TABLE,
};
pub mod inbox_fsm_op;
pub mod learned_permission_fsm_op;
pub mod managed_exec_fsm_op;
pub mod memory_approval_fsm_op;
pub mod memory_coalesce_op;
pub mod memory_reconcile_fsm_op;
pub use memory_coalesce_op::{
    evaluate_memory_correction_coalesce, MemoryCorrectionCoalesceDisposition,
    MAX_MEMORY_CORRECTION_QUEUE, MEMORY_CORRECTION_COALESCE_TABLE,
    MEMORY_CORRECTION_COOLDOWN_SECS,
};
pub mod object_coupling_table;
pub mod output_cap_policy_op;
pub mod patrol_fsm_op;
pub mod queue_admission_op;
pub mod pause_fsm_op;
pub mod plan_step_fsm_op;
pub mod plugin_lifecycle_fsm_op;
pub mod repeat_tool_guard_op;
pub mod runtime_policy_dag;
pub mod stall_watchdog_op;
pub mod table_engine;
pub mod task_fsm_op;
pub mod tech_master_evolution_fsm_op;
pub mod ticket_fsm_op;
pub mod tool_permission_policy_op;
pub use tool_permission_policy_op::{
    default_wake_for_comm_tool, evaluate_cluster_stabilize_permission,
    is_breakthrough_execution_tool, is_checkpoint_journal_fold_tool,
    is_checkpoint_save_tool_call, is_clone_context_target_role_allowed,
    is_gated_silent_exec_tool, is_implicit_agent_key,
    is_meta_unwrap_tool, is_patrol_agent_key, is_read_image_tool, is_swarm_board_fold_tool,
    is_swarm_read_fold_tool, is_tech_master_role_profile, is_user_reply_tool_call,
    lookup_tool_capability_for_key,
    lookup_tool_capability_policy, lookup_tool_exec_special_kind, parse_cluster_stabilize_action,
    resolve_approval_tool_decision, ClusterStabilizeAction, ClusterStabilizeAuthDecision,
    ToolCapabilityPolicyRow, ToolExecSpecialKind, APPROVAL_TOOL_DECISION_TABLE,
    BREAKTHROUGH_EXCLUDED_TOOL_GROUPS, BREAKTHROUGH_EXCLUDED_TOOL_OVERRIDES_TABLE,
    CLONE_CONTEXT_TARGET_ROLE_TABLE, CLUSTER_STABILIZE_ACTION_TABLE,
    COMM_SEND_DEFAULT_WAKE_TABLE, GATED_SILENT_EXEC_TOOL_TABLE, TOOL_CAPABILITY_PERMISSION_TABLE,
    TOOL_EXEC_SPECIAL_KIND_TABLE, USER_REPLY_TOOL_TABLE,
};
pub mod turn_fsm_op;
pub mod turn_tool_policy_op;
pub mod upgrade_inbox_fsm_op;

pub use approval_policy_op::{
    authorize_approval_resolution, authorize_approval_resolution_with_role,
    evaluate_correlated_failure_breaker, evaluate_habits_save_scope_for_holder,
    evaluate_session_task_visibility,
    export_approval_authority_matrix_json, format_workspace_orientation_tail,
    is_chat_surface_allowed, is_external_inbound_role_allowed,
    is_role_workspace_sandbox_unrestricted, lookup_approval_kind_event, lookup_approval_policy,
    lookup_permission_learning_tier, lookup_role_policy, lookup_role_policy_for_key,
    lookup_role_scope_and_tool, lookup_sandbox_mode_policy, lookup_scope_visibility,
    lookup_swarm_role_policy, lookup_task_dispatch_policy, projected_approval_authority_rules,
    resolve_agent_session_task_scope, resolve_escalation_route, resolve_next_approval_escalation,
    resolve_role_profile_id, should_extend_sandbox_with_write_scope,
    upsert_or_append_habits_markdown, AgentSessionTaskScopeMode, ApprovalKindEventRow,
    ApprovalPolicyRule, ApprovalResolutionDirective, ApprovalResolutionRule, ApprovalRouteEntry,
    ApprovalRouteTarget, ApprovalTrigger, CorrelatedFailureBreakerRule, CrossProjectCoordPolicy,
    ExecutionScopeKind,
    HabitsSaveScopeRule, PermissionLearningTier, PermissionLearningTierRule,
    ResolvedApprovalEscalation, RoleApprovalRoutes, RoleProfileId, RoleScopeAndToolRule,
    SandboxModePolicyRule, ScopeVisibilityRule, SessionTaskVisibilityFacts,
    SessionTaskVisibilityRule, SoftConfirmClass, SwarmRolePolicyRow, TaskCloseAuthorityScope,
    TaskDispatchPolicyRule, ToolConfigAuthority, AGENT_SESSION_TASK_SCOPE_TABLE,
    APPROVAL_KIND_EVENT_TABLE, APPROVAL_RESOLUTION_TABLE, CORRELATED_FAILURE_BREAKER_TABLE,
    CORRELATED_FAILURE_BREAKER_WINDOW_SECS, HABITS_SAVE_SCOPE_POLICY_TABLE,
    PERMISSION_LEARNING_TIER_TABLE, SANDBOX_MODE_POLICY_TABLE, SESSION_TASK_VISIBILITY_TABLE,
    SWARM_ROLE_POLICY_TABLE,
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
    classify_bug_task_delivery_evidence, enabled_bug_operations, evaluate_bug_dispatch_gate,
    evaluate_bug_transition, is_bug_op_enabled, is_non_resolving_bug_delivery_outcome,
    project_bug_with_ops, BugDispatchGateFacts, BugDispatchGatePhase, BugDispatchGateRule, BugOp,
    BugTaskDeliveryEvidenceFacts, BugTaskDeliveryEvidenceKind, BugTaskDeliveryEvidenceRule,
    BugTransitionPlan, BUG_DISPATCH_GATE_TABLE, BUG_TASK_DELIVERY_EVIDENCE_TABLE,
};
pub use circuit_fsm_op::{CircuitOp};
pub use cluster_lease_fsm_op::{
    evaluate_cluster_lease_transition,
    evaluate_cross_machine_ticket_transition, ClusterLeaseDecision, ClusterLeaseEvent,
    ClusterRoleState, CrossMachineTicketOp,
};
pub use connection_route_fsm_op::{
    apply_route_health_event, build_stun_binding_request, classify_host_route_kind,
    evaluate_route_health_transition, evaluate_route_upgrade_policy, is_private_lan_ipv4,
    is_tailscale_cgnat_ipv4, normalize_route_priority, parse_stun_xor_mapped_ipv4,
    plan_node_routes, reassemble_udp_chunks, resolve_route_cooldown_ms, split_udp_chunks,
    ConnectionRoutePolicyConfig, NodeRouteOverride, NodeRoutePlan, PeerRouteCandidate,
    PlannedRouteEntry, RouteHealthOp, RouteHealthRecord, RouteHealthStatus, RouteSelectionMode,
    RouteUpgradeDecision, TransportRouteKind, UdpPunchAnswer, UdpPunchControlMsg, UdpPunchOffer,
    DEFAULT_DIRECT_CONNECT_TIMEOUT_MS, DEFAULT_PROBE_INTERVAL_SECS, DEFAULT_ROUTE_PRIORITY_TABLE,
    DEFAULT_STUN_SERVERS, DEFAULT_UDP_MAX_CHUNK_BYTES, ROUTE_CANDIDATE_ADMISSION_TABLE,
    ROUTE_COOLDOWN_BACKOFF_TABLE, ROUTE_UPGRADE_POLICY_TABLE,
};
pub use design_fsm_op::{
    design_session_allows_participant_update, enabled_design_operations,
    evaluate_design_round_transition, evaluate_design_transition, is_design_session_running,
    DesignOp, DesignRoundOp,
};
pub use deadline_guard_op::{
    evaluate_deadline_guard, evaluate_unresolved_wait_disposition,
    evaluate_unresolved_wait_guard, DeadlineGuardAction, DeadlineGuardFacts, DeadlineGuardKind,
    DeadlineGuardRule, UnresolvedWaitAdmissionRule, UnresolvedWaitDisposition,
    UnresolvedWaitFacts, DEADLINE_GUARD_TABLE, UNRESOLVED_WAIT_ADMISSION_TABLE,
};
pub use dispatch_policy_op::{
    build_collab_delivery_event_id, dispatch_next_action_hint, evaluate_dispatch_kind_admission,
    evaluate_swarm_role_and_target_admission, evaluate_swarm_send_task_admission,
    lookup_admission_by_task_kind, lookup_admission_by_wire_kind, lookup_dispatch_purpose_policy,
    lookup_subagent_role_dispatch, parse_swarm_spawn_role_strict,
    resolve_collab_delivery_event_id, resolve_gate_tier_task_kind, validate_dispatch_archive_facts,
    validate_swarm_send_task_scope,
    ArchiveRequirement, CanonicalDispatchKind, DispatchBugFact, DispatchPurposePolicyRow,
    DispatchReviewPolicy, RequestedSwarmRole, SameProjectSwarmCallerClass,
    SameProjectSwarmRoleAdmissionRow, SameProjectSwarmRoleVerdict, SubagentRoleDispatchRow,
    SwarmDispatchAdmissionRow, SwarmSendTaskAction, SwarmTopologyRoute, DISPATCH_PURPOSE_POLICY_TABLE,
    DISPATCH_RESPONSE_TABLE, SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE, SUBAGENT_ROLE_DISPATCH_TABLE,
    SWARM_DISPATCH_ADMISSION_TABLE,
};
pub use edge_state_fsm_op::{
    evaluate_browser_arbitrator_transition, evaluate_gateway_lifecycle_transition,
    evaluate_patrol_event_transition, BrowserArbitratorOp, BrowserArbitratorState,
    GatewayLifecycleOp, GatewayLifecycleState, PatrolEventOp, PatrolEventState,
};
pub use error_fsm_op::{
    auto_recovery_cooldown_secs, classify_error_kind, classify_error_recovery_class,
    classify_http_send_error, enabled_error_operations, evaluate_auto_recovery_admission,
    evaluate_manager_supervision_admission, evaluate_retry_policy, evaluate_terminal_escalation,
    format_child_auto_recovery_prompt, format_manager_supervision_prompt,
    format_peer_auto_recovery_prompt, format_root_auto_recovery_prompt, is_provider_error,
    manager_supervision_cooldown_secs, AutoRecoveryAdmissionFacts,
    AutoRecoveryDecision, ErrorHandlingState, ErrorKind, ErrorOp, ErrorRetryDecision,
    HttpSendErrorClassRule, ManagerSupervisionChildReport,
    ManagerSupervisionDecision, ManagerSupervisionFacts, ManagerSupervisionTrigger,
    TerminalEscalationInput, TerminalEscalationMode, TerminalEscalationPlan,
    AUTO_RECOVERY_ADMISSION_TABLE, AUTO_RECOVERY_WAVE_COOLDOWN_SECS,
    DESIGN_MAX_4XX_RETRY_ATTEMPTS, DESIGN_MAX_RETRY_ATTEMPTS, HTTP_SEND_ERROR_CLASS_TABLE,
    MANAGER_SUPERVISION_ADMISSION_TABLE, MANAGER_SUPERVISION_COOLDOWN_TABLE,
    MANAGER_SUPERVISION_RETRY_THRESHOLD, MANAGER_SUPERVISION_TRIGGER_META_TABLE,
    MAX_AUTO_RECOVERY_WAVES, MAX_CONSECUTIVE_TOOL_FAILURES, MAX_MANAGER_SUPERVISION_STALL_WAVES,
};
pub use inbox_fsm_op::{
    evaluate_inbox_reconcile, evaluate_inbox_transition, extract_inbox_ref_ids_from_dedupe_key,
    is_inbox_active, is_inbox_target_slot_consumable, is_inbox_terminal,
    should_complete_claimed_inbox_on_turn_finalize, should_reclaim_stale_claimed,
    InboxFinalizeSettleRule, InboxOp, InboxReconcileAction,
    InboxReconcileFacts, InboxReconcileRule, INBOX_CONSUMABLE_ROLE_TABLE,
    INBOX_FINALIZE_SETTLE_TABLE, INBOX_RECONCILE_TABLE, INBOX_ZOMBIE_TTL_SECS,
};
pub use learned_permission_fsm_op::{
    evaluate_learned_permission_transition, LearnedPermissionEvent, LearnedPermissionStatus,
    LEARNED_PERMISSION_TRANSITION_TABLE,
};
pub use managed_exec_fsm_op::{
    evaluate_exec_job_access, evaluate_exec_status_poll, evaluate_exec_timeout_source,
    evaluate_exec_timeout_update, evaluate_exec_wait_mode, evaluate_managed_exec_delivery,
    evaluate_managed_exec_is_pending, evaluate_managed_exec_status_policy,
    apply_managed_exec_transition, evaluate_managed_exec_transition,
    evaluate_turn_end_managed_exec_gate, format_managed_exec_batch_notice,
    has_prior_same_turn_exec_status_poll, has_unread_managed_exec_input,
    managed_exec_status_zh,
    parse_managed_exec_wake_policy, resolve_exec_total_timeout_ms,
    resolve_managed_exec_timeout_secs, validate_managed_exec_timeout_update, ExecJobAccessAction,
    ExecJobAccessFacts, ExecStatusPollAction, ExecStatusPollFacts, ExecTimeoutSource,
    ExecTimeoutSourceFacts, ExecTimeoutUpdateAction, ExecTimeoutUpdateFacts, ExecWaitMode,
    ExecWaitModeFacts, ManagedExecDeliveryAction, ManagedExecDeliveryFacts,
    ManagedExecPendingRule, ManagedExecStatusPolicy,
    TurnEndManagedExecGateAction, TurnEndManagedExecGateFacts, DEFAULT_EXEC_SYNC_GRACE_MS,
    DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS, DEFAULT_MANAGED_EXEC_TIMEOUT_SECS,
    EXPLICIT_MANAGED_FAST_FAIL_GRACE_MS, MANAGED_EXEC_PENDING_TABLE,
    MANAGED_EXEC_STATUS_POLICY_TABLE, MAX_MANAGED_EXEC_TIMEOUT_SECS, MIN_MANAGED_EXEC_TIMEOUT_SECS,
};
pub use memory_approval_fsm_op::{
    enabled_memory_approval_operations, evaluate_memory_approval_transition,
    is_memory_approval_op_enabled, MemoryApprovalOp,
};
pub use memory_reconcile_fsm_op::{
    evaluate_memory_conflict_transition, evaluate_memory_reconcile_run_transition,
    memory_reconcile_run_transitions, parse_memory_conflict_op, MemoryConflictOp,
    MemoryConflictState, MemoryReconcileRunOp, MemoryReconcileRunState,
};
pub use object_coupling_table::{
    classify_task_conclusion_chat_source, classify_task_input_source,
    evaluate_ask_agent_admission, evaluate_cross_project_task_scope,
    AskAgentAdmissionRule, AskAgentAdmissionVerdict, CrossProjectTaskScopeRule,
    CrossProjectTaskScopeVerdict, ASK_AGENT_ADMISSION_TABLE, CROSS_PROJECT_TASK_SCOPE_TABLE,
    evaluate_backend_auto_close_table, evaluate_bug_ticket_conservation,
    evaluate_comm_send_parent_policy,
    evaluate_comm_send_route,
    evaluate_control_plane_preemption, evaluate_memory_curation_trigger,
    evaluate_notification_wakeup_coalesce, evaluate_session_chat_visibility,
    evaluate_task_close_ticket_conservation_table, evaluate_task_conclusion_chat_dedupe,
    evaluate_task_outcome_notification_table, evaluate_task_ticket_reuse,
    evaluate_ticket_parent_inheritance, evaluate_top_level_close_delivery_outcome,
    evaluate_turn_end_conservation_table, evaluate_user_facing_close_contract,
    evaluate_user_facing_task_close_delivery, evaluate_user_facing_turn_end_idle_delivery,
    resolve_anomaly_escalation_fallback, resolve_outcome_delivery_journal_kind,
    AnomalyEscalationFallback, AnomalyEscalationFallbackRule, BackendAutoCloseFacts,
    BugTicketConservationFacts, BugTicketConservationRule,
    CloseOutcomeKind, CommSendCreatorMode, CommSendParentPolicy, CommSendRouteFacts,
    CommSendRouteRule,
    CommSendTargetDisposition, ControlPlanePreemptionAction, ControlPlanePreemptionFacts,
    ControlPlanePreemptionRule, CrossObjectVerdict, ExplicitPriorityRule,
    MemoryCurationTriggerFacts, MemoryCurationTriggerRule, MemoryCurationVerdict,
    NotificationCoalesceRule, NotificationCoalesceVerdict, NotificationWakeDecision,
            SessionChatSource, SessionChatVisibilityRule, TaskCloseTicketConservationFacts,
    TaskCloseTicketConservationRule, TaskConclusionChatDedupeAction, TaskConclusionChatDedupeFacts,
    TaskConclusionChatDedupeRule, TaskInputSourceSpec, TaskOutcomeNotifyAction,
    TaskOutcomeNotifyFacts, TaskOutcomeNotifyRule, TaskOutcomeStatusBucket,
    TaskTicketReuseAction, TaskTicketReuseFacts, TaskTicketReuseRule, TicketParentInheritAction,
    TicketParentInheritFacts, TicketParentInheritRule, TopLevelCloseDeliveryOutcomeFacts,
    TopLevelCloseDeliveryOutcomeRule, TopLevelCloseDeliveryOutcomeVerdict,
    TurnEndConservationFacts, TurnEndConservationRule, UserFacingCloseContractFacts,
    UserFacingCloseContractRule, UserFacingCloseContractVerdict,
    UserFacingTaskCloseDeliveryFacts, UserFacingTaskCloseDeliveryRule,
    UserFacingTaskCloseDeliveryVerdict, UserFacingTurnEndIdleDeliveryFacts,
    UserFacingTurnEndIdleDeliveryRule, UserFacingTurnEndIdleDeliveryVerdict,
    BUG_TICKET_CONSERVATION_TABLE, COMM_SEND_PARENT_POLICY_TABLE, COMM_SEND_ROUTE_TABLE,
    CONTROL_PLANE_PREEMPTION_TABLE, EXPLICIT_PRIORITY_TABLE, MEMORY_CURATION_TRIGGER_TABLE,
    NOTIFICATION_COALESCE_TABLE, OUTCOME_DELIVERY_JOURNAL_KIND_TABLE,
    ANOMALY_ESCALATION_FALLBACK_TABLE,     SESSION_CHAT_VISIBILITY_TABLE,
    TASK_CLOSE_TICKET_CONSERVATION_TABLE, TASK_CONCLUSION_CHAT_DEDUPE_TABLE,
    TASK_INPUT_SOURCE_TABLE, TASK_OUTCOME_NOTIFICATION_TABLE, TASK_TICKET_REUSE_TABLE,
    TICKET_PARENT_INHERITANCE_TABLE, TOP_LEVEL_CLOSE_DELIVERY_OUTCOME_TABLE,
    TURN_END_CONSERVATION_TABLE, USER_FACING_CLOSE_CONTRACT_TABLE,
    USER_FACING_TASK_CLOSE_DELIVERY_TABLE, USER_FACING_TURN_END_IDLE_DELIVERY_TABLE,
};
pub use patrol_fsm_op::{
    classify_patrol_overview_card, enabled_patrol_operations, evaluate_patrol_execution_track,
    evaluate_patrol_reclassify_mode, evaluate_patrol_run_finalization,
    evaluate_patrol_schedule_gate, evaluate_patrol_script_outcome, evaluate_patrol_trigger,
    is_patrol_active_sweep_round, PatrolExecutionTrackDecision, PatrolExecutionTrackFacts,
    PatrolOp, PatrolOverviewCardFacts, PatrolOverviewCardProjection, PatrolReclassifyAction,
    PatrolRunFinalizationFacts, PatrolRunFinalizationPlan, PatrolRunOutcomeClass,
    PatrolScheduleGateDecision, PatrolScheduleGateFacts, PatrolScriptOutcomeDecision,
    PatrolScriptOutcomeFacts, PatrolStateView, PatrolTriggerDecision,
    DEFAULT_PATROL_ACTIVE_SWEEP_EVERY_N_ROUNDS,
};
pub use queue_admission_op::{
    classify_foreground_load_tier, classify_scheduler_slot,
    evaluate_effective_worker_concurrency, evaluate_background_maintenance_cap,
    SchedulerSlotClass, SchedulerSlotClassRule,
    SCHEDULER_SLOT_CLASS_TABLE, WORKER_CONCURRENCY_FLOOR,
    evaluate_memory_audit_cap, evaluate_project_swarm_concurrency_policy,
    evaluate_queue_admission, is_background_maintenance_role,
    BackgroundMaintenanceConcurrencyRule, ForegroundLoadTier, ProjectConcurrencyTier,
    ProjectOnlineConcurrencyFacts, ProjectSwarmConcurrencyPolicy,
    ProjectSwarmConcurrencyPolicyRule, ProjectSwarmMode,
    QueueAdmissionDecision, QueueAdmissionFacts, BACKGROUND_MAINTENANCE_CONCURRENCY_TABLE,
    DEFAULT_MEMORY_AUDIT_MAX_CONCURRENCY, MAX_BACKGROUND_PATROL_MEMORY_CONCURRENCY,
    MEMORY_AUDIT_CONCURRENCY_POLICY_TABLE, PROJECT_SWARM_CONCURRENCY_POLICY_TABLE,
    QUEUE_ADMISSION_TABLE,
};
pub use pause_fsm_op::{
    evaluate_pause_entry_disposition, evaluate_pause_scope_reconcile, evaluate_pause_transition,
    PauseEntryDisposition, PauseEntryDispositionRule, PauseEntryFacts, PauseOp, PauseScope,
    PauseScopeReconcilePlan, PauseScopeReconcileRule, PauseStatus, PAUSE_ENTRY_DISPOSITION_TABLE,
    PAUSE_SCOPE_RECONCILE_TABLE,
};
pub use plan_step_fsm_op::{
    evaluate_plan_step_transition,
    reconcile_plan_step_on_task_terminal, PlanStepOp,
};
pub use cordis_fiber_fsm_op::{
    enabled_cordis_fiber_operations, evaluate_cordis_fiber_transition,
    evaluate_cordis_upgrade_strategy, is_cordis_fiber_op_enabled, plan_lkg_retention_pruning,
    CordisFiberOp, CordisFiberStatus, CordisUpgradeStrategy, ALL_CORDIS_FIBER_OPS,
    CORDIS_UPGRADE_CASCADE_TABLE, DEFAULT_PLUGIN_HEALTHY_RETENTION,
};
pub use plugin_lifecycle_fsm_op::{
    default_risk_tier_for_kind, enabled_plugin_lifecycle_operations,
    evaluate_plugin_lifecycle_transition, evaluate_plugin_observation_verdict,
    evaluate_plugin_promotion_authority, evaluate_plugin_promotion_authority_with_gate1,
    evaluate_plugin_routing_decision,
    is_kind_transport_compatible, is_plugin_lifecycle_op_enabled, is_rehearsal_receipt_valid,
    is_risk_tier_high_or_kernel, is_sidecar_transport, validate_plugin_manifest,
    PluginLifecycleOp, PluginObservationVerdict, PluginPromotionDecision, PluginRouteTarget,
    ALL_PLUGIN_LIFECYCLE_OPS, DEFAULT_PLUGIN_CIRCUIT_BREAKER_THRESHOLD,
    DEFAULT_PLUGIN_OBSERVATION_WINDOW_MS, PLUGIN_DEFAULT_RISK_TIER_TABLE,
    PLUGIN_KIND_TRANSPORT_COMPAT_TABLE, PLUGIN_OBSERVATION_VERDICT_TABLE,
    PLUGIN_PROMOTION_AUTHORITY_TABLE, PLUGIN_RISK_HUMAN_GATE_TABLE, PLUGIN_ROUTING_DECISION_TABLE,
    PLUGIN_TRANSPORT_IS_SIDECAR_TABLE,
};
pub use stall_watchdog_op::{
    evaluate_boot_review_wakeup_hydration, evaluate_stall_candidate_eligibility,
    evaluate_stall_watchdog_step, format_review_wakeup_marker, is_execution_activity_event,
    is_stall_progress_event, merge_review_wakeup_markers, parse_review_wakeup_marker,
    BootReviewWakeupHydrationAction, BootReviewWakeupHydrationFacts, BootReviewWakeupHydrationRule,
    StallCandidateDisposition, StallCandidateFacts, StallCandidateRule,
    StallWatchdogOp, StallWatchdogState,
    BOOT_REVIEW_WAKEUP_HYDRATION_TABLE, STALL_CANDIDATE_ELIGIBILITY_TABLE,
    STALL_PROGRESS_EVENT_TABLE, TASK_EXECUTION_ACTIVITY_EVENTS,
};
pub use runtime_policy_dag::{
    authorize_policy_table_mutation, export_effective_policy_table_json,
    resolve_effective_role_sandbox_unrestricted_for_project,
    resolve_effective_write_scope_extends_sandbox_for_project, validate_project_policy_override,
    validate_runtime_policy_override, ApprovalRouteOverrideRule, PolicyMutationScope,
    ProjectPolicyOverride, RuntimePolicyTableOverride,
};
pub use table_engine::{
    ontology_enabled_operations, ontology_evaluate_transition, ontology_is_op_enabled,
    table_evaluate_transition, TransitionRule,
};
pub use task_fsm_op::{
    classify_task_lifecycle_state, effective_execution_holder, effective_runtime_slot,
    enabled_task_operations, evaluate_task_stage_update, evaluate_task_transition,
    evaluate_timer_fire_admission, is_task_op_enabled, resolve_execution_holder_authority,
    validate_write_scope_authority, ExecutionHolderAuthority, TaskLifecycleState, TaskOp,
    TaskOpContext, TaskTransitionPlan, TimerFireAdmissionAction, TimerFireAdmissionFacts,
    TimerFireAdmissionRule, TIMER_FIRE_ADMISSION_TABLE, TIMER_IDLE_DEBOUNCE_SECS,
};
pub use hot_override_fsm_op::{
    aggregate_telemetry_records, evaluate_hot_override_fallback, evaluate_hot_override_transition,
    evaluate_tech_master_override_target_scope,
    validate_hot_tool_manifest, validate_override_slug, validate_relative_override_path,
    AssetLayerSource, DryRunBinding, EvolutionRecommendation, HotOverrideEntryState, HotOverrideFallbackDecision,
    HotOverrideFallbackRule, HotOverrideKind, HotOverrideOp, HotOverrideRecommendationRule,
    HotOverrideRegistryState, HotOverrideStatus, HotOverrideTechMasterScopeRule,
    HotOverrideTechMasterScopeVerdict, HotToolManifest, OverrideTelemetryRecord,
    PromptOverrideMode, SourceTelemetryStats, TargetAuditVerdict, TargetTelemetrySummary,
    TelemetryThresholds,
    WatchedEvolutionTarget, WatchedTargetsConfig, DEFAULT_CIRCUIT_BREAKER_THRESHOLD,
    DEFAULT_TOOL_OVERRIDE_TIMEOUT_MS, DEFAULT_WATCH_MIN_SAMPLES,
    DEFAULT_WATCH_TARGET_SUCCESS_RATE_PCT, HOT_OVERRIDE_FALLBACK_TABLE,
    HOT_OVERRIDE_RECOMMENDATION_TABLE, HOT_OVERRIDE_TECH_MASTER_TARGET_SCOPE_TABLE,
    MAX_HOT_OVERRIDE_CONTENT_BYTES, MAX_HOT_OVERRIDE_TEST_BYTES,
};
pub use tech_master_evolution_fsm_op::{
    evaluate_tech_master_confirm_gate,
    evaluate_tech_master_daily_retrospective_gate, evaluate_tech_master_evolution_transition,
    evaluate_tech_master_promote_gate, evaluate_tech_master_rollback_gate,
    evaluate_tech_master_watchdog, format_tech_master_boot_history_briefing,
    format_tech_master_prompt_overlay_section, validate_tech_master_evolution_candidate,
    DailyRetrospectiveDecision, EvolutionCandidateManifest, EvolutionConfirmGuardFacts,
    EvolutionContentBundle, EvolutionHistoryEntry, EvolutionHistoryEventKind,
    EvolutionLifecycleState, EvolutionOp, EvolutionPromoteGuardFacts,
    EvolutionRollbackGuardFacts, EvolutionStatus, EvolutionTestCaseReceipt,
    EvolutionTestEvidence, EvolutionWatchdogAction, TECH_MASTER_BASE_VERSION,
    TECH_MASTER_CONFIRM_GATE_TABLE, TECH_MASTER_DEFAULT_VERIFY_WINDOW_SECS,
    TECH_MASTER_PROMOTE_GATE_TABLE, TECH_MASTER_RETROSPECTIVE_GATE_TABLE,
    TECH_MASTER_RETROSPECTIVE_HOUR_CST, TECH_MASTER_ROLLBACK_GATE_TABLE,
    TECH_MASTER_VERIFY_TIMEOUT_REASON, TECH_MASTER_WATCHDOG_TABLE,
};
pub use ticket_fsm_op::{
    apply_ticket_journal_entry, classify_ticket_dispatch_kind, default_task_kind_for_ticket,
    enabled_ticket_operations_with_reason, evaluate_ticket_reconcile,
    evaluate_ticket_resolve_guard, evaluate_ticket_transition, fold_ticket_journal,
    is_ticket_terminal, lookup_ticket_kind_spec,
    should_upgrade_ticket_kind_on_reuse, ticket_kind_requires_review,
    validate_task_ticket_kind_coupling, TicketBindingAction, TicketBindingDecisionRow,
    TicketBindingSource, TicketJournalFoldOutcome, TicketKindPolicy, TicketKindSpecView,
    classify_ticket_linked_task_fact, TicketLinkedTaskFact, TicketOp, TicketProjection, TicketReconcileAction, TicketReconcileFacts,
    TicketReconcileRule, TicketResolveGuardContext, TICKET_BINDING_POLICY_TABLE,
    TICKET_RECONCILE_TABLE,
};
pub use turn_fsm_op::{
    classify_turn_error_kind, enabled_turn_operations, evaluate_empty_response_retry,
    is_turn_op_enabled,
    evaluate_turn_model_output, TurnErrorDecision, TurnErrorKind,
    TurnLoopState, TurnModelOutputContext, TurnOp, TurnStepCounters, TurnStepDecision,
    MAX_AUTHORITY_NUDGES, MAX_EMPTY_RESPONSE_RETRIES,
};
pub use turn_tool_policy_op::{
    authorize_turn_tool_calls, resolve_role_tool_definitions,
    resolve_turn_tool_policy, ToolPolicyProfile, TurnToolAuthDecision, TurnToolPolicy,
    TurnToolPolicyInput,
};
pub use upgrade_inbox_fsm_op::{
    classify_upgrade_target_category, compute_upgrade_dedup_key, enabled_upgrade_inbox_operations,
    evaluate_upgrade_authority, evaluate_upgrade_inbox_transition, is_upgrade_inbox_op_enabled,
    normalize_upgrade_category, UpgradeAuthorityVerdict, UpgradeInboxOp, ALL_UPGRADE_INBOX_OPS,
    UPGRADE_AUTHORITY_DECISION_TABLE, UPGRADE_CATEGORY_HIGH_RISK, UPGRADE_CATEGORY_KERNEL_OTA,
    UPGRADE_CATEGORY_LOW_RISK, UPGRADE_TARGET_CATEGORY_TABLE,
};
pub use compaction_hygiene_op::{
    compose_checkpoint_result_with_recent_quote, evaluate_compaction_pressure_backoff,
    omit_oldest_tool_pair_safe_messages, render_recent_messages_quote_pure,
    update_compaction_pressure_state, CompactionPressureBackoffRule,
    CompactionPressureDisposition, CompactionPressureEvent, CompactionPressureState,
    COMPACTION_PRESSURE_BACKOFF_TABLE, MAX_COMPACTION_PRESSURE_FAILURES, MAX_SUMMARY_OMISSIONS,
    RECENT_QUOTE_MAX_CHARS, SUMMARY_TOOL_RESULT_HEAD_CHARS, SUMMARY_TOOL_RESULT_TAIL_CHARS,
    SUMMARY_TOOL_RESULT_THRESHOLD_CHARS,
};
pub use output_cap_policy_op::{
    evaluate_fitted_output_cap, evaluate_truncation_recovery, is_max_tokens_finish_reason,
    is_truncation_codec_error, OutputCapFitDecision, OutputCapFitKind,
    OutputCapFitPolicyRule, TruncationRecoveryAction, TruncationRecoveryFacts,
    TruncationRecoveryRule, FINISH_REASON_TRUNCATION_TABLE, MAX_TRUNCATION_COMPACT_RETRIES,
    MIN_FITTED_OUTPUT_TOKENS, OUTPUT_CAP_FIT_POLICY_TABLE, OUTPUT_CAP_SAFETY_MARGIN_TOKENS,
    TRUNCATION_RECOVERY_POLICY_TABLE,
};
pub use repeat_tool_guard_op::{
    canonicalize_tool_arguments, classify_repeat_tool, evaluate_proactive_compaction_nudge,
    evaluate_repeat_tool_call, evaluate_role_step_responsibility_reminder,
    evaluate_unsaved_progress_pacing_hint, evaluate_worker_readonly_exploration_streak,
    format_context_watermark_segment, format_execution_slot_name, format_live_children_digest,
    format_project_online_concurrency_tag, format_swarm_slot_occupancy_tag,
    format_tool_round_execution_footer, format_tool_round_execution_footer_with_context,
    format_tool_round_execution_footer_with_slots, ContextWatermarkTelemetry, ContextWatermarkTier,
    ReadonlyExplorationState, RepeatChainAction, RepeatReminderTier, RepeatToolChain,
    RepeatToolClass, UnsavedProgressPacingInput, UnsavedProgressPacingKind,
    UnsavedProgressPacingRule, UnsavedProgressPacingState, CONTEXT_WATERMARK_POLICY_TABLE,
    CONTEXT_WATERMARK_SUGGEST_PERCENT, CONTEXT_WATERMARK_URGENT_PERCENT,
    REPEAT_ARG_PREVIEW_MAX_CHARS, REPEAT_TOOL_CLASS_TABLE, REPEAT_TOOL_THRESHOLD_TABLE,
    REPEAT_TOOL_TRANSITION_TABLE, ROLE_STEP_REMINDER_POLICY_TABLE, ROLE_STEP_REMINDER_THRESHOLD,
    UNSAVED_PROGRESS_PACING_TABLE, WORKER_PROACTIVE_SAVE_MIN_PERCENT,
    WORKER_PROACTIVE_SAVE_STEP_NUDGE, WORKER_PROACTIVE_SAVE_STEP_THRESHOLD,
    WORKER_READONLY_EXPLORATION_THRESHOLD_TABLE,
};
pub use storage_presentation_policy_op::{
    evaluate_checkpoint_save_advisory, evaluate_lossless_blob_spill_policy,
    evaluate_silent_exec_reminder, evaluate_unresolved_approval_turn_end,
    CheckpointSaveAdvisoryAction, LosslessBlobSpillAction, SilentExecReminderDecision,
    SilentExecReminderRule, UnresolvedApprovalTurnEndAction,
    CHECKPOINT_SAVE_ADVISORY_MIN_DETAIL_CHARS, CHECKPOINT_SAVE_ADVISORY_MIN_TOOL_CALLS,
    CHECKPOINT_SAVE_ADVISORY_POLICY_TABLE, LOSSLESS_BLOB_SPILL_POLICY_TABLE,
    SILENT_EXEC_REMINDER_POLICY_TABLE, UNRESOLVED_APPROVAL_TURN_END_POLICY_TABLE,
};
pub use goal_update_plan_op::{
    evaluate_goal_update_execution_plan, parse_goal_update_mode, GoalUpdateExecutionInput,
    GoalUpdateExecutionOutcome, GoalUpdateExecutionPlan, GoalUpdateModeSpec,
    GOAL_UPDATE_EXECUTION_PLAN_TABLE, GOAL_UPDATE_MODE_WIRE_TABLE,
};
pub use shared_main_projection_op::{
    extract_active_goal_patches_after_last_close, project_shared_main_session_directive_pure,
    SharedMainDirectiveProjection, SharedMainDirectiveProjectionKind,
    SHARED_MAIN_DIRECTIVE_PROJECTION_TABLE, SHARED_MAIN_SESSION_IDLE_DIRECTIVE,
};
pub use turn_step_decision_op::{
    evaluate_should_read_server_usage_tokens, evaluate_should_reset_unanswered_human_steps,
    evaluate_turn_step_budget_outcome, TurnStepBudgetAction, TurnStepBudgetDisposition,
    TURN_STEP_BUDGET_OUTCOME_TABLE, TURN_STEP_TWO_FLAG_AND_POLICY_TABLE,
};

pub use appsdk_table_engine::TableFsmEnabledOp as EnabledOp;



