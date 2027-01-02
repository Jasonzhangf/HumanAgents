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
use mini_config::{TaskEvent, TaskSnapshot, TaskStage, TaskStatus};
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
    "stop",
];

/// Validate that a `taskId` is a safe single path segment (prevents phantom/traversal dirs).
pub(crate) fn validate_safe_task_id_segment(raw: &str) -> Result<&str, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed != raw
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains('\0')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!("INVALID_TASK_ID_SEGMENT: `{raw}`"));
    }
    Ok(trimmed)
}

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

/// Return all non-archived, non-terminal descendants of `parent_id` (recursive, cycle-safe).
pub(crate) fn collect_non_terminal_descendants<'a>(
    tasks: &'a BTreeMap<String, TaskSnapshot>,
    parent_id: &str,
) -> Vec<&'a TaskSnapshot> {
    collect_descendants(tasks, parent_id)
        .into_iter()
        .filter(|child| {
            !matches!(
                child.status,
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
            )
        })
        .collect()
}

/// Walk upward (cycle-safe) from `start_parent_id` to find the nearest non-archived,
/// non-terminal ancestor task ID for handoff escalation when a direct parent is gone/closed.
pub(crate) fn find_nearest_live_ancestor(
    tasks: &BTreeMap<String, TaskSnapshot>,
    start_parent_id: &str,
) -> Option<String> {
    let mut visited = BTreeSet::new();
    let mut cur = start_parent_id.trim();
    while !cur.is_empty() && visited.insert(cur.to_string()) {
        let parent = tasks.get(cur)?;
        let is_live = !crate::projection::is_task_archived(parent)
            && !matches!(
                parent.status,
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
            );
        if is_live {
            return Some(parent.task_id.clone());
        }
        cur = parent
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .unwrap_or("");
    }
    None
}

/// Build a non-blocking advisory reminder when closing/archiving/stopping a parent task
/// that still has active or blocked descendants (framework never hard-blocks semantics).
pub(crate) fn build_parent_op_advisory(
    tasks: &BTreeMap<String, TaskSnapshot>,
    task_id: &str,
    sub_op: &str,
) -> Option<serde_json::Value> {
    if !is_parent_close_op(sub_op) {
        return None;
    }
    let blocking = collect_blocking_descendants(tasks, task_id);
    if blocking.is_empty() {
        return None;
    }
    let summary = blocking
        .iter()
        .map(|(cid, st)| format!("{cid}({st:?})"))
        .collect::<Vec<_>>()
        .join(", ");
    let children_json: Vec<serde_json::Value> = blocking
        .iter()
        .map(|(cid, st)| json!({ "taskId": cid, "status": st }))
        .collect();
    Some(json!({
        "code": "ACTIVE_CHILDREN_ADVISORY",
        "op": sub_op,
        "count": blocking.len(),
        "activeChildren": children_json,
        "nonBlocking": true,
        "message": format!(
            "ACTIVE_CHILDREN_ADVISORY: task {task_id} proceeded with `{sub_op}` while {} descendant task(s) remain active/blocked: [{summary}]. Verify whether to steer, hand off, or close them.",
            blocking.len()
        ),
    }))
}

impl MiniRuntime {
    pub(crate) fn append_task_advisory(&self, task_id: &str, adv: &serde_json::Value) {
        let mut data = BTreeMap::new();
        if let Some(obj) = adv.as_object() {
            for (k, v) in obj {
                data.insert(k.clone(), v.clone());
            }
        }
        if let Err(err) = self.store.append_journal_entry(task_id, "task.advisory", data) {
            log_warn(&format!("append task.advisory for {task_id}"), err);
        }
    }

