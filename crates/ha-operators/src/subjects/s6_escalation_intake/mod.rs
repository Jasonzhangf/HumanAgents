//! S6 Escalation & Intake (`Approval` triage + `InboxItem` admission):
//! pure compile-time-typed `CompositeChip` pipelines.
//!
//! Two chips cover the S6 subject:
//! - `S6_ESCALATION_TRIAGE`: `ValidateEscalationTransition -> ResolveApproverAndOptions -> BuildPendingApprovalPlan`
//!   -> `AdmittedEscalationTriage`
//! - `S6_INBOX_INTAKE`: `ValidateInboxTarget -> AdjudicateInboxIntake`
//!   -> `AdmittedInboxIntake`
//!
//! All discrete decisions delegate to the shared AppSDK Table Engine operators
//! (`evaluate_task_transition`, `resolve_escalation_approver_decision`, `lookup_approval_kind_event`,
//! `normalize_approval_options`, `is_inbox_active`) and `appsdk_table_engine::find_rule` tables.
//! Zero IO, zero wall-clock/RNG side effects, and zero fabricated default options or approvals.

pub mod s6_intake_settlement;
pub mod escalation_op;
pub mod intake_op;
pub mod user_reply_op;


use crate::escalation_op::{normalize_approval_options, resolve_escalation_approver_decision};
use crate::fsm::{
    enabled_task_operations, evaluate_control_plane_preemption,
    evaluate_task_transition, is_inbox_active, is_task_op_enabled, lookup_approval_kind_event,
    lookup_role_policy_for_key, ControlPlanePreemptionAction, ControlPlanePreemptionFacts, TaskOp,
    TaskOpContext,
};
use crate::intake_op::{
    authorize_intake, can_steer, chat_agent, chat_route, parse_session_slash_command, ChatRoute,
    ExplicitIntakeDecision, IntakeFailure, SessionSlashCommandKind,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    is_design_agent_key, AdmittedChatIntakeRoute, AdmittedEscalationTriage, AdmittedInboxIntake,
    ApprovalKind, BlockedCapability, ChatIntakeContext, ChatIntakeDispatchKind,
    ChatIntakeRouteRequest, ChatPreemptionDisposition, ChatSlashCommandKind, ConsoleAgentRole,
    EscalationTargetRef, InboxCategory, InboxIntakeAction, InboxItemStatus, InboxPriority,
    KernelError, PendingApproval, ProjectScopeId, TaskSnapshot, TaskStage, TaskStatus,
    ValidatedChatIntake, DEFAULT_CEO_AGENT_KEY,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

pub mod approval_resolution;
pub mod chat_intake_route;
pub mod concurrency;
pub mod escalation_triage;
pub mod inbox_intake;
pub mod intake_retry;

pub use approval_resolution::*;
pub use chat_intake_route::*;
pub use concurrency::*;
pub use escalation_triage::*;
pub use inbox_intake::*;
pub use intake_retry::*;

#[cfg(test)]
mod tests;
