//! Pure Table-Driven Swarm Dispatch Admission, Role Topology, Archive Validation & Collaboration Policy.
//!
//! Single authoritative zero-IO verdict module for Direction A (and shared handoff to Direction B's
//! `ticket_fsm_op.rs`, `dispatch/ticket_bug.rs`, `review_gate.rs`, and `dispatch/escalation_comm.rs`):
//! 1. `SWARM_DISPATCH_ADMISSION_TABLE`: classifies dispatch `kind` / `taskKind`, rejects missing top-level
//!    kinds, unknown kinds, and fuzzy `kind="task"`, and defines archive & review requirements.
//! 2. `parse_swarm_spawn_role_strict` + `evaluate_swarm_role_and_target_admission`: enforces Q2 2-hop
//!    default flattening (`Explicit` / `CEO` directly spawn `Worker` and `Reviewer` subagents in the
//!    same project, reserving `:implicit` for large multi-subgraph concurrent orchestration;
//!    cross-project targets remain strictly `<project>:explicit`, rejecting external `:implicit`;
//!    zero synonym role fallbacks).
//! 3. `validate_dispatch_archive_facts`: validates explicit or parent-inherited `Bug` / `Feature` archives
//!    for existence, same-project scope, open status, and kind match before any side effect.
//! 4. `evaluate_swarm_send_task_admission` + `resolve_collab_delivery_event_id`: pre-write state
//!    admission for `swarm.send` (distinguishing `IdleYielded` from `ClosedSucceeded` with zero `task.input`
//!    side effects on rejection) and content-independent event identity for collaboration idempotency.

use super::approval_policy_op::{lookup_role_scope_and_tool, resolve_role_profile_id, RoleProfileId};
use super::error_catalog::{format_agent_error, AgentErrorCode};
use ha_types::{
    agent_key_for_project, canonical_project_id, default_explicit_agent_for_project,
    default_implicit_agent_for_project, is_global_project, parse_canonical_agent_key, BugKind,
    ConsoleAgentRole, DispatchPurpose, DispatchPurposeKind, SubagentRole, TaskKind,
    TaskSnapshot, TaskStage, TaskStatus, DEFAULT_GLOBAL_PROJECT_ID,
};

pub mod admission;
pub mod kind_admission;
pub mod plan_tables;
pub mod task_create_plan;
pub mod swarm_role;
pub mod archive_validation;
pub mod swarm_send;
pub mod response;
pub use admission::*;
pub use kind_admission::*;
pub use plan_tables::*;
pub use task_create_plan::*;
pub use swarm_role::*;
pub use archive_validation::*;
pub use swarm_send::*;
pub use response::*;