    /// Record `task.handoff` on a completed child task and steer/wake its nearest live ancestor.
    pub(crate) fn handoff_completed_child_to_parent(
        &self,
        child: &TaskSnapshot,
        outcome: &str,
        summary: &str,
    ) {
        let Some(direct_parent_id) = child
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty() && *p != child.task_id)
        else {
            return;
        };
        let escalated_target =
            find_nearest_live_ancestor(&self.store.snapshot().tasks, direct_parent_id);
        let parent_id = escalated_target.as_deref().unwrap_or(direct_parent_id);
        let escalated_from = (parent_id != direct_parent_id).then_some(direct_parent_id);
        let short_summary = crate::turn_telemetry::truncate_chars(summary.trim(), 2_000);
        let mut jdata = BTreeMap::from([
            ("fromTaskId".to_string(), json!(child.task_id)),
            ("toTaskId".to_string(), json!(parent_id)),
            ("outcome".to_string(), json!(outcome)),
            ("title".to_string(), json!(child.title)),
            ("summary".to_string(), json!(short_summary)),
        ]);
        if let Some(orig) = escalated_from {
            jdata.insert("escalatedFromParentId".to_string(), json!(orig));
        }
        if let Err(err) = self
            .store
            .append_journal_entry(&child.task_id, "task.handoff", jdata)
        {
            log_warn(&format!("append task.handoff for {}", child.task_id), err);
        }
        let esc_note = escalated_from
            .map(|orig| format!(" escalatedFrom={orig}"))
            .unwrap_or_default();
        let handoff_msg = format!(
            "[Child Task Handoff] taskId={} title=\"{}\" outcome={}{esc_note}\n{}",
            child.task_id, child.title, outcome, short_summary
        );
        if let Err(err) = self.send_task_message_inner(
            parent_id,
            &handoff_msg,
            true,
            Some(&child.current_owner),
            false,
        ) {
            log_warn(
                &format!("handoff child {} -> parent {parent_id}", child.task_id),
                err,
            );
        }
    }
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
            if let Err(err) =
                mini_operators::try_apply_task_event(&mut t.status, TaskEvent::Complete)
            {
                crate::util::log_warn("fsm task transition rejected", err);
            }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InteractiveSubmitDecision {
    SteerActive,
    ApproveWaiting,
    SteerAndWake,
    CreateNew,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InteractiveSubmitRoute {
    SteerActive { task_id: String },
    ApproveWaiting { task_id: String },
    SteerAndWake { task_id: String },
    CreateNew,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InteractiveSubmitRule {
    pub is_new_task_mode: Option<bool>,
    pub has_existing_task: Option<bool>,
    pub is_scheduler_active: Option<bool>,
    pub has_human_gate: Option<bool>,
    pub status: Option<TaskStatus>,
    pub decision: InteractiveSubmitDecision,
}

// @table:decisions object=InteractiveSubmitRule module=task_lifecycle
pub(crate) const INTERACTIVE_SUBMIT_ROUTE_TABLE: &[InteractiveSubmitRule] = &[
    InteractiveSubmitRule {
        is_new_task_mode: Some(true),
        has_existing_task: None,
        is_scheduler_active: None,
        has_human_gate: None,
        status: None,
        decision: InteractiveSubmitDecision::CreateNew,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(false),
        is_scheduler_active: None,
        has_human_gate: None,
        status: None,
        decision: InteractiveSubmitDecision::CreateNew,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(true),
        is_scheduler_active: Some(true),
        has_human_gate: None,
        status: None,
        decision: InteractiveSubmitDecision::SteerActive,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(true),
        is_scheduler_active: Some(false),
        has_human_gate: Some(true),
        status: Some(TaskStatus::Waiting),
        decision: InteractiveSubmitDecision::ApproveWaiting,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(true),
        is_scheduler_active: Some(false),
        has_human_gate: Some(false),
        status: Some(TaskStatus::Waiting),
        decision: InteractiveSubmitDecision::SteerAndWake,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(true),
        is_scheduler_active: Some(false),
        has_human_gate: None,
        status: Some(TaskStatus::Running),
        decision: InteractiveSubmitDecision::SteerAndWake,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(true),
        is_scheduler_active: Some(false),
        has_human_gate: None,
        status: Some(TaskStatus::Queued),
        decision: InteractiveSubmitDecision::SteerAndWake,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(true),
        is_scheduler_active: Some(false),
        has_human_gate: None,
        status: Some(TaskStatus::Created),
        decision: InteractiveSubmitDecision::SteerAndWake,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(true),
        is_scheduler_active: Some(false),
        has_human_gate: None,
        status: Some(TaskStatus::ReadyForReview),
        decision: InteractiveSubmitDecision::SteerAndWake,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(true),
        is_scheduler_active: Some(false),
        has_human_gate: None,
        status: Some(TaskStatus::Blocked),
        decision: InteractiveSubmitDecision::SteerAndWake,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(true),
        is_scheduler_active: Some(false),
        has_human_gate: None,
        status: Some(TaskStatus::Succeeded),
        decision: InteractiveSubmitDecision::CreateNew,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(true),
        is_scheduler_active: Some(false),
        has_human_gate: None,
        status: Some(TaskStatus::Stopped),
        decision: InteractiveSubmitDecision::CreateNew,
    },
    InteractiveSubmitRule {
        is_new_task_mode: Some(false),
        has_existing_task: Some(true),
        is_scheduler_active: Some(false),
        has_human_gate: None,
        status: Some(TaskStatus::Failed),
        decision: InteractiveSubmitDecision::CreateNew,
    },
];

fn eval_submit_decision(
    is_new_task_mode: bool,
    has_existing_task: bool,
    is_scheduler_active: bool,
    has_human_gate: bool,
    status: Option<TaskStatus>,
) -> InteractiveSubmitDecision {
    appsdk_table_engine::find_rule(INTERACTIVE_SUBMIT_ROUTE_TABLE, |r| {
        r.is_new_task_mode.is_none_or(|v| v == is_new_task_mode)
            && r.has_existing_task.is_none_or(|v| v == has_existing_task)
            && r.is_scheduler_active.is_none_or(|v| v == is_scheduler_active)
            && r.has_human_gate.is_none_or(|v| v == has_human_gate)
            && r.status.is_none_or(|v| Some(v) == status)
    })
    .ok()
    .flatten()
    .map(|r| r.decision)
    .unwrap_or(InteractiveSubmitDecision::CreateNew)
}

fn interactive_candidate_priority(task: &TaskSnapshot, is_scheduler_active: bool) -> u8 {
    if is_scheduler_active {
        5
    } else if task.status == TaskStatus::Running {
        4
    } else if task.status == TaskStatus::Waiting
        && (task.pending_ask.is_some() || task.pending_approval.is_some())
    {
        3
    } else if task.status == TaskStatus::Queued {
        2
    } else {
        1
    }
}

/// Resolve whether an incoming interactive UI chat submission should steer the
/// existing single-concurrency front-stage task, approve a waiting ask, or create a new task.
pub(crate) fn resolve_interactive_submit_route(
    rt: &MiniRuntime,
    agent_key: &str,
    session_id: &str,
    explicit_tid: Option<&str>,
    mode: &str,
) -> InteractiveSubmitRoute {
    let is_new_task_mode = mode.trim().eq_ignore_ascii_case("new_task");
    if is_new_task_mode {
        return InteractiveSubmitRoute::CreateNew;
    }
    let snap = rt.store.snapshot();
    let is_non_terminal = |t: &TaskSnapshot| {
        !crate::projection::is_task_archived(t)
            && !matches!(
                t.status,
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
            )
    };
    let explicit_candidate = explicit_tid
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|tid| snap.tasks.get(tid))
        .filter(|t| is_non_terminal(t));

    let chosen = explicit_candidate.or_else(|| {
        snap.tasks
            .values()
            .filter(|t| {
                is_non_terminal(t)
                    && t.parent_task_id
                        .as_deref()
                        .is_none_or(|p| p.trim().is_empty())
                    && (t.current_owner == agent_key
                        || t.extra
                            .get("agentKey")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|k| k == agent_key))
                    && t.extra
                        .get("sessionId")
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("main")
                        == session_id
            })
            .max_by(|a, b| {
                let pa = interactive_candidate_priority(a, rt.scheduler.is_active(&a.task_id));
                let pb = interactive_candidate_priority(b, rt.scheduler.is_active(&b.task_id));
                pa.cmp(&pb).then_with(|| a.updated_at.cmp(&b.updated_at))
            })
    });

    let Some(task) = chosen else {
        return InteractiveSubmitRoute::CreateNew;
    };
    let is_active = rt.scheduler.is_active(&task.task_id);
    let has_human_gate = task.pending_ask.is_some() || task.pending_approval.is_some();
    match eval_submit_decision(
        false,
        true,
        is_active,
        has_human_gate,
        Some(task.status),
    ) {
        InteractiveSubmitDecision::SteerActive => InteractiveSubmitRoute::SteerActive {
            task_id: task.task_id.clone(),
        },
        InteractiveSubmitDecision::ApproveWaiting => InteractiveSubmitRoute::ApproveWaiting {
            task_id: task.task_id.clone(),
        },
        InteractiveSubmitDecision::SteerAndWake => InteractiveSubmitRoute::SteerAndWake {
            task_id: task.task_id.clone(),
        },
        InteractiveSubmitDecision::CreateNew => InteractiveSubmitRoute::CreateNew,
    }
}
