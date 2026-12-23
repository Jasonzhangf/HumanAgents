//! S5 Turn Verification (`S5_TURN_VERIFICATION`, layer `L2Execution`): pure compile-time-typed
//! `CompositeChip` pipelines.
//!
//! Three chips cover the S5 turn verification lifecycle:
//! - `S5_TOOL_EXEC_GATE`: `AssembleEffectiveSandbox -> FilterAuthorizedToolCalls -> PlanToolBatchExecution`
//!   -> `AdmittedToolBatch`
//! - `S5_STREAM_STEP_ROUTE`: `EvaluateTurnStepGuard -> RouteBackendOrModelStep`
//!   -> `AdmittedStreamStepRoute`
//! - `S5_REVIEW_ACCEPTANCE`: `ValidateReviewSubject -> AdjudicateEngineeringDelivery`
//!   -> `AdmittedReviewAcceptance`
//!
//! All discrete decisions delegate to the shared `appsdk_table_engine` tables:
//! `resolve_effective_role_sandbox_unrestricted_for_project`, `authorize_turn_tool_calls`,
//! `plan_tool_batch_execution`, `TurnOp` / `TURN_TRANSITIONS`, and
//! `adjudicate_engineering_delivery_acceptance`. Pure operators perform zero IO.

pub mod review_op;
pub mod s5_terminal_review_plan;


use crate::fsm::object_coupling_table::SWARM_BOARD_INPUT;
use crate::fsm::turn_fsm_op::{
    evaluate_empty_response_retry, is_turn_op_enabled, TurnLoopState, TurnOp, TurnStepCounters,
    TurnStepDecision,
};
use crate::fsm::{
    authorize_turn_tool_calls, resolve_effective_role_sandbox_unrestricted_for_project,
    DispatchReviewPolicy, RuntimePolicyTableOverride, TurnToolAuthDecision, TurnToolPolicy,
};
use crate::review_op::{
    adjudicate_engineering_delivery_acceptance, AcceptanceConsumer,
    DelegatedChildrenAcceptanceFact,
    EngineeringDeliveryAcceptanceFacts, EngineeringDeliveryAcceptanceVerdict,
    ReceiptVerificationFact, ReviewTier,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    AdmittedReviewAcceptance, AdmittedStreamStepRoute, AdmittedToolBatch, ConsoleAgentRole,
    DeliveryOutcome, ProjectScopeId, ReviewAcceptanceDecision,
    SandboxConfig, StreamStepRoute, ToolCall, ToolResult, TurnStepRef,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

pub use super::s5_tool_sandbox::{
    evaluate_shell_refusal_precedence, s5_tool_sandbox_plan, AdmittedToolAction,
    AdmittedToolExecution, AdmittedToolSemanticMeta, BoundaryClearedTool, CapabilityAttributedTool,
    ClassifiedToolSurface, CodeIntelToolKind, ShellGuardDecision, ShellRefusalPrecedenceFacts,
    ShellRefusalPrecedenceRule, ToolSandboxContext, ToolSandboxRequest, ToolSurfaceKind,
    ToolSurfaceRouteRule, SHELL_REFUSAL_PRECEDENCE_TABLE, TOOL_SURFACE_ROUTE_TABLE,
};
pub use crate::fsm::turn_tool_policy_op::plan_tool_batch_execution;

pub mod agy_attachment;
pub mod board_delivery;
pub mod checkpoint_rotation;
pub mod review_acceptance;
pub mod review_tier;
pub mod stream_step_route;
pub mod task_review_tier;
pub mod tool_exec_gate;

pub use agy_attachment::*;
pub use board_delivery::*;
pub use checkpoint_rotation::*;
pub use review_acceptance::*;
pub use review_tier::*;
pub use stream_step_route::*;
pub use task_review_tier::*;
pub use tool_exec_gate::*;

pub use super::s5_turn_settlement::*;

#[cfg(test)]
mod review_tier_plan_tests;
#[cfg(test)]
mod tests;
