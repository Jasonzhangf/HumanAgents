//! S11 Runtime CallChain Stall, Scope Read-Model, Chat Fold & Session Rollback Planner
//! (`S11_RUNTIME_PROJECTION_PLAN`):
//! pure `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and cold
//! policy tables separating callchain stall diagnosis, task live-stats endpoint resolution,
//! scope/board/session read-model JSON synthesis, chat journal boundary/rollback folding,
//! conclusion deduplication, and session rollback/rerun planning from `ha-runtime/src/projection.rs`.
//!
//! Compiled `Effect::Pure` circuits:
//! 1. `S11CallChainStallAndLiveStatsPlan`:
//!    `ResolveTaskLiveStatsAndOwnActivity -> DiagnoseSubtreeCallChainStall`
//! 2. `S11ChatJournalFoldAndDedupePlan`:
//!    `ScanChatBoundariesAndRollbacks -> FoldEffectiveWindowAndFingerprint`
//! 3. `S11SessionRollbackAndRerunPlan`:
//!    `ValidateRollbackTargetAndInheritance -> ClassifyRollbackArchiveAndRewindTargets`

use crate::dag_sched_op::{dependency_edge_readiness, DependencyReadiness};
use crate::fsm::board_fsm_op::{classify_board_lane, BoardLane};
use crate::fsm::{
    evaluate_task_conclusion_chat_dedupe, TaskConclusionChatDedupeAction,
    TaskConclusionChatDedupeFacts,
};
use crate::provider_routing_op::{
    resolve_model_for_provider_entry, resolve_role_default_config, role_routing_key_for_task,
};
use crate::status_projection_op::{
    resolve_effective_task_status, resolve_task_semantic_stage, resolve_waiting_semantic_stage,
    WaitingSemanticFacts,
};
use appsdk_chip_compiler::compile_chips;
use chrono::{DateTime, TimeZone, Utc};
use ha_config::{canonical_provider_id, ProviderPoolEntry, SubagentDefaultConfig};
use ha_types::{
    agent_key_for_project, default_explicit_agent_for_project, is_global_project,
    project_id_from_agent_key, AdmittedBoardProjection, AgentRuntimeStatus, ApprovalKind,
    CallChainStallDiagnosis, ConsoleAgentRole, DeliveryOutcome, FoldedChatSnapshot,
    ImageAttachment, JournalEntry, PlanStepStatus, ProjectedBoardLaneKind, ProjectedTaskBoardFacts,
    ProviderProtocol, TaskConclusionMeta, TaskLiveStats, TaskSnapshot, TaskStage, TaskStatus,
    WorkspaceNode, DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde_json::{json, Map, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};

pub mod policy;
pub mod callchain;
pub mod read_model;
pub mod chat_fold;
pub mod session_rollback;
pub mod task_tree;

pub use policy::*;
pub use callchain::*;
pub use read_model::*;
pub use chat_fold::*;
pub use session_rollback::*;
pub use task_tree::*;

#[cfg(test)]
mod tests;