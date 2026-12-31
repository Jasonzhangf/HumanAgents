//! S4 Execution (`Task` create admission, wakeup routing, and mutation planning).
//!
//! Six typed `CompositeChip`s backed by `appsdk_table_engine` operators:
//! - `S4_TASK_CREATE_ADMISSION`:
//!   `ValidateInboundTrust -> NormalizeTaskIdentityAndLineage -> AdjudicateWaitGraphAdmission`
//!   -> `AdmittedTaskCreate`
//! - `S4_TASK_WAKEUP`:
//!   `CheckWakeupIdempotency -> PlanTaskWakeupRoute` -> `AdmittedTaskWakeup`
//! - `S4_TASK_MUTATION`:
//!   `ValidateTaskMutationTarget -> PlanRunningDeliveryOrPatch` -> `AdmittedTaskMutation`
//! - `S4_TASK_CLOSE_TURN`: `AdmittedCloseTurn`
//! - `S4_DEAD_UPSTREAM_AUDIT_DISPATCH`:
//!   `ResolveDeadUpstreamAuditScope -> PlanDeadUpstreamAuditDispatch` -> `AdmittedDeadUpstreamAuditDispatch`
//! - `S4_DEAD_UPSTREAM_CLEANUP_HANDOFF`:
//!   `EvaluateDeadUpstreamCleanupGate -> BuildDeadUpstreamCleanupTask` -> `AdmittedDeadUpstreamCleanupHandoff`
//!
//! All steps are 100% IO-free; persistence and scheduling execute in `ha-runtime`.

pub mod s4_swarm_spawn;
pub mod s4_archive_dag_settlement;
pub mod dag_sched_op;


use crate::dag_sched_op::validate_task_wait_graph_admission;
use crate::fsm::dispatch_policy_op::resolve_collab_delivery_event_id;
use crate::fsm::object_coupling_table::TurnEndEffect;
use crate::fsm::task_fsm_op::{evaluate_turn_end_standby, task_waits_for_approval};
use crate::fsm::{
    classify_task_conclusion_chat_source, classify_task_input_source, default_task_kind_for_ticket,
    evaluate_dispatch_kind_admission, evaluate_task_close_ticket_conservation_table,
    evaluate_task_stage_update, evaluate_task_ticket_reuse, evaluate_task_transition,
    evaluate_turn_end_conservation_table, evaluate_top_level_close_delivery_outcome,
    evaluate_user_facing_close_contract, evaluate_user_facing_task_close_delivery,
    evaluate_user_facing_turn_end_idle_delivery,
    format_agent_error, is_external_inbound_role_allowed, lookup_dispatch_purpose_policy,
    lookup_role_policy_for_key, lookup_task_dispatch_policy, validate_task_ticket_kind_coupling,
    validate_write_scope_authority, AgentErrorCode, CloseOutcomeKind, RoleProfileId,
    SessionChatSource, TaskCloseAuthorityScope, TaskCloseTicketConservationFacts, TaskOp,
    TaskOpContext, TaskTicketReuseAction, TaskTicketReuseFacts,
    TopLevelCloseDeliveryOutcomeFacts, TopLevelCloseDeliveryOutcomeVerdict,
    TurnEndConservationFacts, UserFacingCloseContractFacts, UserFacingCloseContractVerdict,
    UserFacingTaskCloseDeliveryFacts, UserFacingTaskCloseDeliveryVerdict,
    UserFacingTurnEndIdleDeliveryFacts, UserFacingTurnEndIdleDeliveryVerdict,
};
use crate::intake_op::derive_auto_project_name;
use crate::project_center_op::{
    evaluate_dead_upstream_cleanup_handoff, evaluate_hybrid_board_handoff,
    evaluate_task_upstream_deps_shared, find_cleanup_task_for_dead_audit,
    format_dead_upstream_cleanup_event_id, project_dead_upstream_audit_entry,
    summarize_dead_upstream_task_text, DeadUpstreamCleanupHandoffAction,
    DeadUpstreamCleanupHandoffFacts, HybridBoardHandoffAction, HybridBoardHandoffFacts,
    HybridHandoffActorRole, HybridReviewVerdict,
};
use crate::shared_chips::shared_task_in_project_scope;
use crate::review_op::{
    adjudicate_engineering_delivery_acceptance, evaluate_review_circuit_breaker,
    format_review_circuit_breaker_error, resolve_dispatch_review_policy, resolve_review_verdict,
    summarize_valid_review_round, AcceptanceConsumer,
    EngineeringAcceptanceFailureKind, EngineeringDeliveryAcceptanceFacts,
    EngineeringDeliveryAcceptanceVerdict, ReceiptVerificationFact, ReviewCircuitBreakerAction,
    ReviewCircuitBreakerFacts, ReviewCircuitBreakerSurface,
};
use crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE;
use crate::task_ops::{can_actor_close_task, TaskCreateInput};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    agent_key_for_project, canonical_project_id, default_explicit_agent_for_project,
    is_design_agent_key, is_global_project, parse_canonical_agent_key, project_id_from_agent_key,
    __mint_seal, AdjudicatedCloseTurnConservation, AdmittedCloseTurn,
    AdmittedDeadUpstreamAuditDispatch, AdmittedDeadUpstreamCleanupHandoff, AdmittedTaskCreate,
    AdmittedTaskCreateInput, AdmittedTaskMutation, AdmittedTaskMutationInput, AdmittedTaskWakeup,
    AdmittedTaskWakeupInput, AgentKeyParseReason, CloseTurnContext,
    CloseTurnEffectKind, CloseTurnHybridHandoffAction, CloseTurnMode,
    CloseTurnRequest, ConsoleAgentRole, DeadUpstreamAuditDispatchContext,
    DeadUpstreamAuditDispatchRequest, DeadUpstreamCleanupHandoffContext,
    DeadUpstreamCleanupHandoffRequest, DeadUpstreamCleanupPlan, DeliveryOutcome, DispatchPurpose,
    DispatchPurposeKind, ReusedDeadUpstreamAuditPlan, SpawnDeadUpstreamAuditPlan,
    KernelError, ProjectScopeId, TaskAuthorityRole,
    TaskCategory, TaskCreateRoute, TaskCreateTrust, TaskExecutionRef, TaskKind, TaskMutationMode,
    TaskSnapshot, TaskStage, TaskStatus, TaskWakeupRoute, TicketStatus, ValidatedCloseTurnOwnership,
    DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use std::collections::{HashMap, HashSet};

pub mod close_turn;
pub mod create_admission;
pub mod dead_upstream_audit;
pub mod dead_upstream_cleanup;
pub mod managed;
pub mod mutation;
pub mod wakeup;

pub use close_turn::*;
pub use create_admission::*;
pub use dead_upstream_audit::*;
pub use dead_upstream_cleanup::*;
pub use managed::*;
pub use mutation::*;
pub use wakeup::*;

