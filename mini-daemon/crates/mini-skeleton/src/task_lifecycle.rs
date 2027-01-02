//! Table-driven Leader-outlives-Worker lifecycle invariants.
//!
//! Guarantees:
//! - A parent task (Leader or sub-leader) cannot close, archive, or settle to
//!   `Succeeded` / `ReadyForReview` while any non-archived descendant is in-flight
//!   or blocked.
//! - When a parent closes cleanly to `Succeeded`, any non-archived descendant left
//!   in `ReadyForReview` (with no blocking descendants of its own) is settled to
//!   `Succeeded / Closed` so no orphan non-terminal workers linger.
//! - `build_ui_projection` marks non-terminal ancestors of in-flight children as
//!   supervising (`is_running = true` in `reasoningTasks`) so the UI never hides
//!   an active Leader behind `HiddenIdle` while its Workers run.

use crate::runtime::MiniRuntime;
use crate::util::{log_warn, now_rfc3339};
use mini_config::{TaskSnapshot, TaskStage, TaskStatus};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChildLifecycleRule {
    pub status: TaskStatus,
    pub is_inflight_child: bool,
    pub blocks_parent_close: bool,
    pub auto_settle_on_parent_close: bool,
}

// @table:decisions object=ChildLifecycleRule module=task_lifecycle
pub(crate) const CHILD_LIFECYCLE_POLICY_TABLE: &[ChildLifecycleRule] = &[
    ChildLifecycleRule {
        status: TaskStatus::Created,
        is_inflight_child: true,
        blocks_parent_close: true,
        auto_settle_on_parent_close: false,
    },
    ChildLifecycleRule {
        status: TaskStatus::Queued,
        is_inflight_child: true,
        blocks_parent_close: true,
        auto_settle_on_parent_close: false,
    },
    ChildLifecycleRule {
        status: TaskStatus::Running,
        is_inflight_child: true,
        blocks_parent_close: true,
        auto_settle_on_parent_close: false,
    },
    ChildLifecycleRule {
        status: TaskStatus::Waiting,
        is_inflight_child: true,
        blocks_parent_close: true,
        auto_settle_on_parent_close: false,
    },
    ChildLifecycleRule {
        status: TaskStatus::Blocked,
        is_inflight_child: false,
        blocks_parent_close: true,
        auto_settle_on_parent_close: false,
    },
    ChildLifecycleRule {
        status: TaskStatus::ReadyForReview,
        is_inflight_child: false,
        blocks_parent_close: false,
        auto_settle_on_parent_close: true,
    },
    ChildLifecycleRule {
        status: TaskStatus::Succeeded,
        is_inflight_child: false,
        blocks_parent_close: false,
        auto_settle_on_parent_close: false,
    },
    ChildLifecycleRule {
        status: TaskStatus::Stopped,
        is_inflight_child: false,
        blocks_parent_close: false,
        auto_settle_on_parent_close: false,
    },
    ChildLifecycleRule {
        status: TaskStatus::Failed,
        is_inflight_child: false,
        blocks_parent_close: false,
        auto_settle_on_parent_close: false,
    },
];

pub(crate) const PARENT_CLOSE_OPS: &[&str] = &[
    "close",
    "complete",
    "done",
    "finish",
    "succeed",
    "archive",
];

pub(crate) fn child_lifecycle_policy(status: TaskStatus) -> Option<&'static ChildLifecycleRule> {
    appsdk_table_engine::find_rule(CHILD_LIFECYCLE_POLICY_TABLE, |r| r.status == status)
        .ok()
        .flatten()
}

pub(crate) fn is_parent_close_op(sub_op: &str) -> bool {
    let norm = sub_op.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(PARENT_CLOSE_OPS, |&op| op == norm)
        .ok()
        .flatten()
        .is_some()
}

fn build_children_index<'a>(
    tasks: &'a BTreeMap<String, TaskSnapshot>,
) -> BTreeMap<&'a str, Vec<&'a TaskSnapshot>> {
    let mut children_by_parent: BTreeMap<&'a str, Vec<&'a TaskSnapshot>> = BTreeMap::new();
    for task in tasks.values() {
        if crate::projection::is_task_archived(task) {
            continue;
        }
        if let Some(pid) = task.parent_task_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            children_by_parent.entry(pid).or_default().push(task);
        }
    }
    children_by_parent
}

fn collect_descendants<'a>(
    tasks: &'a BTreeMap<String, TaskSnapshot>,
    parent_id: &str,
) -> Vec<&'a TaskSnapshot> {
    let children_by_parent = build_children_index(tasks);
    let mut visited = BTreeSet::new();
    visited.insert(parent_id.to_string());
    let mut queue = VecDeque::new();
    queue.push_back(parent_id);
    let mut out = Vec::new();
    while let Some(cur) = queue.pop_front() {
        let Some(children) = children_by_parent.get(cur) else {
            continue;
        };
        for child in children {
            if visited.insert(child.task_id.clone()) {
                out.push(*child);
                queue.push_back(child.task_id.as_str());
            }
        }
    }
    out
}

