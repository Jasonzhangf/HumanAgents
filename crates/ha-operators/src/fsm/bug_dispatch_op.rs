// @chip:circuit-pure
//! Pure table-driven bug dispatch action, deliveryState wire label, and reuse matching operators.
//! Zero I/O and zero hand-written discrete control flow.

use ha_types::{TaskSnapshot, TaskStage, TaskStatus};
use pipeline_runtime::operators::lut;

/// Runtime action required to re-activate or leave a bug-linked task after dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BugTaskDispatchAction {
    EnqueueCreated,
    WakeQueued,
    Noop,
}

/// Reuse bucket for an existing non-terminal bug-linked explicit task during batch dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BugTaskReuseBucket {
    ReuseActive,
    ConflictNonActive,
}

// @table:decisions id=bug_dispatch_op.dispatch_action object=BugTaskDispatch hit=unique
pub const BUG_TASK_DISPATCH_ACTION_TABLE: &[(TaskStatus, BugTaskDispatchAction)] = &[
    (TaskStatus::Created, BugTaskDispatchAction::EnqueueCreated),
    (TaskStatus::Queued, BugTaskDispatchAction::WakeQueued),
    (TaskStatus::Running, BugTaskDispatchAction::Noop),
    (TaskStatus::Waiting, BugTaskDispatchAction::Noop),
    (TaskStatus::Blocked, BugTaskDispatchAction::Noop),
    (TaskStatus::ReadyForReview, BugTaskDispatchAction::Noop),
    (TaskStatus::Succeeded, BugTaskDispatchAction::Noop),
    (TaskStatus::Stopped, BugTaskDispatchAction::Noop),
    (TaskStatus::Failed, BugTaskDispatchAction::Noop),
];

// @table:decisions id=bug_dispatch_op.reuse_bucket object=BugTaskDispatch hit=unique
pub const BUG_TASK_REUSE_BUCKET_TABLE: &[(TaskStatus, BugTaskReuseBucket)] = &[
    (TaskStatus::Created, BugTaskReuseBucket::ReuseActive),
    (TaskStatus::Queued, BugTaskReuseBucket::ReuseActive),
    (TaskStatus::Running, BugTaskReuseBucket::ReuseActive),
    (TaskStatus::Waiting, BugTaskReuseBucket::ConflictNonActive),
    (TaskStatus::Blocked, BugTaskReuseBucket::ConflictNonActive),
    (
        TaskStatus::ReadyForReview,
        BugTaskReuseBucket::ConflictNonActive,
    ),
    (TaskStatus::Succeeded, BugTaskReuseBucket::ConflictNonActive),
    (TaskStatus::Stopped, BugTaskReuseBucket::ConflictNonActive),
    (TaskStatus::Failed, BugTaskReuseBucket::ConflictNonActive),
];

// @table:protocols id=bug_dispatch_op.delivery_state object=BugTaskDeliveryState protocol=bug_task_delivery_state dir=lookup hit=unique
pub const BUG_TASK_DELIVERY_STATE_TABLE: &[(TaskStatus, &'static str)] = &[
    (TaskStatus::Running, "running"),
    (TaskStatus::Queued, "queued"),
    (TaskStatus::Created, "created_waiting_resume"),
    (TaskStatus::Waiting, "accepted"),
    (TaskStatus::Blocked, "accepted"),
    (TaskStatus::ReadyForReview, "accepted"),
    (TaskStatus::Succeeded, "accepted"),
    (TaskStatus::Stopped, "accepted"),
    (TaskStatus::Failed, "accepted"),
];

/// Resolves the dispatch action for a bug-linked task status via `BUG_TASK_DISPATCH_ACTION_TABLE`.
pub fn resolve_bug_task_dispatch_action(status: TaskStatus) -> BugTaskDispatchAction {
    lut::map_key_or(
        BUG_TASK_DISPATCH_ACTION_TABLE,
        &status,
        BugTaskDispatchAction::Noop,
    )
    .expect("BUG_TASK_DISPATCH_ACTION_TABLE must be disjoint")
}

/// Resolves the batch-dispatch reuse bucket for an existing task status via `BUG_TASK_REUSE_BUCKET_TABLE`.
pub fn resolve_bug_task_reuse_bucket(status: TaskStatus) -> BugTaskReuseBucket {
    lut::map_key_or(
        BUG_TASK_REUSE_BUCKET_TABLE,
        &status,
        BugTaskReuseBucket::ConflictNonActive,
    )
    .expect("BUG_TASK_REUSE_BUCKET_TABLE must be disjoint")
}

/// Resolves the wire `deliveryState` label for a task status via `BUG_TASK_DELIVERY_STATE_TABLE`.
pub fn resolve_bug_delivery_state_label(status: TaskStatus) -> &'static str {
    lut::map_key_or(BUG_TASK_DELIVERY_STATE_TABLE, &status, "accepted")
        .expect("BUG_TASK_DELIVERY_STATE_TABLE must be disjoint")
}

/// Returns true when `snap` is a live standard explicit task already linked to `bug_id`.
pub fn is_task_matching_bug_dispatch(
    snap: &TaskSnapshot,
    explicit_agent: &str,
    bug_id: &str,
) -> bool {
    !snap.archived
        && snap.stage != Some(TaskStage::Closed)
        && snap.task_category.is_standard()
        && snap.subagent_role.is_none()
        && snap.agent_key.as_deref() == Some(explicit_agent)
        && snap
            .bug_ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case(bug_id))
}

/// Finds the first matching task index in `tasks` using a pure fold (zero handwritten loop/branch).
pub fn find_matching_bug_task_index(
    tasks: &[&TaskSnapshot],
    explicit_agent: &str,
    bug_id: &str,
) -> Option<usize> {
    tasks.iter().enumerate().fold(None, |found, (idx, snap)| {
        found.or_else(|| is_task_matching_bug_dispatch(snap, explicit_agent, bug_id).then_some(idx))
    })
}
