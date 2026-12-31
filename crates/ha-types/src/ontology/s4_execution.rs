//! L2 Execution (`S4_EXECUTION`) strongly-typed domain ports.
//!
//! Covers Task create admission, wakeup routing, and mutation planning without
//! ceremony DTO wrappers.

use std::sync::Arc;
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

/// Inputs for minting an `AdmittedTaskCreate` inside `ha-operators/src/subjects/`.
pub struct AdmittedTaskCreateInput {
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

/// Owned fields extracted from `AdmittedTaskCreate` via `into_parts`.
pub struct TaskCreateParts {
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

/// Normalized, trust-verified, wait-graph-admitted Task creation plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTaskCreate {
    task: TaskExecutionRef,
    route: TaskCreateRoute,
    agent_key: Option<String>,
    initial_owner: Option<String>,
    task_kind: Option<TaskKind>,
    canonical_dispatch_kind: Option<String>,
    reviewed_delivery_version: Option<u64>,
    worktree_path: Option<String>,
    auto_dispatch: bool,
}

impl AdmittedTaskCreate {
    crate::sealed_mint_fn!(AdmittedTaskCreateInput {
        task,
        route,
        agent_key,
        initial_owner,
        task_kind,
        canonical_dispatch_kind,
        reviewed_delivery_version,
        worktree_path,
        auto_dispatch,
    });

    pub fn task(&self) -> &TaskExecutionRef {
        &self.task
    }

    pub fn route(&self) -> &TaskCreateRoute {
        &self.route
    }

    pub fn agent_key(&self) -> Option<&str> {
        self.agent_key.as_deref()
    }

    pub fn initial_owner(&self) -> Option<&str> {
        self.initial_owner.as_deref()
    }

    pub fn task_kind(&self) -> Option<TaskKind> {
        self.task_kind
    }

    pub fn canonical_dispatch_kind(&self) -> Option<&str> {
        self.canonical_dispatch_kind.as_deref()
    }

    pub fn reviewed_delivery_version(&self) -> Option<u64> {
        self.reviewed_delivery_version
    }

    pub fn worktree_path(&self) -> Option<&str> {
        self.worktree_path.as_deref()
    }

    pub fn auto_dispatch(&self) -> bool {
        self.auto_dispatch
    }

    crate::sealed_into_parts_fn!(TaskCreateParts {
        task,
        route,
        agent_key,
        initial_owner,
        task_kind,
        canonical_dispatch_kind,
        reviewed_delivery_version,
        worktree_path,
        auto_dispatch,
    });
}

/// Wakeup disposition selected by `S4_TASK_WAKEUP`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskWakeupRoute {
    ReopenAndEnqueue,
    DeferWhileActive,
    EnqueueDirectly,
    SkipDuplicate,
}

/// Inputs for minting an `AdmittedTaskWakeup` inside `ha-operators/src/subjects/`.
pub struct AdmittedTaskWakeupInput {
    pub task: Option<TaskExecutionRef>,
    pub route: TaskWakeupRoute,
    pub source: &'static str,
    pub delivery_event_id: Option<String>,
    pub reopen_reason: String,
    pub progress_note: Option<String>,
}

/// Owned fields extracted from `AdmittedTaskWakeup` via `into_parts`.
pub struct TaskWakeupParts {
    pub task: Option<TaskExecutionRef>,
    pub route: TaskWakeupRoute,
    pub source: &'static str,
    pub delivery_event_id: Option<String>,
    pub reopen_reason: String,
    pub progress_note: Option<String>,
}

/// Admitted Task wakeup plan produced by `S4_TASK_WAKEUP`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTaskWakeup {
    task: Option<TaskExecutionRef>,
    route: TaskWakeupRoute,
    source: &'static str,
    delivery_event_id: Option<String>,
    reopen_reason: String,
    progress_note: Option<String>,
}

impl AdmittedTaskWakeup {
    crate::sealed_mint_fn!(AdmittedTaskWakeupInput {
        task,
        route,
        source,
        delivery_event_id,
        reopen_reason,
        progress_note,
    });

    pub fn task(&self) -> Option<&TaskExecutionRef> {
        self.task.as_ref()
    }

    pub fn route(&self) -> TaskWakeupRoute {
        self.route
    }

    pub fn source(&self) -> &'static str {
        self.source
    }

    pub fn delivery_event_id(&self) -> Option<&str> {
        self.delivery_event_id.as_deref()
    }

    pub fn reopen_reason(&self) -> &str {
        &self.reopen_reason
    }

    pub fn progress_note(&self) -> Option<&str> {
        self.progress_note.as_deref()
    }

    crate::sealed_into_parts_fn!(TaskWakeupParts {
        task,
        route,
        source,
        delivery_event_id,
        reopen_reason,
        progress_note,
    });
}

/// Delivery or mutation mode selected by `S4_TASK_MUTATION`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskMutationMode {
    PatchInPlace,
    QueueFollowup,
    SteerActive,
}

/// Inputs for minting an `AdmittedTaskMutation` inside `ha-operators/src/subjects/`.
pub struct AdmittedTaskMutationInput {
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

/// Owned fields extracted from `AdmittedTaskMutation` via `into_parts`.
pub struct TaskMutationParts {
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

/// Admitted Task mutation plan produced by `S4_TASK_MUTATION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTaskMutation {
    task: TaskExecutionRef,
    mode: TaskMutationMode,
    aligned_directive: Option<String>,
    title: Option<String>,
    progress_note: Option<String>,
    followup_title: Option<String>,
    dedupe_followup_task_id: Option<String>,
    patch_stage: Option<String>,
    unarchive_before_patch: bool,
    reopen_before_patch: bool,
    edited_in_queue: bool,
}

impl AdmittedTaskMutation {
    crate::sealed_mint_fn!(AdmittedTaskMutationInput {
        task,
        mode,
        aligned_directive,
        title,
        progress_note,
        followup_title,
        dedupe_followup_task_id,
        patch_stage,
        unarchive_before_patch,
        reopen_before_patch,
        edited_in_queue,
    });

    pub fn task(&self) -> &TaskExecutionRef {
        &self.task
    }

    pub fn mode(&self) -> TaskMutationMode {
        self.mode
    }

    pub fn aligned_directive(&self) -> Option<&str> {
        self.aligned_directive.as_deref()
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn progress_note(&self) -> Option<&str> {
        self.progress_note.as_deref()
    }

    pub fn followup_title(&self) -> Option<&str> {
        self.followup_title.as_deref()
    }

    pub fn dedupe_followup_task_id(&self) -> Option<&str> {
        self.dedupe_followup_task_id.as_deref()
    }

    pub fn patch_stage(&self) -> Option<&str> {
        self.patch_stage.as_deref()
    }

    pub fn unarchive_before_patch(&self) -> bool {
        self.unarchive_before_patch
    }

    pub fn reopen_before_patch(&self) -> bool {
        self.reopen_before_patch
    }

    pub fn edited_in_queue(&self) -> bool {
        self.edited_in_queue
    }

    crate::sealed_into_parts_fn!(TaskMutationParts {
        task,
        mode,
        aligned_directive,
        title,
        progress_note,
        followup_title,
        dedupe_followup_task_id,
        patch_stage,
        unarchive_before_patch,
        reopen_before_patch,
        edited_in_queue,
    });
}

/// Cold read-only runtime state and prompt template injected into `S4_DEAD_UPSTREAM_AUDIT_DISPATCH` via `&Context`.
pub struct DeadUpstreamAuditDispatchContext<'a> {
    pub tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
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
    pub tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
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