/// Return IDs of all non-archived descendants currently in-flight (`Created|Queued|Running|Waiting`).
pub(crate) fn collect_inflight_descendants(
    tasks: &BTreeMap<String, TaskSnapshot>,
    parent_id: &str,
) -> Vec<String> {
    collect_descendants(tasks, parent_id)
        .into_iter()
        .filter(|child| {
            child_lifecycle_policy(child.status).is_some_and(|p| p.is_inflight_child)
        })
        .map(|child| child.task_id.clone())
        .collect()
}

/// Return `(task_id, status)` for all non-archived descendants that block parent close.
pub(crate) fn collect_blocking_descendants(
    tasks: &BTreeMap<String, TaskSnapshot>,
    parent_id: &str,
) -> Vec<(String, TaskStatus)> {
    collect_descendants(tasks, parent_id)
        .into_iter()
        .filter(|child| {
            child_lifecycle_policy(child.status).is_some_and(|p| p.blocks_parent_close)
        })
        .map(|child| (child.task_id.clone(), child.status))
        .collect()
}

/// Walk upward (cycle-safe) from every non-archived in-flight child and collect
/// all non-archived, non-terminal ancestor task IDs so UI projection keeps them visible.
pub(crate) fn collect_ancestors_with_inflight_children(
    tasks: &[&TaskSnapshot],
) -> BTreeSet<String> {
    let by_id: BTreeMap<&str, &TaskSnapshot> = tasks
        .iter()
        .copied()
        .map(|t| (t.task_id.as_str(), t))
        .collect();
    let mut ancestors = BTreeSet::new();
    for task in tasks {
        if crate::projection::is_task_archived(task) {
            continue;
        }
        let is_inflight = child_lifecycle_policy(task.status).is_some_and(|p| p.is_inflight_child);
        if !is_inflight {
            continue;
        }
        let mut visited = BTreeSet::new();
        visited.insert(task.task_id.as_str());
        let mut next_parent = task
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        while let Some(pid) = next_parent {
            if !visited.insert(pid) {
                break;
            }
            let Some(parent) = by_id.get(pid).copied() else {
                break;
            };
            if !crate::projection::is_task_archived(parent)
                && !matches!(
                    parent.status,
                    TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                )
            {
                ancestors.insert(parent.task_id.clone());
            }
            next_parent = parent
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
        }
    }
    ancestors
}

/// Reject close/archive operations on a parent task that still has blocking descendants
/// unless `force == true`.
pub(crate) fn guard_parent_op_against_active_children(
    tasks: &BTreeMap<String, TaskSnapshot>,
    task_id: &str,
    sub_op: &str,
    force: bool,
) -> Result<(), String> {
    if force || !is_parent_close_op(sub_op) {
        return Ok(());
    }
    let blocking = collect_blocking_descendants(tasks, task_id);
    if blocking.is_empty() {
        return Ok(());
    }
    let summary = blocking
        .iter()
        .map(|(cid, st)| format!("{cid}({st:?})"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "CANNOT_CLOSE_WITH_ACTIVE_CHILDREN: task {task_id} still has {} active child task(s): [{summary}]",
        blocking.len()
    ))
}

/// Cascade-settle any non-archived `ReadyForReview` descendants (with no blocking
/// descendants of their own) to `Succeeded / Closed` when their parent closes cleanly.
pub(crate) fn settle_ready_for_review_children_on_parent_close(
    rt: &MiniRuntime,
    parent_id: &str,
) -> Vec<String> {
    let snap = rt.store.snapshot();
    let candidates: Vec<(String, u64)> = collect_descendants(&snap.tasks, parent_id)
        .into_iter()
        .rev()
        .filter(|child| {
            child_lifecycle_policy(child.status).is_some_and(|p| p.auto_settle_on_parent_close)
                && collect_blocking_descendants(&snap.tasks, &child.task_id).is_empty()
        })
        .map(|child| (child.task_id.clone(), child.owner_epoch))
        .collect();
    let mut settled = Vec::new();
    let stamp = now_rfc3339();
    for (cid, epoch) in candidates {
        match rt.cas_update_task_with_retry(&cid, epoch, |t| {
            t.status = TaskStatus::Succeeded;
            t.stage = TaskStage::Closed;
            t.extra
                .insert("closedByParentTaskId".to_string(), json!(parent_id));
            t.extra.insert(
                "closeReason".to_string(),
                json!("parent_closed_settled_handoff"),
            );
            t.updated_at = stamp.clone();
        }) {
            Ok(updated) => {
                if let Err(err) = rt.store.append_journal_entry(
                    &cid,
                    "task.closed",
                    BTreeMap::from([
                        ("outcome".to_string(), json!("succeeded")),
                        ("closedByParentTaskId".to_string(), json!(parent_id)),
                        (
                            "closeReason".to_string(),
                            json!("parent_closed_settled_handoff"),
                        ),
                    ]),
                ) {
                    log_warn(&format!("append child task.closed for {cid}"), err);
                }
                rt.publish_task_updated_inline(&updated);
                rt.offload_closed_task_best_effort(&cid);
                settled.push(cid);
            }
            Err(err) => {
                log_warn(
                    &format!("settle ready_for_review child {cid} for parent {parent_id}"),
                    err,
                );
            }
        }
    }
    settled
}
