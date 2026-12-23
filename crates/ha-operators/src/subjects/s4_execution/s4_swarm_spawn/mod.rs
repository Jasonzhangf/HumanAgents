// @chip:circuit-pure
//! S4 Swarm Task Spawn Planning (`S4_SWARM_TASK_SPAWN`):
//! pure, zero-IO 4-stage `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuit.
//!
//! Pipeline stages:
//!   `ResolveSwarmRouteAndReplay`
//!     -> `AdjudicateSwarmClassificationAndArchive`
//!     -> `EnforceBreakerLineageAndDirective`
//!     -> `BuildAdmittedSwarmSpawnPlan`
//!
//! Extracts ~430 lines of role/target routing, idempotent replay detection, ticket/archive
//! conservation, single-implicit-leader guard, review circuit-breaker gate, reviewer evidence
//! formatting, wait-graph dead-edge validation, and `TaskCreateInput` construction out of
//! `ha-runtime/src/dispatch/task/create.rs`.

use crate::dag_sched_op::{validate_dependency_edges_for_dispatch, validate_task_wait_graph_admission};
use crate::fsm::dispatch_policy_op::{
    dispatch_next_action_hint, evaluate_dispatch_kind_admission_with_source,
    evaluate_swarm_role_and_target_admission, evaluate_swarm_send_task_admission,
    evaluate_task_create_dispatch_plan, lookup_subagent_role_dispatch,
    parse_dispatch_delivery_mode, parse_swarm_spawn_role_strict, validate_dispatch_archive_facts,
    ArchiveSource, DependencyPolicy, DispatchBugFact, DispatchDeliveryMode, DispatchScopeKind,
    DispatchTicketBindingPolicy, ParentBindingPolicy, ProviderSource, RequestedSwarmRole,
    StartConditionPolicy, SwarmDispatchAdmissionRow, SwarmTopologyRoute, TaskCreateDispatchFacts,
    TaskCreateDispatchPlan, WorkspaceSource, WriteScopePolicy,
};
use crate::fsm::ProjectSwarmConcurrencyPolicy;
use crate::fsm::{
    format_agent_error, validate_task_ticket_kind_coupling, AgentErrorCode,
};
use crate::review_op::{
    evaluate_review_circuit_breaker, format_review_circuit_breaker_error,
    has_valid_review_escalation_recipient, summarize_valid_review_round,
    ReviewCircuitBreakerAction, ReviewCircuitBreakerFacts, ReviewCircuitBreakerSurface,
};
use crate::task_ops::TaskCreateInput;
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    canonical_project_id, is_global_project, BugRecord, ConsoleAgentRole, DependencyRequirement,
    JsonOpArgs, SubagentRole, TaskCategory, TaskSnapshot, TaskStage, TaskStatus, TicketRecord,
    TicketStatus, ToolCall, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

pub mod admitted_plan;
pub mod breaker_lineage;
pub mod classification_archive;
pub mod policy;
pub mod route_replay;
pub mod types;

pub use admitted_plan::*;
pub use breaker_lineage::*;
pub use classification_archive::*;
pub use policy::*;
pub use route_replay::*;

/// Compile-time wired 4-stage S4 Swarm Task Spawn planner (`S4SwarmTaskSpawn`).
#[compile_chips(typed)]
pub fn s4_swarm_task_spawn<'a>(
) -> impl CompositeChip<SwarmSpawnContext<'a>, SwarmTaskSpawnRequest, AdmittedSwarmSpawnPlan> + 'a {
    StaticChain::bind_chips(
        "S4SwarmTaskSpawn",
        "swarm_task_spawn_request",
        "admitted_swarm_spawn_plan",
        [
            Chip::new(
                "ResolveSwarmRouteAndReplay",
                "swarm_task_spawn_request",
                "resolved_swarm_route",
                Effect::Pure,
                resolve_swarm_route_and_replay,
            ),
            Chip::new(
                "AdjudicateSwarmClassificationAndArchive",
                "resolved_swarm_route",
                "adjudicated_swarm_archive",
                Effect::Pure,
                adjudicate_swarm_classification_and_archive,
            ),
            Chip::new(
                "EnforceBreakerLineageAndDirective",
                "adjudicated_swarm_archive",
                "enriched_swarm_directive",
                Effect::Pure,
                enforce_breaker_lineage_and_directive,
            ),
            Chip::new(
                "BuildAdmittedSwarmSpawnPlan",
                "enriched_swarm_directive",
                "admitted_swarm_spawn_plan",
                Effect::Pure,
                build_admitted_swarm_spawn_plan,
            ),
        ],
    )
}

#[cfg(test)]
mod tests;
