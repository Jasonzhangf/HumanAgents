//! L2 Execution (`S4_EXECUTION`) strongly-typed domain ports.
//!
//! Covers Task create admission, wakeup routing, and mutation planning without
//! ceremony DTO wrappers.

use super::{non_empty, DeadUpstreamAuditProjection, ProjectScopeId};
use crate::{DispatchPurpose, TaskKind, TaskSnapshot, TaskStatus};
use std::collections::{HashMap, HashSet};

/// Reference to one persisted execution `Task` inside an optional project scope.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TaskExecutionRef {
    task_id: String,
    project: Option<ProjectScopeId>,
}

impl TaskExecutionRef {
    pub fn new(task_id: &str, project: Option<ProjectScopeId>) -> Result<Self, String> {
        Ok(Self {
            task_id: non_empty(task_id, "taskId")?,
            project,
        })
    }

    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    pub fn project(&self) -> Option<&ProjectScopeId> {
        self.project.as_ref()
    }
}

/// Caller trust boundary for Task creation (`S4_TASK_CREATE_ADMISSION`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskCreateTrust {
    External,
    Internal,
}

/// Execution route selected by `S4_TASK_CREATE_ADMISSION` after lineage & wait-graph checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskCreateRoute {
    CreateNew,
    ReuseExisting {
        target: TaskExecutionRef,
        existing_status: TaskStatus,
        existing_closed: bool,
        reuse_source: String,
        delivery_event_id: Option<String>,
        banner_tag: String,
    },
    ReplayExisting {
        target: TaskExecutionRef,
    },
}

/// Normalized, trust-verified, wait-graph-admitted Task creation plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTaskCreate {
    pub task: TaskExecutionRef,
    pub route: TaskCreateRoute,
    pub agent_key: Option<String>,
    pub initial_owner: Option<String>,
    pub task_kind: Option<TaskKind>,
    pub canonical_dispatch_kind: Option<String>,
    pub reviewed_delivery_version: Option<u64>,
    pub worktree_path: Option<String>,
    pub auto_dispatch: bool,
}

/// Wakeup disposition selected by `S4_TASK_WAKEUP`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskWakeupRoute {
    ReopenAndEnqueue,
    DeferWhileActive,
    EnqueueDirectly,
    SkipDuplicate,
}

/// Admitted Task wakeup plan produced by `S4_TASK_WAKEUP`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTaskWakeup {
    pub task: Option<TaskExecutionRef>,
    pub route: TaskWakeupRoute,
    pub source: &'static str,
    pub delivery_event_id: Option<String>,
    pub reopen_reason: String,
    pub progress_note: Option<String>,
}

/// Delivery or mutation mode selected by `S4_TASK_MUTATION`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskMutationMode {
    PatchInPlace,
    QueueFollowup,
    SteerActive,
}

/// Admitted Task mutation plan produced by `S4_TASK_MUTATION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTaskMutation {
    pub task: TaskExecutionRef,
    pub mode: TaskMutationMode,
    pub aligned_directive: Option<String>,
    pub title: Option<String>,
    pub progress_note: Option<String>,
    pub followup_title: Option<String>,
    pub dedupe_followup_task_id: Option<String>,
    pub patch_stage: Option<String>,
    pub unarchive_before_patch: bool,
    pub reopen_before_patch: bool,
    pub edited_in_queue: bool,
}

/// Cold read-only runtime state and prompt template injected into `S4_DEAD_UPSTREAM_AUDIT_DISPATCH` via `&Context`.
pub struct DeadUpstreamAuditDispatchContext<'a> {
    pub tasks: &'a HashMap<String, TaskSnapshot>,
    pub active_ids: &'a HashSet<String>,
    pub audit_prompt_template: &'static str,
}

/// Hot input request for `S4_DEAD_UPSTREAM_AUDIT_DISPATCH`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadUpstreamAuditDispatchRequest {
    pub project_id: String,
    pub requested_task_ids: Vec<String>,
    pub focus: Option<String>,
}

/// Boxed plan emitted when `S4_DEAD_UPSTREAM_AUDIT_DISPATCH` reuses an existing live audit task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReusedDeadUpstreamAuditPlan {
    pub existing_task_id: String,
    pub audited_task_ids: Vec<String>,
    pub dead_upstream_ids: Vec<String>,
    pub projection: DeadUpstreamAuditProjection,
}

/// Boxed plan emitted when `S4_DEAD_UPSTREAM_AUDIT_DISPATCH` spawns a fresh audit task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnDeadUpstreamAuditPlan {
    pub project_id: String,
    pub auditor_key: String,
    pub title: String,
    pub directive: String,
    pub dispatch_purpose: DispatchPurpose,
    pub audited_task_ids: Vec<String>,
    pub dead_upstream_ids: Vec<String>,
}

/// Typed admission plan emitted by `S4_DEAD_UPSTREAM_AUDIT_DISPATCH` (`<= 128B` boxed variants).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmittedDeadUpstreamAuditDispatch {
    ReuseExisting(Box<ReusedDeadUpstreamAuditPlan>),
    SpawnAudit(Box<SpawnDeadUpstreamAuditPlan>),
}

/// Cold read-only runtime state and prompt template injected into `S4_DEAD_UPSTREAM_CLEANUP_HANDOFF` via `&Context`.
pub struct DeadUpstreamCleanupHandoffContext<'a> {
    pub tasks: &'a HashMap<String, TaskSnapshot>,
    pub cleanup_prompt_template: &'static str,
}

/// Hot input request for `S4_DEAD_UPSTREAM_CLEANUP_HANDOFF`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadUpstreamCleanupHandoffRequest {
    pub audit_task_id: String,
}

/// Boxed handoff plan emitted by `S4_DEAD_UPSTREAM_CLEANUP_HANDOFF` when stage-2 cleanup should spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadUpstreamCleanupPlan {
    pub project_id: String,
    pub target_agent_key: String,
    pub title: String,
    pub directive: String,
    pub delivery_event_id: String,
    pub dispatch_purpose: DispatchPurpose,
    pub audit_task_id: String,
}

/// Typed admission plan emitted by `S4_DEAD_UPSTREAM_CLEANUP_HANDOFF` (`<= 128B` boxed variant).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmittedDeadUpstreamCleanupHandoff {
    Skip { reason: &'static str },
    DispatchCleanup(Box<DeadUpstreamCleanupPlan>),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_upstream_hot_ports_are_compact() {
        assert!(std::mem::size_of::<DeadUpstreamAuditDispatchRequest>() <= 128);
        assert!(std::mem::size_of::<AdmittedDeadUpstreamAuditDispatch>() <= 128);
        assert!(std::mem::size_of::<DeadUpstreamCleanupHandoffRequest>() <= 128);
        assert!(std::mem::size_of::<AdmittedDeadUpstreamCleanupHandoff>() <= 128);
    }
}
